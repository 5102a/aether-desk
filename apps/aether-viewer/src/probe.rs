//! Headless end-to-end desktop session probe (`aether-viewer probe <TARGET>`).
//!
//! Runs the exact same QUIC handshake, TUN-bypass Direct P2P upgrade, FEC/MoQ video receiver,
//! OS-native hardware video decoder (`MfD3d11VideoDecoder` / `MacVideoDecoder`), cursor sync,
//! clipboard sync, runtime multi-display switch, audio packet stream, and reconnect flow as the
//! GUI — without opening a window, so agents and CI can run real dual-machine automated tests!

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::config::ViewerConfig;
use aether_core::desktop_session::{
    spawn_pointer_coalescer, spawn_reliable_input_sender, spawn_viewer_direct_upgrade,
    VideoFrameSequencer,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use aether_core::media::traits::VideoDecoder;
use aether_core::media::traits::{EncodedFrame, NativeFrameHandle};
use aether_core::platform::current_os;
#[cfg(target_os = "macos")]
use aether_core::platform::macos::MacVideoDecoder;
#[cfg(target_os = "windows")]
use aether_core::platform::windows::MfD3d11VideoDecoder;
use aether_core::protocol::control::{
    ClientCapabilities, ControlMessage, DisplayDescriptor, KeyframeReason, PathMode,
};
use aether_core::protocol::input::{NormalizedPoint, PointerMoveDatagram, ReliableInputEvent};
use aether_core::protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
use aether_core::protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_core::protocol::PROTOCOL_VERSION;
use aether_core::session::viewer_perform_handshake;
use aether_core::transport::fec::{FecReassembler, ReassembleOutcome};
use aether_core::transport::iroh_backend::{
    read_uni_channel, AetherConnection, IncomingUniChannel, CLOSE_CODE_UNAUTHORIZED,
};
use aether_core::version::version_banner;
use serde::Serialize;
use tokio::sync::mpsc;

use crate::tunnel_cli::{resolve_and_bind_client, TunnelCommonOpts};

#[derive(Debug, Clone)]
pub struct ProbeOpts {
    pub common: TunnelCommonOpts,
    pub duration_secs: u64,
    pub json: bool,
    pub expect_direct: bool,
    pub expect_cursor: bool,
    pub test_pointer: bool,
    pub test_clipboard: Option<String>,
    pub test_display_switch: bool,
    pub display_target_id: Option<u32>,
    pub test_audio: bool,
    pub test_reconnect: bool,
}

#[derive(Debug, Serialize)]
pub struct ProbeReport {
    pub pass: bool,
    pub failures: Vec<String>,
    pub local_version: String,
    pub host_name: String,
    pub host_os: String,
    pub displays: Vec<DisplayDescriptor>,
    pub negotiated_codec: String,
    pub negotiated_bit_depth: String,
    pub negotiated_chroma: String,
    pub still_rgb_enabled: bool,
    pub path_mode: String,
    pub rtt_ms: f32,
    pub queuing_delay_ms: f32,
    pub connect_ms: u64,
    /// Dial through first successful decode, measured on the viewer's monotonic clock.
    pub first_decoded_frame_ms: Option<u64>,
    pub direct_upgrade_ms: Option<u64>,
    pub dgram_frames: u32,
    pub uni_frames: u32,
    pub fec_recoveries: u32,
    pub lost_frames: u32,
    pub decoded_frames: u32,
    pub decode_none: u32,
    pub decode_errs: u32,
    pub pli_sent: u32,
    pub decoded_fps: f32,
    pub video_width: u32,
    pub video_height: u32,
    pub cursor_updates: u32,
    pub cursor_last_size: Option<(u16, u16)>,
    pub cursor_last_hash: Option<u64>,
    pub audio_packets: u32,
    pub clipboard_received: Vec<String>,
    pub clipboard_sent: Option<String>,
    pub display_switch: Option<DisplaySwitchProbeResult>,
    pub reconnect: Option<ReconnectProbeResult>,
    pub clock_calibration: ClockCalibrationReport,
    pub frame_probe: FrameProbeReport,
    pub input_probe: InputProbeReport,
}

#[derive(Debug, Serialize)]
pub struct DisplaySwitchProbeResult {
    pub attempted: bool,
    pub primary_id: u32,
    pub switched_to_id: Option<u32>,
    pub frames_after_switch: u32,
    pub restored: bool,
}

#[derive(Debug, Serialize)]
pub struct ReconnectProbeResult {
    pub attempted: bool,
    pub reconnect_ms: u64,
    pub first_decoded_frame_ms: Option<u64>,
    pub decode_errs: u32,
    pub path_mode: String,
    pub video_width: u32,
    pub video_height: u32,
    pub frames_after_reconnect: u32,
    pub run_elapsed_ms: u64,
    pub ended_early: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClockCalibrationReport {
    pub ping_samples: u32,
    pub best_rtt_ms: Option<f64>,
    pub rtt_ms_p50: Option<f64>,
    pub rtt_ms_p95: Option<f64>,
    /// Offset in the direction `host_clock_us - viewer_clock_us`, estimated
    /// from the minimum-RTT ping round trip. To express a host timestamp on
    /// the viewer clock, subtract this value.
    pub offset_us: Option<i64>,
    pub offset_spread_us: Option<f64>,
    pub calibrated: bool,
    pub method: String,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameProbeReport {
    pub sample_count: u32,
    pub first_frame_id: Option<u32>,
    pub last_frame_id: Option<u32>,
    pub gap_samples: u32,
    pub gap_ms_p50: Option<f64>,
    pub gap_ms_p95: Option<f64>,
    pub timestamp_source: String,
    pub clock_offset_direction: String,
    pub owd_definition: String,
    pub owd_samples: u32,
    pub owd_estimate_ms_p50: Option<f64>,
    pub owd_estimate_ms_p95: Option<f64>,
    pub frame_age_ms_p50: Option<f64>,
    pub frame_age_ms_p95: Option<f64>,
    pub frame_age_over_budget_ratio: Option<f64>,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InputProbeReport {
    pub pointer_events_sent: u32,
    pub cursor_updates: u32,
    pub protocol_synthetic: bool,
    pub hardware_injection_verified: bool,
    pub latency_ms: Option<f64>,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct ClockSample {
    rtt_us: i64,
    offset_us: i64,
}

#[derive(Debug, Clone, Copy)]
struct DecodeTiming {
    frame_id: u32,
    host_timestamp_us: u64,
    decoded_at_us: u64,
}

#[derive(Default)]
struct DecodeProbeAccumulator {
    first_decoded_frame_ms: Option<u64>,
    timings: Vec<DecodeTiming>,
}

fn percentile_f64(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let q = q.clamp(0.0, 1.0);
    let index = (sorted.len() - 1) as f64 * q;
    let lo = index.floor() as usize;
    let hi = index.ceil() as usize;
    if lo == hi {
        Some(sorted[lo])
    } else {
        let weight = index - lo as f64;
        Some(sorted[lo] * (1.0 - weight) + sorted[hi] * weight)
    }
}

fn sorted_values(values: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn build_clock_calibration_report(samples: &[ClockSample]) -> ClockCalibrationReport {
    let mut rtts: Vec<f64> = samples.iter().map(|s| s.rtt_us as f64 / 1000.0).collect();
    let sorted_rtts = sorted_values(&rtts);
    let best = samples
        .iter()
        .min_by_key(|sample| sample.rtt_us.max(0))
        .copied();
    let offset_us = best.map(|sample| sample.offset_us);
    let offset_spread_us = if let Some(offset) = offset_us {
        let spread = samples
            .iter()
            .map(|sample| (sample.offset_us - offset).abs() as f64)
            .fold(0.0_f64, f64::max);
        Some(spread)
    } else {
        None
    };
    rtts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let calibrated = best.is_some() && best.map(|sample| sample.rtt_us > 0).unwrap_or(false);
    ClockCalibrationReport {
        ping_samples: samples.len() as u32,
        best_rtt_ms: best.map(|sample| sample.rtt_us as f64 / 1000.0),
        rtt_ms_p50: percentile_f64(&sorted_rtts, 0.50),
        rtt_ms_p95: percentile_f64(&sorted_rtts, 0.95),
        offset_us,
        offset_spread_us,
        calibrated,
        method: "min-rtt midpoint offset: offset_us = host_clock - viewer_clock; viewer_clock_host_us = host_timestamp_us - offset_us".to_string(),
        limitations: vec![
            "clock offset assumes symmetric path delay and stable host/viewer wall clocks"
                .to_string(),
            "host timestamp is encode-side timestamp, not capture-to-photon display time"
                .to_string(),
            "offset is estimated from minimum-RTT probe pings and is not a hardware cross-device clock calibration"
                .to_string(),
        ],
    }
}

fn build_frame_probe_report(
    timings: &[DecodeTiming],
    clock_offset_us: Option<i64>,
    frame_age_budget_ms: f64,
) -> FrameProbeReport {
    let mut ages = Vec::new();
    let mut owd = Vec::new();
    let mut gaps = Vec::new();
    let mut gap_samples = 0u32;
    for (index, timing) in timings.iter().enumerate() {
        if let Some(offset) = clock_offset_us {
            // `offset` is host_clock - viewer_clock, so convert the host
            // timestamp into the viewer clock by subtracting it.
            let host_timestamp_on_viewer_clock_us = timing.host_timestamp_us as i64 - offset;
            let age_ms =
                (timing.decoded_at_us as i64 - host_timestamp_on_viewer_clock_us) as f64 / 1000.0;
            if age_ms.is_finite() {
                ages.push(age_ms);
                owd.push(age_ms);
            }
        }
        if let Some(previous) = index.checked_sub(1).and_then(|i| timings.get(i)) {
            gap_samples += 1;
            let dt = (timing
                .host_timestamp_us
                .saturating_sub(previous.host_timestamp_us)) as f64
                / 1000.0;
            if dt.is_finite() {
                gaps.push(dt);
            }
        }
    }
    let sorted_ages = sorted_values(&ages);
    let sorted_gaps = sorted_values(&gaps);
    let over_budget = if sorted_ages.is_empty() {
        None
    } else {
        Some(
            sorted_ages
                .iter()
                .filter(|age| **age > frame_age_budget_ms)
                .count() as f64
                / sorted_ages.len() as f64,
        )
    };
    FrameProbeReport {
        sample_count: timings.len() as u32,
        first_frame_id: timings.first().map(|timing| timing.frame_id),
        last_frame_id: timings.last().map(|timing| timing.frame_id),
        gap_samples,
        gap_ms_p50: percentile_f64(&sorted_gaps, 0.50),
        gap_ms_p95: percentile_f64(&sorted_gaps, 0.95),
        timestamp_source: "host encode timestamp_us + ping midpoint clock offset".to_string(),
        clock_offset_direction: "host_clock_minus_viewer_clock".to_string(),
        owd_definition: "host encode timestamp to viewer decoded timestamp; includes encode, transport and decode, not pure queueing delay"
            .to_string(),
        owd_samples: owd.len() as u32,
        owd_estimate_ms_p50: percentile_f64(&sorted_ages, 0.50),
        owd_estimate_ms_p95: percentile_f64(&sorted_ages, 0.95),
        frame_age_ms_p50: percentile_f64(&sorted_ages, 0.50),
        frame_age_ms_p95: percentile_f64(&sorted_ages, 0.95),
        frame_age_over_budget_ratio: over_budget,
        limitations: vec![
            "OWD estimate includes encode, transport and decode; it is not pure queueing delay"
                .to_string(),
            "OWD estimate ends at decode completion, not at display scanout or photon emission"
                .to_string(),
            "the timing probe does not compare source and decoded pixel values"
                .to_string(),
        ],
    }
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

// reason: called by Windows/macOS video decode probe pipeline
#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
fn frame_dims(h: &NativeFrameHandle) -> (u32, u32) {
    match h {
        NativeFrameHandle::CpuNv12 { width, height, .. }
        | NativeFrameHandle::CpuP010 { width, height, .. }
        | NativeFrameHandle::CpuBgra { width, height, .. }
        | NativeFrameHandle::MacCvPixelBuffer { width, height, .. } => (*width, *height),
        NativeFrameHandle::WinD3d11Texture { .. } | NativeFrameHandle::LinuxDmaBuf { .. } => (0, 0),
    }
}

struct SingleRunMetrics {
    host_name: String,
    host_os: String,
    displays: Vec<DisplayDescriptor>,
    negotiated_codec: String,
    negotiated_bit_depth: String,
    negotiated_chroma: String,
    still_rgb_enabled: bool,
    path_mode: PathMode,
    rtt_ms: f32,
    queuing_delay_ms: f32,
    direct_upgrade_ms: Option<u64>,
    dgram_frames: u32,
    uni_frames: u32,
    fec_recoveries: u32,
    lost_frames: u32,
    decoded_frames: u32,
    decode_none: u32,
    decode_errs: u32,
    pli_sent: u32,
    elapsed_secs: f32,
    ended_early: bool,
    video_width: u32,
    video_height: u32,
    cursor_updates: u32,
    cursor_last_size: Option<(u16, u16)>,
    cursor_last_hash: Option<u64>,
    audio_packets: u32,
    clipboard_received: Vec<String>,
    display_switch: Option<DisplaySwitchProbeResult>,
    clock_calibration: ClockCalibrationReport,
    frame_probe: FrameProbeReport,
    input_probe: InputProbeReport,
    connect_ms: u64,
    first_decoded_frame_ms: Option<u64>,
}

async fn run_single_desktop_probe(
    opts: &ProbeOpts,
    duration_secs: u64,
) -> anyhow::Result<SingleRunMetrics> {
    let (endpoint, target_addr) = resolve_and_bind_client(&opts.common).await?;
    let timeout = Duration::from_secs(opts.common.timeout_secs.max(5));
    let start_connect = Instant::now();
    let dial = aether_core::transport::iroh_backend::nearby::dial(target_addr, |addr| {
        endpoint.connect(addr)
    });
    let conn = match tokio::time::timeout(timeout, dial).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(err)) => {
            endpoint.close().await;
            return Err(err.into());
        }
        Err(err) => {
            endpoint.close().await;
            return Err(err.into());
        }
    };
    // A denied handshake or a decoder startup error must also drain the endpoint.
    let result = run_connected_probe(opts, duration_secs, &conn, start_connect, timeout).await;
    let denied = matches!(
        conn.application_close_reason(),
        Some((CLOSE_CODE_UNAUTHORIZED, _))
    );
    conn.close(0, b"probe complete");
    endpoint.close().await;
    if denied && result.is_err() {
        anyhow::bail!(
            "Desktop access denied (403). Check this device's authorization on the host."
        );
    }
    result
}

async fn run_connected_probe(
    opts: &ProbeOpts,
    duration_secs: u64,
    conn: &AetherConnection,
    start_connect: Instant,
    timeout: Duration,
) -> anyhow::Result<SingleRunMetrics> {
    let connect_ms = start_connect.elapsed().as_millis() as u64;

    let mut viewer_cfg = ViewerConfig::default();
    viewer_cfg.default_preference.enable_clipboard_sync = opts.test_clipboard.is_some();
    viewer_cfg.default_preference.enable_audio = opts.test_audio;

    let supported_codecs = if cfg!(target_os = "macos") {
        vec![VideoCodec::Hevc, VideoCodec::H264]
    } else {
        vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264]
    };
    let caps = ClientCapabilities {
        protocol_version: PROTOCOL_VERSION,
        os: current_os(),
        app_version: version_banner(),
        supported_codecs,
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
        supports_still_rgb_refinement: true,
        max_width: 3840,
        max_height: 2400,
        max_fps: 60,
    };

    let session = tokio::time::timeout(
        timeout,
        viewer_perform_handshake(conn, &viewer_cfg, caps, None),
    )
    .await??;

    let host_name = session.host_name.clone();
    let host_os = format!("{:?}", session.host_os);
    let displays = session.displays.clone();
    let negotiated = session.negotiated;
    #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
    let disp_w = displays.first().map(|d| d.width).unwrap_or(1920);
    #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
    let disp_h = displays.first().map(|d| d.height).unwrap_or(1080);

    let (reliable_tx, reliable_rx) = mpsc::unbounded_channel::<ReliableInputEvent>();
    let (pointer_tx, pointer_rx) = mpsc::unbounded_channel::<PointerMoveDatagram>();
    let input_tx = tokio::time::timeout(timeout, conn.open_reliable_input_stream()).await??;
    let input_task = spawn_reliable_input_sender(conn.clone(), input_tx, reliable_rx);
    let ptr_task = spawn_pointer_coalescer(conn.clone(), pointer_rx);

    let (mut ctrl_sender, mut ctrl_receiver) = session.control.split();
    let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::channel::<ControlMessage>(32);
    let direct_offer_tx = spawn_viewer_direct_upgrade(conn.clone(), ctrl_out_tx.clone());
    let ctrl_tx_task = tokio::spawn(async move {
        while let Some(msg) = ctrl_out_rx.recv().await {
            if ctrl_sender.send(&msg).await.is_err() {
                break;
            }
        }
    });

    let dec_out_count = Arc::new(AtomicU32::new(0));
    let dec_none_count = Arc::new(AtomicU32::new(0));
    let dec_err_count = Arc::new(AtomicU32::new(0));
    let dec_pli_count = Arc::new(AtomicU32::new(0));
    let dec_width = Arc::new(AtomicU32::new(0));
    let dec_height = Arc::new(AtomicU32::new(0));
    let decode_probe = Arc::new(Mutex::new(DecodeProbeAccumulator::default()));

    let (decode_tx, decode_rx) = std::sync::mpsc::sync_channel::<EncodedFrame>(16);
    let ctrl_out_dec = ctrl_out_tx.clone();
    let out_c = Arc::clone(&dec_out_count);
    let none_c = Arc::clone(&dec_none_count);
    let err_c = Arc::clone(&dec_err_count);
    let pli_c = Arc::clone(&dec_pli_count);
    let dw_c = Arc::clone(&dec_width);
    let dh_c = Arc::clone(&dec_height);
    let probe_c = Arc::clone(&decode_probe);

    let dec_join = std::thread::Builder::new()
        .name("aether-probe-decoder".to_string())
        .spawn(move || {
            #[cfg(target_os = "windows")]
            let mut decoder =
                MfD3d11VideoDecoder::new(negotiated.codec, negotiated.bit_depth, disp_w, disp_h)
                    .ok();
            #[cfg(target_os = "macos")]
            let mut decoder = MacVideoDecoder::new(negotiated.codec, negotiated.bit_depth).ok();

            let mut sequencer = VideoFrameSequencer::default();
            let mut last_pli = Instant::now() - Duration::from_secs(1);
            let mut consecutive_none = 0u32;
            loop {
                let incoming = match decode_rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(frame) => Some(frame),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                let now = Instant::now();
                let outcome = if let Some(raw_enc) = incoming {
                    sequencer.push(raw_enc, now)
                } else {
                    if let Some(disp) = sequencer.poll_gap_timeout(now) {
                        if last_pli.elapsed() >= Duration::from_millis(350) {
                            last_pli = now;
                            pli_c.fetch_add(1, Ordering::Relaxed);
                            let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                display_id: disp,
                                reason: KeyframeReason::PacketLoss,
                            });
                        }
                    }
                    continue;
                };
                if let Some(disp) = outcome.request_pli_display {
                    if last_pli.elapsed() >= Duration::from_millis(350) {
                        last_pli = now;
                        pli_c.fetch_add(1, Ordering::Relaxed);
                        let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                            display_id: disp,
                            reason: KeyframeReason::PacketLoss,
                        });
                    }
                }
                if outcome.display_changed {
                    consecutive_none = 0;
                    #[cfg(target_os = "windows")]
                    if let Some(dec) = &mut decoder {
                        dec.flush();
                    }
                }
                for enc in outcome.ready {
                    #[cfg(any(target_os = "windows", target_os = "macos"))]
                    if let Some(dec) = &mut decoder {
                        match dec.decode(&enc) {
                            Ok(Some(handle)) => {
                                consecutive_none = 0;
                                let (w, h) = frame_dims(&handle);
                                if w > 0 && h > 0 {
                                    dw_c.store(w, Ordering::Relaxed);
                                    dh_c.store(h, Ordering::Relaxed);
                                }
                                out_c.fetch_add(1, Ordering::Relaxed);
                                if let Ok(mut guard) = probe_c.lock() {
                                    guard.first_decoded_frame_ms.get_or_insert_with(|| {
                                        start_connect.elapsed().as_millis() as u64
                                    });
                                    guard.timings.push(DecodeTiming {
                                        frame_id: enc.frame_id,
                                        host_timestamp_us: enc.timestamp_us,
                                        decoded_at_us: now_us(),
                                    });
                                }
                                #[cfg(target_os = "windows")]
                                while let Ok(Some(extra)) = dec.drain_next_frame() {
                                    let (ew, eh) = frame_dims(&extra);
                                    if ew > 0 && eh > 0 {
                                        dw_c.store(ew, Ordering::Relaxed);
                                        dh_c.store(eh, Ordering::Relaxed);
                                    }
                                    out_c.fetch_add(1, Ordering::Relaxed);
                                    if let Ok(mut guard) = probe_c.lock() {
                                        guard.timings.push(DecodeTiming {
                                            frame_id: enc.frame_id,
                                            host_timestamp_us: enc.timestamp_us,
                                            decoded_at_us: now_us(),
                                        });
                                    }
                                }
                            }
                            Ok(None) => {
                                none_c.fetch_add(1, Ordering::Relaxed);
                                consecutive_none = consecutive_none.saturating_add(1);
                                if consecutive_none >= 2
                                    && last_pli.elapsed() >= Duration::from_millis(400)
                                {
                                    last_pli = Instant::now();
                                    pli_c.fetch_add(1, Ordering::Relaxed);
                                    let _ =
                                        ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                            display_id: enc.display_id,
                                            reason: KeyframeReason::PacketLoss,
                                        });
                                }
                            }
                            Err(_) => {
                                err_c.fetch_add(1, Ordering::Relaxed);
                                if last_pli.elapsed() >= Duration::from_millis(300) {
                                    last_pli = Instant::now();
                                    pli_c.fetch_add(1, Ordering::Relaxed);
                                    let _ =
                                        ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                            display_id: enc.display_id,
                                            reason: KeyframeReason::PacketLoss,
                                        });
                                }
                            }
                        }
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        let _ = (
                            &enc,
                            &ctrl_out_dec,
                            &out_c,
                            &none_c,
                            &err_c,
                            &pli_c,
                            &dw_c,
                            &dh_c,
                            &probe_c,
                            &mut last_pli,
                            &mut consecutive_none,
                            disp_w,
                            disp_h,
                        );
                    }
                }
            }
        })?;

    let (uni_tx, mut uni_rx) = mpsc::channel::<IncomingUniChannel>(32);
    let conn_uni = conn.clone();
    let uni_rx_task = tokio::spawn(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(16));
        while let Ok(recv) = conn_uni.accept_raw_uni().await {
            let Ok(permit) = sem.clone().acquire_owned().await else {
                break;
            };
            let tx = uni_tx.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(ch) = read_uni_channel(recv).await {
                    let _ = tx.send(ch).await;
                }
            });
        }
    });

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Option<ControlMessage>>(32);
    let ctrl_rx_task = tokio::spawn(async move {
        loop {
            match ctrl_receiver.recv().await {
                Ok(Some(msg)) => {
                    if ctrl_tx.send(Some(msg)).await.is_err() {
                        break;
                    }
                }
                Ok(None) | Err(_) => {
                    let _ = ctrl_tx.send(None).await;
                    break;
                }
            }
        }
    });

    if let Some(clip_text) = &opts.test_clipboard {
        let _ = ctrl_out_tx
            .send(ControlMessage::ClipboardText(clip_text.clone()))
            .await;
    }

    let mut reassembler = FecReassembler::default();
    let mut ping_interval = tokio::time::interval(Duration::from_millis(250));
    let mut ping_seq = 0u32;
    let mut last_rtt_ms = 0.0f32;
    let mut queue_delay_tracker = aether_core::media::adaptive::DelayGradientTracker::default();
    let mut clock_samples: Vec<ClockSample> = Vec::new();
    let mut direct_upgrade_ms: Option<u64> = if conn.has_direct_link() {
        Some(start_connect.elapsed().as_millis() as u64)
    } else {
        None
    };

    let mut dgram_frames = 0u32;
    let mut uni_frames = 0u32;
    let mut fec_recoveries = 0u32;
    let mut lost_frames = 0u32;
    let mut cursor_updates = 0u32;
    let mut cursor_last_size: Option<(u16, u16)> = None;
    let mut cursor_last_hash: Option<u64> = None;
    let mut audio_packets = 0u32;
    let mut clipboard_received = Vec::new();
    let mut last_pli_sent = Instant::now() - Duration::from_secs(1);

    let mut pointer_sent = false;
    let mut pointer_events_sent = 0u32;
    let mut display_switched = false;
    let mut display_switched_at: Option<Instant> = None;
    let mut secondary_nudged = false;
    let mut display_restored = false;
    let mut frames_at_switch = 0u32;
    let mut frames_after_switch = 0u32;
    let primary_disp_id = displays.first().map(|d| d.display_id).unwrap_or(0);
    let secondary_disp_id = match opts.display_target_id {
        Some(requested) => displays
            .iter()
            .find(|d| d.display_id == requested)
            .map(|d| d.display_id),
        None => displays.get(1).map(|d| d.display_id),
    };

    let loop_start = Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(duration_secs.max(2));

    loop {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        if direct_upgrade_ms.is_none() && conn.has_direct_link() {
            direct_upgrade_ms = Some(start_connect.elapsed().as_millis() as u64);
        }

        let elapsed = loop_start.elapsed();
        if opts.test_pointer && !pointer_sent && elapsed >= Duration::from_millis(800) {
            pointer_sent = true;
            pointer_events_sent = pointer_events_sent.saturating_add(1);
            let _ = pointer_tx.send(PointerMoveDatagram {
                point: NormalizedPoint {
                    display_id: primary_disp_id,
                    x: 0.5,
                    y: 0.5,
                },
                relative_dx: 1,
                relative_dy: 0,
            });
        }

        if opts.test_display_switch {
            if let Some(sec_id) = secondary_disp_id {
                let ready_to_switch = elapsed >= Duration::from_millis(2400)
                    || (elapsed >= Duration::from_millis(1600)
                        && conn.has_direct_link()
                        && dec_out_count.load(Ordering::Relaxed) >= 1);
                if !display_switched && ready_to_switch {
                    display_switched = true;
                    display_switched_at = Some(Instant::now());
                    frames_at_switch = dec_out_count.load(Ordering::Relaxed);
                    let _ = ctrl_out_tx
                        .send(ControlMessage::SelectDisplay { display_id: sec_id })
                        .await;
                } else if let Some(sw_at) = display_switched_at {
                    if !secondary_nudged && sw_at.elapsed() >= Duration::from_millis(450) {
                        secondary_nudged = true;
                        pointer_events_sent = pointer_events_sent.saturating_add(1);
                        let _ = pointer_tx.send(PointerMoveDatagram {
                            point: NormalizedPoint {
                                display_id: sec_id,
                                x: 0.5,
                                y: 0.5,
                            },
                            relative_dx: 1,
                            relative_dy: 0,
                        });
                    }
                    if !display_restored && sw_at.elapsed() >= Duration::from_millis(2600) {
                        frames_after_switch = dec_out_count
                            .load(Ordering::Relaxed)
                            .saturating_sub(frames_at_switch);
                        display_restored = true;
                        let _ = ctrl_out_tx
                            .send(ControlMessage::SelectDisplay {
                                display_id: primary_disp_id,
                            })
                            .await;
                    }
                }
            }
        }

        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            _ = ping_interval.tick() => {
                ping_seq = ping_seq.wrapping_add(1);
                let now = now_us();
                let _ = conn.send_ping_probe(ping_seq, now, &PingProbePayload {
                    probe_id: ping_seq,
                    is_reply: false,
                    sender_timestamp_us: now,
                    echoed_timestamp_us: 0,
                });
            }
            dg = conn.read_datagram() => {
                let Ok(raw) = dg else { break };
                let Ok((hdr, body)) = DatagramHeader::decode(raw.clone()) else { continue };
                match hdr.kind {
                    DatagramKind::VideoShard => {
                        match reassembler.push_datagram(raw, Instant::now()) {
                            Ok(ReassembleOutcome::Completed { frame, lost_frames: lost }) => {
                                if !lost.is_empty() {
                                    lost_frames = lost_frames.saturating_add(lost.len() as u32);
                                    if last_pli_sent.elapsed() >= Duration::from_millis(250) {
                                        last_pli_sent = Instant::now();
                                        dec_pli_count.fetch_add(1, Ordering::Relaxed);
                                        let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                            display_id: frame.display_id,
                                            reason: KeyframeReason::PacketLoss,
                                        });
                                    }
                                }
                                dgram_frames += 1;
                                if frame.recovered_with_fec {
                                    fec_recoveries += 1;
                                }
                                let _ = decode_tx.try_send(EncodedFrame {
                                    frame_id: frame.frame_id,
                                    display_id: frame.display_id,
                                    codec: frame.codec,
                                    chroma: frame.chroma,
                                    bit_depth: frame.bit_depth,
                                    is_keyframe: frame.is_keyframe,
                                    timestamp_us: frame.timestamp_us,
                                    encode_us: 0,
                                    payload: frame.payload,
                                });
                            }
                            Ok(ReassembleOutcome::Incomplete { lost_frames: lost }) if !lost.is_empty() => {
                                lost_frames = lost_frames.saturating_add(lost.len() as u32);
                                if last_pli_sent.elapsed() >= Duration::from_millis(250) {
                                    last_pli_sent = Instant::now();
                                    dec_pli_count.fetch_add(1, Ordering::Relaxed);
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: lost[0].display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    DatagramKind::AudioFrame => {
                        if aether_core::media::audio::decode_audio_packet(&body).is_some() {
                            audio_packets = audio_packets.saturating_add(1);
                        }
                    }
                    DatagramKind::PingProbe => {
                        if let Ok((_, probe)) = decode_datagram_payload::<PingProbePayload>(raw) {
                            if probe.is_reply {
                                let t3 = now_us();
                                let t0 = probe.echoed_timestamp_us;
                                let t2 = probe.sender_timestamp_us;
                                let rtt_us = t3.saturating_sub(t0) as i64;
                                last_rtt_ms = rtt_us as f32 / 1000.0;
                                if t2 > 0 {
                                    queue_delay_tracker.update(t3 as i64 - t2 as i64);
                                }
                                let offset_us = t2 as i64 - (t0 as i64 + t3 as i64) / 2;
                                clock_samples.push(ClockSample { rtt_us, offset_us });
                            }
                        }
                    }
                    _ => {}
                }
            }
            maybe_uni = uni_rx.recv() => {
                let Some(uni) = maybe_uni else { break };
                if let IncomingUniChannel::VideoFrame { header, payload } = uni {
                    uni_frames += 1;
                    let _ = decode_tx.try_send(EncodedFrame {
                        frame_id: header.frame_id,
                        display_id: header.display_id,
                        codec: header.codec,
                        chroma: header.chroma,
                        bit_depth: header.bit_depth,
                        is_keyframe: header.is_keyframe,
                        timestamp_us: header.timestamp_us,
                        encode_us: header.encode_us,
                        payload,
                    });
                }
            }
            maybe_ctrl = ctrl_rx.recv() => {
                match maybe_ctrl {
                    Some(Some(ControlMessage::DirectUpgradeOffer(offer))) => {
                        let _ = direct_offer_tx.try_send(offer);
                    }
                    Some(Some(ControlMessage::CursorUpdate(cur))) => {
                        cursor_updates += 1;
                        cursor_last_size = Some((cur.width, cur.height));
                        cursor_last_hash = Some(cur.cursor_hash);
                    }
                    Some(Some(ControlMessage::ClipboardText(text))) => {
                        clipboard_received.push(text);
                    }
                    Some(Some(_)) => {}
                    Some(None) | None => break,
                }
            }
        }
    }

    let ended_early = tokio::time::Instant::now() < deadline;
    if display_switched && !display_restored {
        frames_after_switch = dec_out_count
            .load(Ordering::Relaxed)
            .saturating_sub(frames_at_switch);
        let _ = ctrl_out_tx
            .send(ControlMessage::SelectDisplay {
                display_id: primary_disp_id,
            })
            .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        display_restored = true;
    }

    let metrics = conn.link_metrics(0.0);
    let rtt_ms = if last_rtt_ms > 0.0 {
        last_rtt_ms
    } else {
        metrics.rtt_ms
    };
    let queuing_delay_ms = queue_delay_tracker.queuing_delay_ms();
    let elapsed_secs = loop_start.elapsed().as_secs_f32().max(0.001);
    let clock_calibration = build_clock_calibration_report(&clock_samples);
    drop(reliable_tx);
    drop(pointer_tx);
    drop(ctrl_out_tx);
    drop(decode_tx);
    uni_rx_task.abort();
    ctrl_rx_task.abort();
    ctrl_tx_task.abort();
    input_task.abort();
    ptr_task.abort();
    dec_join
        .join()
        .map_err(|_| anyhow::anyhow!("probe decoder exited unexpectedly"))?;
    let decoded = decode_probe.lock().unwrap_or_else(|err| err.into_inner());
    let frame_probe = build_frame_probe_report(&decoded.timings, clock_calibration.offset_us, 50.0);
    let first_decoded_frame_ms = decoded.first_decoded_frame_ms;

    let display_switch = if opts.test_display_switch {
        Some(DisplaySwitchProbeResult {
            attempted: secondary_disp_id.is_some(),
            primary_id: primary_disp_id,
            switched_to_id: secondary_disp_id,
            frames_after_switch,
            restored: display_restored,
        })
    } else {
        None
    };
    let input_probe = InputProbeReport {
        pointer_events_sent,
        cursor_updates,
        protocol_synthetic: opts.test_pointer,
        hardware_injection_verified: false,
        latency_ms: None,
        limitations: vec![
            "protocol-level pointer probe does not verify OS injection or photon latency"
                .to_string(),
            "hardware input latency requires an injector and frame-ID/photon correlation"
                .to_string(),
        ],
    };

    Ok(SingleRunMetrics {
        host_name,
        host_os,
        displays,
        negotiated_codec: format!("{:?}", negotiated.codec),
        negotiated_bit_depth: format!("{:?}", negotiated.bit_depth),
        negotiated_chroma: format!("{:?}", negotiated.chroma),
        still_rgb_enabled: negotiated.still_rgb_refinement_enabled,
        path_mode: metrics.path_mode,
        rtt_ms,
        queuing_delay_ms,
        direct_upgrade_ms,
        dgram_frames,
        uni_frames,
        fec_recoveries,
        lost_frames,
        decoded_frames: dec_out_count.load(Ordering::Relaxed),
        decode_none: dec_none_count.load(Ordering::Relaxed),
        decode_errs: dec_err_count.load(Ordering::Relaxed),
        pli_sent: dec_pli_count.load(Ordering::Relaxed),
        elapsed_secs,
        ended_early,
        video_width: dec_width.load(Ordering::Relaxed),
        video_height: dec_height.load(Ordering::Relaxed),
        cursor_updates,
        cursor_last_size,
        cursor_last_hash,
        audio_packets,
        clipboard_received,
        display_switch,
        clock_calibration,
        frame_probe,
        input_probe,
        connect_ms,
        first_decoded_frame_ms,
    })
}

