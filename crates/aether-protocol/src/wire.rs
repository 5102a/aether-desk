use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;

use crate::media::VideoShardMeta;

/// Two-byte magic prefix for framing sanity checks (`AE`).
pub const WIRE_MAGIC: [u8; 2] = *b"AE";

/// Two-byte magic prefix for `ALPN_AETHER_V2` forward-compatible skippable control envelopes.
/// First byte `0xAE` has its MSB set (`>= 0x80`), making it mathematically disjoint from all
/// legacy `v1` single-byte postcard enum discriminants (`0x00..=0x7F`).
pub const CONTROL_ENVELOPE_MAGIC: [u8; 2] = [0xAE, 0x01];

/// Envelope flag bit indicating a critical message that MUST NOT be silently skipped if unknown.
pub const ENVELOPE_FLAG_CRITICAL: u8 = 0x01;

/// Fixed envelope header size inside a control frame: `magic(2) + kind_id(2) + flags(1)`.
pub const CONTROL_ENVELOPE_HEADER_LEN: usize = 5;

/// Fixed binary header size for QUIC datagrams (16 bytes).
pub const DATAGRAM_HEADER_LEN: usize = 16;

/// Upper bound for a single reliable control or input message (4 MiB).
pub const MAX_CONTROL_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Upper bound for a single MoQ video frame or still-refinement stream payload (16 MiB).
pub const MAX_MEDIA_STREAM_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("packet too short: expected at least {expected} bytes, got {actual}")]
    PacketTooShort { expected: usize, actual: usize },
    #[error("invalid wire magic")]
    InvalidMagic,
    #[error("unsupported datagram kind: {0}")]
    UnsupportedDatagramKind(u8),
    #[error("unsupported stream kind: {0}")]
    UnsupportedStreamKind(u8),
    #[error("unsupported critical control message kind: {0}")]
    UnsupportedCriticalControlMessage(u16),
    #[error("frame exceeds limit: limit {limit} bytes, got {actual} bytes")]
    FrameTooLarge { limit: usize, actual: usize },
    #[error("serialization failed: {0}")]
    Codec(#[from] postcard::Error),
}

/// Top-level routing discriminator for unreliable QUIC datagrams.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatagramKind {
    VideoShard = 0x01,
    AudioFrame = 0x02,
    PointerMove = 0x03,
    PingProbe = 0x04,
}

impl TryFrom<u8> for DatagramKind {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::VideoShard),
            0x02 => Ok(Self::AudioFrame),
            0x03 => Ok(Self::PointerMove),
            0x04 => Ok(Self::PingProbe),
            other => Err(ProtocolError::UnsupportedDatagramKind(other)),
        }
    }
}

/// Leading 1-byte discriminator written at the start of every unidirectional QUIC stream.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// Long-lived ordered stream carrying mouse clicks, wheel, HID keys, and `ReleaseAllKeys`.
    ReliableInput = 0x01,
    /// MoQ-style per-frame cancellable stream used on `RelayFallback` (zero FEC overhead).
    VideoFrame = 0x02,
    /// Lossless/near-lossless RGB dirty-rect still refinement frame for razor-sharp code text.
    StillRefinement = 0x03,
}

impl TryFrom<u8> for StreamKind {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::ReliableInput),
            0x02 => Ok(Self::VideoFrame),
            0x03 => Ok(Self::StillRefinement),
            other => Err(ProtocolError::UnsupportedStreamKind(other)),
        }
    }
}

/// Compact fixed header prepended to every QUIC datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatagramHeader {
    pub kind: DatagramKind,
    pub flags: u8,
    pub sequence: u32,
    /// Monotonic capture/send timestamp in microseconds.
    pub timestamp_us: u64,
}

impl DatagramHeader {
    pub fn encode(&self, out: &mut BytesMut) {
        out.put_slice(&WIRE_MAGIC);
        out.put_u8(self.kind as u8);
        out.put_u8(self.flags);
        out.put_u32(self.sequence);
        out.put_u64(self.timestamp_us);
    }

    pub fn decode(mut input: Bytes) -> Result<(Self, Bytes), ProtocolError> {
        if input.len() < DATAGRAM_HEADER_LEN {
            return Err(ProtocolError::PacketTooShort {
                expected: DATAGRAM_HEADER_LEN,
                actual: input.len(),
            });
        }
        let magic = [input.get_u8(), input.get_u8()];
        if magic != WIRE_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let kind = DatagramKind::try_from(input.get_u8())?;
        let flags = input.get_u8();
        let sequence = input.get_u32();
        let timestamp_us = input.get_u64();
        Ok((
            Self {
                kind,
                flags,
                sequence,
                timestamp_us,
            },
            input,
        ))
    }
}

/// Lightweight probe payload for RTT and clock-skew-tolerant One-Way Delay (OWD) gradient tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingProbePayload {
    pub probe_id: u32,
    pub is_reply: bool,
    pub sender_timestamp_us: u64,
    pub echoed_timestamp_us: u64,
}

