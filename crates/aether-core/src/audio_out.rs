//! Low-latency cross-platform audio playback engine (`cpal 0.18`: WASAPI / CoreAudio)
//! with adaptive jitter ring buffer, linear sample-rate conversion, smooth underrun fade-to-zero,
//! and atomic mute toggle.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aether_media::audio::decode_audio_packet;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use tracing::{debug, info, warn};

/// Maximum buffered stereo frames (~150 ms at 48 kHz) to prevent runaway audio lag on bursts.
const MAX_RING_FRAMES: usize = 48_000 * 150 / 1000;

struct AudioRing {
    /// Interleaved stereo `[L, R, L, R, ...]` samples already resampled to output device rate.
    samples: VecDeque<f32>,
    last_l: f32,
    last_r: f32,
}

impl AudioRing {
    fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_RING_FRAMES * 2),
            last_l: 0.0,
            last_r: 0.0,
        }
    }

    fn push_stereo(&mut self, incoming: &[f32], src_rate: u32, dst_rate: u32) {
        let src_frames = incoming.len() / 2;
        if src_frames == 0 {
            return;
        }
        if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 {
            self.samples.extend(incoming.iter().copied());
        } else {
            // Fast linear interpolation resampler (e.g. 48 kHz -> 44.1 kHz or 96 kHz).
            let ratio = (src_rate as f64) / (dst_rate as f64);
            let dst_frames = (((src_frames as f64) / ratio).round() as usize).max(1);
            for i in 0..dst_frames {
                let pos = (i as f64) * ratio;
                let idx0 = (pos.floor() as usize).min(src_frames - 1);
                let idx1 = (idx0 + 1).min(src_frames - 1);
                let frac = (pos - idx0 as f64) as f32;
                let l = incoming[idx0 * 2] * (1.0 - frac) + incoming[idx1 * 2] * frac;
                let r = incoming[idx0 * 2 + 1] * (1.0 - frac) + incoming[idx1 * 2 + 1] * frac;
                self.samples.push_back(l);
                self.samples.push_back(r);
            }
        }
        let max_samples = MAX_RING_FRAMES * 2;
        if self.samples.len() > max_samples {
            let drop_count = (self.samples.len() - max_samples) & !1;
            self.samples.drain(..drop_count);
        }
    }

    fn pop_frame(&mut self) -> (f32, f32) {
        if self.samples.len() >= 2 {
            let l = self.samples.pop_front().unwrap_or(0.0);
            let r = self.samples.pop_front().unwrap_or(0.0);
            self.last_l = l;
            self.last_r = r;
            (l, r)
        } else {
            // Smooth exponential decay on underrun eliminates audible clicks/pops.
            self.last_l *= 0.94;
            self.last_r *= 0.94;
            if self.last_l.abs() < 1e-5 {
                self.last_l = 0.0;
            }
            if self.last_r.abs() < 1e-5 {
                self.last_r = 0.0;
            }
            (self.last_l, self.last_r)
        }
    }
}

/// Active native audio playback handle (stops cleanly on `Drop`).
pub struct RemoteAudioPlayer {
    ring: Arc<Mutex<AudioRing>>,
    muted: Arc<AtomicBool>,
    output_sample_rate: u32,
    _stream: cpal::Stream,
}

// SAFETY: `_stream` is only dropped when `RemoteAudioPlayer` is dropped and never touched from
// other threads; `ring` and `muted` are `Send + Sync`.
unsafe impl Send for RemoteAudioPlayer {}

impl RemoteAudioPlayer {
    /// Open the default OS audio output device and begin low-latency playback.
    pub fn start(initial_muted: bool) -> Option<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let default_cfg = device.default_output_config().ok()?;
        let sample_format = default_cfg.sample_format();
        let out_channels = default_cfg.channels().max(1) as usize;
        let out_rate = default_cfg.sample_rate();
        let stream_cfg = default_cfg.config();

        let ring = Arc::new(Mutex::new(AudioRing::new()));
        let muted = Arc::new(AtomicBool::new(initial_muted));

        let ring_cb = Arc::clone(&ring);
        let muted_cb = Arc::clone(&muted);
        let err_cb = |err| {
            debug!(error = %err, "cpal audio output callback error");
        };

