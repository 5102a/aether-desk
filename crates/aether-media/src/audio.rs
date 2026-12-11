//! Ultra-low-latency pure-Rust stereo audio codec (self-contained per-packet 4-bit IMA-ADPCM)
//! + 10 ms frame chunker with sustained-silence suppression.
//!
//! Each 10 ms 48 kHz stereo packet (`480` stereo frames = `960` samples) encodes into **493 bytes**
//! (~394 kbps, ~0.01 ms encode/decode latency, 0 ms lookahead), fitting inside a single QUIC
//! datagram (`DatagramKind::AudioFrame`). Because every packet carries its initial per-channel
//! predictor & step index, a dropped UDP datagram causes zero predictor drift on subsequent packets.

pub const AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;
pub const AUDIO_CHANNELS: u8 = 2;
pub const AUDIO_FRAME_SAMPLES_10MS: usize = 480;
pub const AUDIO_CODEC_IMA_ADPCM: u8 = 1;
const PACKET_HEADER_LEN: usize = 14;

const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

#[derive(Debug, Clone, Copy, Default)]
struct ImaChannelState {
    predictor: i32,
    step_index: i32,
}

impl ImaChannelState {
    #[inline]
    fn encode_sample(&mut self, sample: i16) -> u8 {
        let step = STEP_TABLE[self.step_index as usize];
        let mut diff = (sample as i32) - self.predictor;
        let mut nibble = 0u8;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            nibble |= 4;
            diff -= step;
            vpdiff += step;
        }
        let step2 = step >> 1;
        if diff >= step2 {
            nibble |= 2;
            diff -= step2;
            vpdiff += step2;
        }
        let step4 = step >> 2;
        if diff >= step4 {
            nibble |= 1;
            vpdiff += step4;
        }
        if (nibble & 8) != 0 {
            self.predictor = (self.predictor - vpdiff).clamp(i16::MIN as i32, i16::MAX as i32);
        } else {
            self.predictor = (self.predictor + vpdiff).clamp(i16::MIN as i32, i16::MAX as i32);
        }
        self.step_index = (self.step_index + INDEX_TABLE[nibble as usize]).clamp(0, 88);
        nibble
    }

    #[inline]
    fn decode_nibble(&mut self, nibble: u8) -> i16 {
        let step = STEP_TABLE[self.step_index as usize];
        let mut vpdiff = step >> 3;
        if (nibble & 4) != 0 {
            vpdiff += step;
        }
        if (nibble & 2) != 0 {
            vpdiff += step >> 1;
        }
        if (nibble & 1) != 0 {
            vpdiff += step >> 2;
        }
        if (nibble & 8) != 0 {
            self.predictor = (self.predictor - vpdiff).clamp(i16::MIN as i32, i16::MAX as i32);
        } else {
            self.predictor = (self.predictor + vpdiff).clamp(i16::MIN as i32, i16::MAX as i32);
        }
        self.step_index = (self.step_index + INDEX_TABLE[(nibble & 0x0F) as usize]).clamp(0, 88);
        self.predictor as i16
    }
}

#[inline]
fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

#[inline]
fn i16_to_f32(s: i16) -> f32 {
    (s as f32) / 32768.0
}

/// Stateful stereo IMA-ADPCM packetizer that preserves step index across contiguous packets while
/// embedding exact starting predictor/index into every packet header for packet-loss immunity.
#[derive(Debug, Default)]
pub struct StereoImaAdpcmEncoder {
    left: ImaChannelState,
    right: ImaChannelState,
    pending: Vec<f32>,
    silent_chunks: u32,
}

impl StereoImaAdpcmEncoder {
    pub fn new() -> Self {
        Self {
            left: ImaChannelState {
                predictor: 0,
                step_index: 24,
            },
            right: ImaChannelState {
                predictor: 0,
                step_index: 24,
            },
            pending: Vec::new(),
            silent_chunks: 0,
        }
    }

    /// Push interleaved 48 kHz stereo `f32` samples (`[L0, R0, L1, R1, ...]`) and emit zero or
    /// more 10 ms self-contained IMA-ADPCM datagram payloads (with sustained-silence suppression).
    pub fn push_interleaved_48k_stereo(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(samples);
        let chunk_samples = AUDIO_FRAME_SAMPLES_10MS * 2;
        let mut packets = Vec::new();

        while self.pending.len() >= chunk_samples {
            let chunk: Vec<f32> = self.pending.drain(..chunk_samples).collect();
            let peak = chunk.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
            if peak < 1.5e-4 {
                self.silent_chunks = self.silent_chunks.saturating_add(1);
                // After 400 ms of pure digital silence, stop burning bandwidth on silent packets.
                if self.silent_chunks > 40 {
                    continue;
                }
            } else {
                self.silent_chunks = 0;
            }
            if let Some(pkt) = self.encode_chunk(&chunk, AUDIO_SAMPLE_RATE_HZ) {
                packets.push(pkt);
            }
        }
        packets
    }