/// Encode a payload with postcard without a length prefix.
pub fn encode_payload<T: Serialize>(msg: &T) -> Result<Vec<u8>, ProtocolError> {
    Ok(postcard::to_stdvec(msg)?)
}

/// Encode a reliable stream message with a 4-byte big-endian length prefix.
pub fn encode_framed<T: Serialize>(msg: &T) -> Result<Bytes, ProtocolError> {
    let payload = encode_payload(msg)?;
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            limit: MAX_CONTROL_FRAME_BYTES,
            actual: payload.len(),
        });
    }
    let mut buf = BytesMut::with_capacity(4 + payload.len());
    buf.put_u32(payload.len() as u32);
    buf.put_slice(&payload);
    Ok(buf.freeze())
}

/// Decode a reliable stream payload (without the 4-byte length prefix).
pub fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, ProtocolError> {
    Ok(postcard::from_bytes(payload)?)
}

/// Decoded outcome of a single reliable control frame (supporting both legacy `v1` raw postcard
/// payloads and `v2+` skippable `[0xAE, 0x01]` envelopes).
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedControlFrame {
    Message(crate::control::ControlMessage),
    SkippedUnknown { msg_kind: u16, payload_len: usize },
}

/// Encode a `ControlMessage` wrapped in a `v2+` skippable envelope with a 4-byte length prefix:
/// `[len: u32_be][0xAE, 0x01][kind_id: u16_be][flags: u8][postcard(msg)]`.
pub fn encode_control_envelope_framed(
    msg: &crate::control::ControlMessage,
) -> Result<Bytes, ProtocolError> {
    encode_raw_control_envelope_framed(
        msg.wire_kind_id(),
        if msg.is_critical_on_wire() {
            ENVELOPE_FLAG_CRITICAL
        } else {
            0
        },
        &encode_payload(msg)?,
    )
}

/// Low-level encoder for a `[0xAE, 0x01]` control envelope frame (also used by cross-version
/// compatibility tests to synthesize unknown future control message kinds).
pub fn encode_raw_control_envelope_framed(
    msg_kind: u16,
    flags: u8,
    body: &[u8],
) -> Result<Bytes, ProtocolError> {
    let total_payload = CONTROL_ENVELOPE_HEADER_LEN + body.len();
    if total_payload > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            limit: MAX_CONTROL_FRAME_BYTES,
            actual: total_payload,
        });
    }
    let mut buf = BytesMut::with_capacity(4 + total_payload);
    buf.put_u32(total_payload as u32);
    buf.put_slice(&CONTROL_ENVELOPE_MAGIC);
    buf.put_u16(msg_kind);
    buf.put_u8(flags);
    buf.put_slice(body);
    Ok(buf.freeze())
}

/// Decode either a `v2+` skippable control envelope (`[0xAE, 0x01]...`) or a legacy `v1` raw
/// postcard `ControlMessage` payload (after stripping the 4-byte length prefix).
pub fn decode_control_frame(payload: &[u8]) -> Result<DecodedControlFrame, ProtocolError> {
    if payload.len() >= CONTROL_ENVELOPE_HEADER_LEN && payload[0..2] == CONTROL_ENVELOPE_MAGIC {
        let msg_kind = u16::from_be_bytes([payload[2], payload[3]]);
        let flags = payload[4];
        let body = &payload[CONTROL_ENVELOPE_HEADER_LEN..];
        if !crate::control::ControlMessage::is_known_wire_kind_id(msg_kind) {
            if (flags & ENVELOPE_FLAG_CRITICAL) != 0 {
                return Err(ProtocolError::UnsupportedCriticalControlMessage(msg_kind));
            }
            return Ok(DecodedControlFrame::SkippedUnknown {
                msg_kind,
                payload_len: body.len(),
            });
        }
        return Ok(DecodedControlFrame::Message(decode_payload(body)?));
    }
    Ok(DecodedControlFrame::Message(decode_payload(payload)?))
}

/// Encode a QUIC datagram containing a 16-byte header followed by a postcard-encoded payload.
/// Uses a stack scratch buffer for small payloads (e.g. PointerMove, PingProbe) to avoid extra heap allocs.
pub fn encode_datagram_payload<T: Serialize>(
    header: DatagramHeader,
    payload: &T,
) -> Result<Bytes, ProtocolError> {
    let mut stack_buf = [0u8; 256];

    let heap_body: Vec<u8>;
    let body_slice: &[u8] = match postcard::to_slice(payload, &mut stack_buf) {
        Ok(used) => used,
        Err(postcard::Error::SerializeBufferFull) => {
            heap_body = postcard::to_stdvec(payload)?;
            &heap_body
        }
        Err(e) => return Err(ProtocolError::Codec(e)),
    };
    let mut out = BytesMut::with_capacity(DATAGRAM_HEADER_LEN + body_slice.len());
    header.encode(&mut out);
    out.put_slice(body_slice);
    Ok(out.freeze())
}