fn display_target_failure(requested: u32, advertised: &[u32]) -> Option<String> {
    if advertised.contains(&requested) {
        None
    } else {
        Some(format!(
            "requested display {requested} is not advertised by host (available: {advertised:?})"
        ))
    }
}

pub async fn run_probe(opts: ProbeOpts) -> anyhow::Result<i32> {
    let run1 = run_single_desktop_probe(&opts, opts.duration_secs).await?;

    let reconnect = if opts.test_reconnect && !run1.ended_early {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let t0 = Instant::now();
        let mut opts2 = opts.clone();
        opts2.test_display_switch = false;
        opts2.test_clipboard = None;
        opts2.test_audio = false;
        let run2 = run_single_desktop_probe(&opts2, 5).await?;
        Some(ReconnectProbeResult {
            attempted: true,
            reconnect_ms: run2.connect_ms,
            first_decoded_frame_ms: run2.first_decoded_frame_ms,
            decode_errs: run2.decode_errs,
            path_mode: format!("{:?}", run2.path_mode),
            video_width: run2.video_width,
            video_height: run2.video_height,
            frames_after_reconnect: run2.decoded_frames,
            run_elapsed_ms: t0.elapsed().as_millis() as u64,
            ended_early: run2.ended_early,
        })
    } else {
        None
    };

    let mut failures = Vec::new();
    if run1.ended_early {
        failures.push(format!(
            "stream ended early after {:.2}s (requested {}s)",
            run1.elapsed_secs,
            opts.duration_secs.max(2)
        ));
    }
    let total_rx = run1.dgram_frames + run1.uni_frames;
    if total_rx == 0 {
        failures.push("received 0 video frames".to_string());
    }
    if let Some(requested) = opts.display_target_id {
        let advertised: Vec<u32> = run1.displays.iter().map(|d| d.display_id).collect();
        if let Some(failure) = display_target_failure(requested, &advertised) {
            failures.push(failure);
        }
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if run1.decoded_frames == 0 {
        failures.push(format!(
            "hardware decoder produced 0 frames (rx={total_rx}, none={}, errs={})",
            run1.decode_none, run1.decode_errs
        ));
    }
    if opts.expect_direct && run1.path_mode != PathMode::DirectP2p {
        failures.push(format!(
            "expected DirectP2p, stayed on {:?}",
            run1.path_mode
        ));
    }
    if opts.expect_cursor && run1.cursor_updates == 0 {
        failures.push("expected at least 1 CursorUpdate, got 0".to_string());
    }
    if opts.test_audio && run1.audio_packets == 0 {
        failures.push("expected audio packets with --test-audio, got 0".to_string());
    }
    if let Some(ds) = &run1.display_switch {
        if ds.attempted && ds.frames_after_switch == 0 {
            failures
                .push("display switch produced 0 decoded frames on secondary display".to_string());
        }
    }
    if run1.decode_errs > 0 {
        failures.push(format!("decoder reported {} errors", run1.decode_errs));
    }
    if let Some(rc) = &reconnect {
        if rc.ended_early {
            failures
                .push("reconnected stream ended before the 5s observation completed".to_string());
        }
        if rc.decode_errs > 0 {
            failures.push(format!(
                "reconnect reported {} decoder errors",
                rc.decode_errs
            ));
        }
        if opts.expect_direct && rc.path_mode != "DirectP2p" {
            failures.push(format!("reconnect stayed on {}", rc.path_mode));
        }
        if rc.frames_after_reconnect == 0 {
            failures.push("reconnect phase decoded 0 frames".to_string());
        }
    }

    let report = ProbeReport {
        pass: failures.is_empty(),
        failures,
        local_version: version_banner(),
        host_name: run1.host_name,
        host_os: run1.host_os,
        displays: run1.displays,
        negotiated_codec: run1.negotiated_codec,
        negotiated_bit_depth: run1.negotiated_bit_depth,
        negotiated_chroma: run1.negotiated_chroma,
        still_rgb_enabled: run1.still_rgb_enabled,
        path_mode: format!("{:?}", run1.path_mode),
        rtt_ms: run1.rtt_ms,
        queuing_delay_ms: run1.queuing_delay_ms,
        connect_ms: run1.connect_ms,
        first_decoded_frame_ms: run1.first_decoded_frame_ms,
        direct_upgrade_ms: run1.direct_upgrade_ms,
        dgram_frames: run1.dgram_frames,
        uni_frames: run1.uni_frames,
        fec_recoveries: run1.fec_recoveries,
        lost_frames: run1.lost_frames,
        decoded_frames: run1.decoded_frames,
        decode_none: run1.decode_none,
        decode_errs: run1.decode_errs,
        pli_sent: run1.pli_sent,
        decoded_fps: (run1.decoded_frames as f32) / run1.elapsed_secs,
        video_width: run1.video_width,
        video_height: run1.video_height,
        cursor_updates: run1.cursor_updates,
        cursor_last_size: run1.cursor_last_size,
        cursor_last_hash: run1.cursor_last_hash,
        audio_packets: run1.audio_packets,
        clipboard_received: run1.clipboard_received,
        clipboard_sent: opts.test_clipboard.clone(),
        display_switch: run1.display_switch,
        reconnect,
        clock_calibration: run1.clock_calibration,
        frame_probe: run1.frame_probe,
        input_probe: run1.input_probe,
    };

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "AetherDesk Desktop Probe [{}] -> {} ({})",
            if report.pass { "PASS" } else { "FAIL" },
            report.host_name,
            report.host_os
        );
        println!(
            "  Link:    {} | RTT {:.1}ms | Queue {:.1}ms | DirectUpgrade {:?}ms",
            report.path_mode, report.rtt_ms, report.queuing_delay_ms, report.direct_upgrade_ms
        );
        println!(
            "  Video:   {} {} {} {}x{} | rx(dg={}, uni={}) decoded={} ({:.1} fps) none={} err={} pli={}",
            report.negotiated_codec,
            report.negotiated_bit_depth,
            report.negotiated_chroma,
            report.video_width,
            report.video_height,
            report.dgram_frames,
            report.uni_frames,
            report.decoded_frames,
            report.decoded_fps,
            report.decode_none,
            report.decode_errs,
            report.pli_sent
        );
        println!(
            "  Cursor:  updates={} last={:?} hash={:?} | Audio pkts={}",
            report.cursor_updates,
            report.cursor_last_size,
            report.cursor_last_hash,
            report.audio_packets
        );
        if !report.failures.is_empty() {
            for f in &report.failures {
                eprintln!("  [FAIL] {f}");
            }
        }
    }

    Ok(if report.pass { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_calibration_uses_min_rtt_midpoint_offset() {
        let samples = vec![
            ClockSample {
                rtt_us: 4_000,
                offset_us: 1_000,
            },
            ClockSample {
                rtt_us: 1_000,
                offset_us: 250,
            },
            ClockSample {
                rtt_us: 3_000,
                offset_us: 900,
            },
        ];
        let report = build_clock_calibration_report(&samples);
        assert_eq!(report.ping_samples, 3);
        assert_eq!(report.best_rtt_ms, Some(1.0));
        assert_eq!(report.offset_us, Some(250));
        assert_eq!(report.offset_spread_us, Some(750.0));
        assert!(report.calibrated);
        assert!(report.rtt_ms_p50.is_some());
        assert!(report.rtt_ms_p95.is_some());
    }

    #[test]
    fn clock_calibration_is_explicitly_uncalibrated_without_pings() {
        let report = build_clock_calibration_report(&[]);
        assert_eq!(report.ping_samples, 0);
        assert_eq!(report.offset_us, None);
        assert!(!report.calibrated);
        assert!(report
            .limitations
            .iter()
            .any(|line| line.contains("symmetric")));
    }

    #[test]
    fn frame_probe_computes_gaps_and_age_with_clock_offset() {
        // Clock model: viewer_clock = host_clock + 250us. Therefore
        // offset = host_clock - viewer_clock = -250us. A frame encoded at
        // host time T is decoded at viewer time T + 250 + age, so its age is
        // 30ms/40ms/60ms (not the wrong-direction T + 250 + age).
        let timings = vec![
            DecodeTiming {
                frame_id: 10,
                host_timestamp_us: 1_000_000,
                decoded_at_us: 1_000_000 + 250 + 30_000,
            },
            DecodeTiming {
                frame_id: 11,
                host_timestamp_us: 1_016_667,
                decoded_at_us: 1_016_667 + 250 + 40_000,
            },
            DecodeTiming {
                frame_id: 12,
                host_timestamp_us: 1_033_334,
                decoded_at_us: 1_033_334 + 250 + 60_000,
            },
        ];
        let report = build_frame_probe_report(&timings, Some(-250), 50.0);
        assert_eq!(report.sample_count, 3);
        assert_eq!(report.first_frame_id, Some(10));
        assert_eq!(report.last_frame_id, Some(12));
        assert_eq!(report.gap_samples, 2);
        assert!((report.gap_ms_p50.unwrap() - 16.667).abs() < 0.01);
        assert!((report.frame_age_ms_p50.unwrap() - 40.0).abs() < 0.01);
        assert!((report.frame_age_over_budget_ratio.unwrap() - (1.0 / 3.0)).abs() < 0.001);
        assert_eq!(
            report.clock_offset_direction,
            "host_clock_minus_viewer_clock"
        );
        assert!(report
            .owd_definition
            .contains("includes encode, transport and decode"));
    }

    #[test]
    fn frame_probe_clock_offset_sign_is_not_inverted() {
        // If the host clock is 250us behind the viewer clock
        // (offset = host - viewer = -250us), a frame stamped at host T
        // decodes on the viewer clock at T + 250us when transmission is
        // instantaneous. Applying the offset with the wrong sign would
        // produce 500us instead of 0us.
        let timings = vec![DecodeTiming {
            frame_id: 1,
            host_timestamp_us: 1_000_000,
            decoded_at_us: 1_000_250,
        }];
        let report = build_frame_probe_report(&timings, Some(-250), 50.0);
        assert_eq!(report.owd_samples, 1);
        assert!(report.frame_age_ms_p50.unwrap().abs() < 0.0001);
    }

    #[test]
    fn frame_probe_reports_missing_clock_without_fabricating_age() {
        let timings = vec![DecodeTiming {
            frame_id: 1,
            host_timestamp_us: 1_000_000,
            decoded_at_us: 1_050_000,
        }];
        let report = build_frame_probe_report(&timings, None, 50.0);
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.owd_samples, 0);
        assert_eq!(report.frame_age_ms_p50, None);
        assert_eq!(report.frame_age_over_budget_ratio, None);
    }

    #[test]
    fn display_target_failure_flags_unadvertised_display_only() {
        assert!(display_target_failure(1, &[0, 1]).is_none());
        let failure = display_target_failure(3, &[0, 1]).expect("unadvertised display must fail");
        assert!(failure.contains("requested display 3"));
        assert!(failure.contains("available: [0, 1]"));
    }
}