        let stream_res = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                stream_cfg,
                move |data: &mut [f32], _| {
                    fill_output_f32(data, out_channels, &ring_cb, &muted_cb);
                },
                err_cb,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                stream_cfg,
                move |data: &mut [i16], _| {
                    fill_output_i16(data, out_channels, &ring_cb, &muted_cb);
                },
                err_cb,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                stream_cfg,
                move |data: &mut [u16], _| {
                    fill_output_u16(data, out_channels, &ring_cb, &muted_cb);
                },
                err_cb,
                None,
            ),
            other => {
                warn!(format = ?other, "unsupported cpal output sample format");
                return None;
            }
        };

        let stream = match stream_res {
            Ok(s) => s,
            Err(e) => {
                warn!(error = %e, "failed creating cpal output stream");
                return None;
            }
        };
        if let Err(e) = stream.play() {
            warn!(error = %e, "failed starting cpal output stream");
            return None;
        }
        info!(
            sample_rate = out_rate,
            channels = out_channels,
            format = ?sample_format,
            "initialized low-latency remote audio output"
        );
        Some(Self {
            ring,
            muted,
            output_sample_rate: out_rate,
            _stream: stream,
        })
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        if muted {
            if let Ok(mut g) = self.ring.lock() {
                g.samples.clear();
            }
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Decode an incoming `DatagramKind::AudioFrame` payload and enqueue its PCM into the ring.
    pub fn push_encoded_packet(&self, payload: &[u8]) {
        if self.is_muted() {
            return;
        }
        let Some(decoded) = decode_audio_packet(payload) else {
            return;
        };
        if let Ok(mut g) = self.ring.lock() {
            g.push_stereo(
                &decoded.samples,
                decoded.sample_rate,
                self.output_sample_rate,
            );
        }
    }
}

fn fill_output_f32(
    out: &mut [f32],
    channels: usize,
    ring: &Arc<Mutex<AudioRing>>,
    muted: &Arc<AtomicBool>,
) {
    if muted.load(Ordering::Relaxed) {
        out.fill(0.0);
        return;
    }
    let Ok(mut g) = ring.try_lock() else {
        out.fill(0.0);
        return;
    };
    for frame in out.chunks_mut(channels) {
        let (l, r) = g.pop_frame();
        if channels == 1 {
            frame[0] = (l + r) * 0.5;
        } else {
            frame[0] = l;
            frame[1] = r;
            for ch in &mut frame[2..] {
                *ch = 0.0;
            }
        }
    }
}

fn fill_output_i16(
    out: &mut [i16],
    channels: usize,
    ring: &Arc<Mutex<AudioRing>>,
    muted: &Arc<AtomicBool>,
) {
    if muted.load(Ordering::Relaxed) {
        out.fill(0);
        return;
    }
    let Ok(mut g) = ring.try_lock() else {
        out.fill(0);
        return;
    };
    for frame in out.chunks_mut(channels) {
        let (l, r) = g.pop_frame();
        let li = (l.clamp(-1.0, 1.0) * 32767.0) as i16;
        let ri = (r.clamp(-1.0, 1.0) * 32767.0) as i16;
        if channels == 1 {
            frame[0] = (((li as i32) + (ri as i32)) / 2) as i16;
        } else {
            frame[0] = li;
            frame[1] = ri;
            for ch in &mut frame[2..] {
                *ch = 0;
            }
        }
    }
}

fn fill_output_u16(
    out: &mut [u16],
    channels: usize,
    ring: &Arc<Mutex<AudioRing>>,
    muted: &Arc<AtomicBool>,
) {
    if muted.load(Ordering::Relaxed) {
        out.fill(32768);
        return;
    }
    let Ok(mut g) = ring.try_lock() else {
        out.fill(32768);
        return;
    };
    for frame in out.chunks_mut(channels) {
        let (l, r) = g.pop_frame();
        let lu = ((l.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
        let ru = ((r.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
        if channels == 1 {
            frame[0] = (((lu as u32) + (ru as u32)) / 2) as u16;
        } else {
            frame[0] = lu;
            frame[1] = ru;
            for ch in &mut frame[2..] {
                *ch = 32768;
            }
        }
    }
}