    /// Encode a single interleaved stereo `f32` chunk into a self-contained IMA-ADPCM packet.
    pub fn encode_chunk(
        &mut self,
        interleaved_stereo: &[f32],
        sample_rate: u32,
    ) -> Option<Vec<u8>> {
        let frames = interleaved_stereo.len() / 2;
        if frames == 0 || frames > u16::MAX as usize {
            return None;
        }
        let first_l = f32_to_i16(interleaved_stereo[0]);
        let first_r = f32_to_i16(interleaved_stereo[1]);
        self.left.predictor = first_l as i32;
        self.right.predictor = first_r as i32;

        let mut out = Vec::with_capacity(PACKET_HEADER_LEN + frames.saturating_sub(1));
        out.push(AUDIO_CODEC_IMA_ADPCM);
        out.push(AUDIO_CHANNELS);
        out.extend_from_slice(&sample_rate.to_be_bytes());
        out.extend_from_slice(&(frames as u16).to_be_bytes());
        out.extend_from_slice(&first_l.to_be_bytes());
        out.push(self.left.step_index.clamp(0, 88) as u8);
        out.extend_from_slice(&first_r.to_be_bytes());
        out.push(self.right.step_index.clamp(0, 88) as u8);

        for i in 1..frames {
            let sl = f32_to_i16(interleaved_stereo[i * 2]);
            let sr = f32_to_i16(interleaved_stereo[i * 2 + 1]);
            let nl = self.left.encode_sample(sl) & 0x0F;
            let nr = self.right.encode_sample(sr) & 0x0F;
            out.push(nl | (nr << 4));
        }
        Some(out)
    }
}

/// Decoded audio packet returned by [`decode_audio_packet`].
#[derive(Debug, Clone)]
pub struct DecodedAudioPacket {
    pub sample_rate: u32,
    pub channels: u8,
    /// Interleaved `f32` PCM in `[-1.0, 1.0]`.
    pub samples: Vec<f32>,
}

/// Decode a self-contained `DatagramKind::AudioFrame` payload into interleaved stereo `f32` PCM.
pub fn decode_audio_packet(payload: &[u8]) -> Option<DecodedAudioPacket> {
    if payload.len() < PACKET_HEADER_LEN {
        return None;
    }
    let codec = payload[0];
    let channels = payload[1];
    if codec != AUDIO_CODEC_IMA_ADPCM || channels != AUDIO_CHANNELS {
        return None;
    }
    let sample_rate = u32::from_be_bytes([payload[2], payload[3], payload[4], payload[5]]);
    let frames = u16::from_be_bytes([payload[6], payload[7]]) as usize;
    if frames == 0 || !(8_000..=192_000).contains(&sample_rate) {
        return None;
    }
    let expected_len = PACKET_HEADER_LEN + frames.saturating_sub(1);
    if payload.len() < expected_len {
        return None;
    }

    let first_l = i16::from_be_bytes([payload[8], payload[9]]);
    let idx_l = (payload[10] as i32).clamp(0, 88);
    let first_r = i16::from_be_bytes([payload[11], payload[12]]);
    let idx_r = (payload[13] as i32).clamp(0, 88);

    let mut left = ImaChannelState {
        predictor: first_l as i32,
        step_index: idx_l,
    };
    let mut right = ImaChannelState {
        predictor: first_r as i32,
        step_index: idx_r,
    };

    let mut samples = Vec::with_capacity(frames * 2);
    samples.push(i16_to_f32(first_l));
    samples.push(i16_to_f32(first_r));

    for &byte in &payload[PACKET_HEADER_LEN..expected_len] {
        let nl = byte & 0x0F;
        let nr = (byte >> 4) & 0x0F;
        samples.push(i16_to_f32(left.decode_nibble(nl)));
        samples.push(i16_to_f32(right.decode_nibble(nr)));
    }

    Some(DecodedAudioPacket {
        sample_rate,
        channels,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ima_adpcm_stereo_roundtrip_fits_single_datagram_with_high_snr() {
        let mut enc = StereoImaAdpcmEncoder::new();
        let mut pcm = Vec::with_capacity(AUDIO_FRAME_SAMPLES_10MS * 4);
        for i in 0..(AUDIO_FRAME_SAMPLES_10MS * 2) {
            let t = (i as f32) / (AUDIO_SAMPLE_RATE_HZ as f32);
            let l = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.6;
            let r = (2.0 * std::f32::consts::PI * 880.0 * t).sin() * 0.4;
            pcm.push(l);
            pcm.push(r);
        }
        let packets = enc.push_interleaved_48k_stereo(&pcm);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[1].len(), 14 + 479);
        assert!(
            packets[1].len() < 600,
            "10ms stereo packet must easily fit single QUIC datagram"
        );

        let dec = decode_audio_packet(&packets[1]).expect("decode packet");
        assert_eq!(dec.sample_rate, 48_000);
        assert_eq!(dec.channels, 2);
        let second_half = &pcm[(AUDIO_FRAME_SAMPLES_10MS * 2)..];
        assert_eq!(dec.samples.len(), second_half.len());

        let mut sig_pow = 0.0f64;
        let mut err_pow = 0.0f64;
        for (&orig, &out) in second_half.iter().zip(dec.samples.iter()) {
            let o = orig as f64;
            let e = (orig - out) as f64;
            sig_pow += o * o;
            err_pow += e * e;
        }
        let snr_db = 10.0 * (sig_pow / err_pow.max(1e-12)).log10();
        assert!(
            snr_db > 32.0,
            "expected >32 dB steady-state SNR for IMA-ADPCM, got {snr_db:.1} dB"
        );
    }
}
