//! Headless end-to-end desktop session probe (`aether-viewer probe <TARGET>`).
//!
//! Runs the exact same QUIC handshake, TUN-bypass Direct P2P upgrade, FEC/MoQ video receiver,
//! OS-native hardware video decoder (`MfD3d11VideoDecoder` / `MacVideoDecoder`), cursor sync,
//! clipboard sync, runtime multi-display switch, audio packet stream, and reconnect flow as the
//! GUI — without opening a window, so agents and CI can run real dual-machine automated tests!

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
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
use aether_core::transport::iroh_backend::{read_uni_channel, IncomingUniChannel};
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
    pub frames_after_reconnect: u32,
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
    video_width: u32,
    video_height: u32,
    cursor_updates: u32,
    cursor_last_size: Option<(u16, u16)>,
    cursor_last_hash: Option<u64>,
    audio_packets: u32,
    clipboard_received: Vec<String>,
    display_switch: Option<DisplaySwitchProbeResult>,
}

async fn run_single_desktop_probe(
    opts: &ProbeOpts,
    duration_secs: u64,
) -> anyhow::Result<SingleRunMetrics> {
    let (endpoint, target_addr) = resolve_and_bind_client(&opts.common).await?;
    let timeout = Duration::from_secs(opts.common.timeout_secs.max(5));
    let start_connect = Instant::now();
    let conn = tokio::time::timeout(timeout, endpoint.connect(target_addr)).await??;

    let mut viewer_cfg = ViewerConfig::default();
    viewer_cfg.default_preference.enable_clipboard_sync = true;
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
        viewer_perform_handshake(&conn, &viewer_cfg, caps, None),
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
    let input_tx = conn.open_reliable_input_stream().await?;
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

    let (decode_tx, decode_rx) = std::sync::mpsc::sync_channel::<EncodedFrame>(16);
    let ctrl_out_dec = ctrl_out_tx.clone();
    let out_c = Arc::clone(&dec_out_count);
    let none_c = Arc::clone(&dec_none_count);
    let err_c = Arc::clone(&dec_err_count);
    let pli_c = Arc::clone(&dec_pli_count);
    let dw_c = Arc::clone(&dec_width);
    let dh_c = Arc::clone(&dec_height);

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
                                #[cfg(target_os = "windows")]
                                while let Ok(Some(extra)) = dec.drain_next_frame() {
                                    let (ew, eh) = frame_dims(&extra);
                                    if ew > 0 && eh > 0 {
                                        dw_c.store(ew, Ordering::Relaxed);
                                        dh_c.store(eh, Ordering::Relaxed);
                                    }
                                    out_c.fetch_add(1, Ordering::Relaxed);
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
    let mut display_switched = false;
    let mut display_switched_at: Option<Instant> = None;
    let mut secondary_nudged = false;
    let mut display_restored = false;
    let mut frames_at_switch = 0u32;
    let mut frames_after_switch = 0u32;
    let primary_disp_id = displays.first().map(|d| d.display_id).unwrap_or(0);
    let secondary_disp_id = displays.get(1).map(|d| d.display_id);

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
                                let receive_us = now_us();
                                last_rtt_ms = receive_us.saturating_sub(probe.echoed_timestamp_us) as f32 / 1000.0;
                                if probe.sender_timestamp_us > 0 {
                                    queue_delay_tracker.update(
                                        receive_us as i64 - probe.sender_timestamp_us as i64,
                                    );
                                }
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

    drop(reliable_tx);
    drop(pointer_tx);
    drop(ctrl_out_tx);
    drop(decode_tx);
    uni_rx_task.abort();
    ctrl_rx_task.abort();
    ctrl_tx_task.abort();
    input_task.abort();
    ptr_task.abort();
    conn.close(0, b"probe complete");
    endpoint.close().await;
    let _ = dec_join.join();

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
        video_width: dec_width.load(Ordering::Relaxed),
        video_height: dec_height.load(Ordering::Relaxed),
        cursor_updates,
        cursor_last_size,
        cursor_last_hash,
        audio_packets,
        clipboard_received,
        display_switch,
    })
}

pub async fn run_probe(opts: ProbeOpts) -> anyhow::Result<i32> {
    let run1 = run_single_desktop_probe(&opts, opts.duration_secs).await?;

    let reconnect = if opts.test_reconnect {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let t0 = Instant::now();
        let mut opts2 = opts.clone();
        opts2.test_display_switch = false;
        opts2.test_clipboard = None;
        opts2.test_audio = false;
        let run2 = run_single_desktop_probe(&opts2, 5).await?;
        Some(ReconnectProbeResult {
            attempted: true,
            reconnect_ms: t0.elapsed().as_millis() as u64,
            frames_after_reconnect: run2.decoded_frames,
        })
    } else {
        None
    };

    let mut failures = Vec::new();
    let total_rx = run1.dgram_frames + run1.uni_frames;
    if total_rx == 0 {
        failures.push("received 0 video frames".to_string());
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
    if let Some(rc) = &reconnect {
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