/// Decode a QUIC datagram containing a 16-byte header followed by a postcard-encoded payload.
pub fn decode_datagram_payload<T: DeserializeOwned>(
    datagram: Bytes,
) -> Result<(DatagramHeader, T), ProtocolError> {
    let (header, rest) = DatagramHeader::decode(datagram)?;
    let body = decode_payload(&rest)?;
    Ok((header, body))
}

/// Append a `VideoShard` datagram directly into a caller-owned `BytesMut` slab with zero
/// intermediate heap allocations (serializing `VideoShardMeta` into a stack buffer).
/// Returns the exact number of bytes written.
pub fn encode_video_shard_datagram_into(
    out: &mut BytesMut,
    header: DatagramHeader,
    meta: &VideoShardMeta,
    shard_bytes: &[u8],
) -> Result<usize, ProtocolError> {
    let mut meta_stack = [0u8; 64];
    let meta_bytes = postcard::to_slice(meta, &mut meta_stack)?;
    let meta_len = u16::try_from(meta_bytes.len()).map_err(|_| ProtocolError::FrameTooLarge {
        limit: u16::MAX as usize,
        actual: meta_bytes.len(),
    })?;
    let total = DATAGRAM_HEADER_LEN + 2 + meta_bytes.len() + shard_bytes.len();
    out.reserve(total);
    header.encode(out);
    out.put_u16(meta_len);
    out.put_slice(meta_bytes);
    out.put_slice(shard_bytes);
    Ok(total)
}

/// Encode a `VideoShard` datagram: `DatagramHeader (16B) | meta_len (u16_be) | postcard(meta) | shard_bytes`.
pub fn encode_video_shard_datagram(
    header: DatagramHeader,
    meta: &VideoShardMeta,
    shard_bytes: &[u8],
) -> Result<Bytes, ProtocolError> {
    let mut out = BytesMut::with_capacity(DATAGRAM_HEADER_LEN + 2 + 48 + shard_bytes.len());
    encode_video_shard_datagram_into(&mut out, header, meta, shard_bytes)?;
    Ok(out.freeze())
}

/// Decode a `VideoShard` datagram into `(DatagramHeader, VideoShardMeta, raw_shard_bytes)`.
pub fn decode_video_shard_datagram(
    datagram: Bytes,
) -> Result<(DatagramHeader, VideoShardMeta, Bytes), ProtocolError> {
    let (header, mut rest) = DatagramHeader::decode(datagram)?;
    if header.kind != DatagramKind::VideoShard {
        return Err(ProtocolError::UnsupportedDatagramKind(header.kind as u8));
    }
    if rest.len() < 2 {
        return Err(ProtocolError::PacketTooShort {
            expected: DATAGRAM_HEADER_LEN + 2,
            actual: DATAGRAM_HEADER_LEN + rest.len(),
        });
    }
    let meta_len = rest.get_u16() as usize;
    if rest.len() < meta_len {
        return Err(ProtocolError::PacketTooShort {
            expected: DATAGRAM_HEADER_LEN + 2 + meta_len,
            actual: DATAGRAM_HEADER_LEN + 2 + rest.len(),
        });
    }
    let meta_bytes = rest.split_to(meta_len);
    let meta: VideoShardMeta = decode_payload(&meta_bytes)?;
    Ok((header, meta, rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{BitDepth, ChromaSubsampling, VideoCodec};

    #[test]
    fn datagram_header_roundtrip() {
        let header = DatagramHeader {
            kind: DatagramKind::VideoShard,
            flags: 0x03,
            sequence: 42,
            timestamp_us: 1_234_567_890,
        };
        let mut buf = BytesMut::new();
        header.encode(&mut buf);
        buf.put_slice(b"payload");

        let (decoded, rest) = DatagramHeader::decode(buf.freeze()).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(&rest[..], b"payload");
    }

    #[test]
    fn video_shard_datagram_roundtrip() {
        let header = DatagramHeader {
            kind: DatagramKind::VideoShard,
            flags: 0x01,
            sequence: 99,
            timestamp_us: 888_888,
        };
        let meta = VideoShardMeta {
            frame_id: 7,
            display_id: 0,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe: true,
            frame_byte_len: 15_321,
            shard_len: 1024,
            data_shards: 15,
            parity_shards: 2,
            shard_index: 3,
        };
        let shard = vec![0xABu8; 1024];
        let wire = encode_video_shard_datagram(header, &meta, &shard).unwrap();
        let (dec_header, dec_meta, dec_shard) = decode_video_shard_datagram(wire).unwrap();

        assert_eq!(dec_header, header);
        assert_eq!(dec_meta, meta);
        assert_eq!(&dec_shard[..], &shard[..]);
    }

    #[test]
    fn stream_kind_discriminators_roundtrip() {
        for kind in [
            StreamKind::ReliableInput,
            StreamKind::VideoFrame,
            StreamKind::StillRefinement,
        ] {
            assert_eq!(StreamKind::try_from(kind as u8).unwrap(), kind);
        }
        assert!(StreamKind::try_from(0xFF).is_err());
    }
}
