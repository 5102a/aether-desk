//! Consolidated Host & Viewer desktop session runtime primitives shared across
//! `aether-desk` (unified GUI), `aether-host` (headless daemon), and `aether-viewer` (GUI client).
//!
//! Centralizes the zero-backlog / zero-copy hot paths so every binary gets identical
//! performance, correctness, and closed-loop congestion/PLI recovery without code drift:
//! - [`LatestFrameSlot`]: drop-obsolete-frame swap slot between hardware decoder and `wgpu` UI thread.
//! - [`spawn_pointer_coalescer`]: 250 Hz (4 ms) burst coalescing preserving exact relative deltas.
//! - [`spawn_host_input_tasks`]: dedicated OS input thread (`CGEvent` / `SendInput`) decoupled from
//!   `PingProbe` RTT replies so input injection never spikes OWD telemetry.
//! - [`start_host_desktop_stream`]: unified macOS (`ScreenCaptureKit -> VideoToolbox`) and Windows
//!   (`DXGI -> D3D11 VideoProcessor -> IMFDXGIDeviceManager -> NVENC`) capture + non-blocking async
//!   video sender + closed-loop PLI (`RequestKeyframe`) & `AdaptiveRateController` (`Telemetry`).

use std::collections::BTreeMap;
#[cfg(feature = "host-platform")]
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(feature = "host-platform")]
use aether_media::adaptive::{AdaptiveRateController, DelayGradientTracker};
use aether_media::traits::{EncodedFrame, NativeFrameHandle};
#[cfg(feature = "host-platform")]
use aether_platform::privacy::{
    execute_power_action, execute_system_shortcut, PrivacyCurtainController,
};
use aether_protocol::control::{ControlMessage, DirectPunchOffer, KeyframeReason};
#[cfg(feature = "host-platform")]
use aether_protocol::control::{
    DisplayDescriptor, PathMode, PrivacyScreenConfig, PrivacyScreenStatus, RemotePowerAction,
    SystemShortcut,
};
use aether_protocol::input::{PointerMoveDatagram, ReliableInputEvent};
#[cfg(all(
    feature = "host-platform",
    any(target_os = "windows", target_os = "macos")
))]
use aether_protocol::media::StillRefinementFrame;
#[cfg(feature = "host-platform")]
use aether_protocol::media::VideoDeliveryMode;
#[cfg(feature = "host-platform")]
use aether_protocol::tunnel::PeerPermissions;
#[cfg(feature = "host-platform")]
use aether_protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_transport::direct_p2p::DirectPunchPrepared;
#[cfg(all(
    feature = "host-platform",
    any(target_os = "windows", target_os = "macos")
))]
use aether_transport::fec::FecFrameDescriptor;
use aether_transport::iroh_backend::{AetherConnection, ReliableInputSender};
#[cfg(feature = "host-platform")]
use aether_transport::iroh_backend::{
    ControlReceiver, ControlSender, FrameDisposition, IncomingUniChannel, VideoSenderStats,
};
use tokio::sync::mpsc;
#[cfg(feature = "host-platform")]
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::info;
#[cfg(feature = "host-platform")]
use tracing::{debug, warn};

#[cfg(feature = "host-platform")]
use crate::audit::{sanitize_audit_text, AuditLogger};
#[cfg(feature = "host-platform")]
use crate::session::HostSession;

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

#[cfg(feature = "host-platform")]
// reason: epoch timestamp guard is only used by the desktop capture sender and unit tests
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
const EPOCH_TIMESTAMP_THRESHOLD_US: u64 = 1_000_000_000_000;
#[cfg(feature = "host-platform")]
// reason: keyframe request cooldown is only used by the desktop capture sender and unit tests
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
const KEYFRAME_REQUEST_MIN_INTERVAL_US: u64 = 150_000;

#[cfg(feature = "host-platform")]
#[derive(Debug, Default)]
struct SenderBackpressureSnapshot {
    queue_depth: usize,
    peak_queue_depth: usize,
    queue_wait_max_ms: f32,
    stale_dropped: u64,
    backpressure_dropped: u64,
    awaiting_keyframe_skipped: u64,
    inflight_moq: usize,
    peak_inflight_moq: usize,
    permit_wait_total_us: u64,
    permit_wait_max_us: u64,
    keyframe_resets: u64,
    keyframe_requests: u64,
}

/// Host-side video queue and sender backpressure telemetry shared by the capture sender and
/// control loop. The control loop folds local queue delay into adaptive bitrate feedback so
/// congestion on the Host's own encoded-frame queue is not invisible when the Viewer reports 0.
#[cfg(feature = "host-platform")]
pub(crate) struct SenderBackpressureState {
    queue_depth: std::sync::atomic::AtomicUsize,
    peak_queue_depth: std::sync::atomic::AtomicUsize,
    queue_wait_max_us: std::sync::atomic::AtomicU64,
    local_queue_tracker: Mutex<DelayGradientTracker>,
    stale_dropped: std::sync::atomic::AtomicU64,
    backpressure_dropped: std::sync::atomic::AtomicU64,
    awaiting_keyframe_skipped: std::sync::atomic::AtomicU64,
    inflight_moq: std::sync::atomic::AtomicUsize,
    peak_inflight_moq: std::sync::atomic::AtomicUsize,
    permit_wait_total_us: std::sync::atomic::AtomicU64,
    permit_wait_max_us: std::sync::atomic::AtomicU64,
    keyframe_resets: std::sync::atomic::AtomicU64,
    keyframe_requests: std::sync::atomic::AtomicU64,
    // reason: keyframe request cooldown is only used by the desktop capture sender and unit tests
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    last_keyframe_request_us: std::sync::atomic::AtomicU64,
}

#[cfg(feature = "host-platform")]
impl Default for SenderBackpressureState {
    fn default() -> Self {
        Self {
            queue_depth: std::sync::atomic::AtomicUsize::new(0),
            peak_queue_depth: std::sync::atomic::AtomicUsize::new(0),
            queue_wait_max_us: std::sync::atomic::AtomicU64::new(0),
            local_queue_tracker: Mutex::new(DelayGradientTracker::default()),
            stale_dropped: std::sync::atomic::AtomicU64::new(0),
            backpressure_dropped: std::sync::atomic::AtomicU64::new(0),
            awaiting_keyframe_skipped: std::sync::atomic::AtomicU64::new(0),
            inflight_moq: std::sync::atomic::AtomicUsize::new(0),
            peak_inflight_moq: std::sync::atomic::AtomicUsize::new(0),
            permit_wait_total_us: std::sync::atomic::AtomicU64::new(0),
            permit_wait_max_us: std::sync::atomic::AtomicU64::new(0),
            keyframe_resets: std::sync::atomic::AtomicU64::new(0),
            keyframe_requests: std::sync::atomic::AtomicU64::new(0),
            last_keyframe_request_us: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

#[cfg(feature = "host-platform")]
impl SenderBackpressureState {
    // reason: sender queue telemetry is driven by the desktop capture sender, while tests cover it on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn observe_queue_depth(&self, depth: usize) {
        use std::sync::atomic::Ordering as A;
        self.queue_depth.store(depth, A::Relaxed);
        self.peak_queue_depth.fetch_max(depth, A::Relaxed);
    }

    // reason: sender queue telemetry is driven by the desktop capture sender, while tests cover it on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn observe_queue_wait_us(&self, wait_us: u64) {
        self.queue_wait_max_us
            .fetch_max(wait_us, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut tracker) = self.local_queue_tracker.lock() {
            tracker.update(wait_us.min(i64::MAX as u64) as i64);
        }
    }

    // reason: sender statistics are driven by the desktop capture sender, while tests cover them on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn observe_sender_stats(&self, stats: VideoSenderStats) {
        use std::sync::atomic::Ordering as A;
        self.inflight_moq.store(stats.inflight_moq, A::Relaxed);
        self.peak_inflight_moq
            .fetch_max(stats.peak_inflight_moq, A::Relaxed);
        self.permit_wait_total_us
            .fetch_max(stats.permit_wait_total_us, A::Relaxed);
        self.permit_wait_max_us
            .fetch_max(stats.permit_wait_max_us, A::Relaxed);
        self.keyframe_resets
            .fetch_max(stats.keyframe_resets, A::Relaxed);
    }

    // reason: sender dispositions are recorded by the desktop capture sender, while tests cover them on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn record_disposition(&self, disposition: FrameDisposition) {
        use std::sync::atomic::Ordering as A;
        match disposition {
            FrameDisposition::Sent => {}
            FrameDisposition::DroppedStale => {
                self.stale_dropped.fetch_add(1, A::Relaxed);
            }
            FrameDisposition::DroppedBackpressure => {
                self.backpressure_dropped.fetch_add(1, A::Relaxed);
            }
            FrameDisposition::SkippedAwaitingKeyframe => {
                self.awaiting_keyframe_skipped.fetch_add(1, A::Relaxed);
            }
        }
    }

    // reason: throttled keyframe requests are issued by the desktop capture sender, while tests cover them on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn request_keyframe_throttled(
        &self,
        capture_ctrl: Option<&PlatformCaptureControl>,
        now_us: u64,
    ) {
        let Some(ctrl) = capture_ctrl else {
            return;
        };
        if !self.claim_keyframe_request_slot(now_us) {
            return;
        }
        ctrl.force_keyframe();
        self.keyframe_requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    // reason: keyframe request cooldown is only used by the desktop capture sender and unit tests
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn claim_keyframe_request_slot(&self, now_us: u64) -> bool {
        use std::sync::atomic::Ordering as A;
        let last = self.last_keyframe_request_us.load(A::Relaxed);
        if last != 0 && now_us.saturating_sub(last) < KEYFRAME_REQUEST_MIN_INTERVAL_US {
            return false;
        }
        if self
            .last_keyframe_request_us
            .compare_exchange(last, now_us, A::AcqRel, A::Relaxed)
            .is_err()
        {
            return false;
        }
        true
    }

    fn local_queue_delay_ms(&self) -> f32 {
        self.local_queue_tracker
            .lock()
            .map(|tracker| tracker.queuing_delay_ms())
            .unwrap_or(0.0)
    }

    // reason: retained as the complete diagnostics snapshot for tests and telemetry inspection
    #[allow(dead_code)]
    fn snapshot(&self) -> SenderBackpressureSnapshot {
        use std::sync::atomic::Ordering as A;
        SenderBackpressureSnapshot {
            queue_depth: self.queue_depth.load(A::Relaxed),
            peak_queue_depth: self.peak_queue_depth.load(A::Relaxed),
            queue_wait_max_ms: self.queue_wait_max_us.load(A::Relaxed) as f32 / 1000.0,
            stale_dropped: self.stale_dropped.load(A::Relaxed),
            backpressure_dropped: self.backpressure_dropped.load(A::Relaxed),
            awaiting_keyframe_skipped: self.awaiting_keyframe_skipped.load(A::Relaxed),
            inflight_moq: self.inflight_moq.load(A::Relaxed),
            peak_inflight_moq: self.peak_inflight_moq.load(A::Relaxed),
            permit_wait_total_us: self.permit_wait_total_us.load(A::Relaxed),
            permit_wait_max_us: self.permit_wait_max_us.load(A::Relaxed),
            keyframe_resets: self.keyframe_resets.load(A::Relaxed),
            keyframe_requests: self.keyframe_requests.load(A::Relaxed),
        }
    }
}

#[cfg(feature = "host-platform")]
// reason: queue wait calculation is only used by the desktop capture sender and unit tests
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn frame_queue_wait_us(timestamp_us: u64, now_us: u64) -> Option<u64> {
    if timestamp_us < EPOCH_TIMESTAMP_THRESHOLD_US || now_us < timestamp_us {
        return None;
    }
    Some(now_us - timestamp_us)
}

#[cfg(feature = "host-platform")]
fn combined_queue_delay_ms(viewer_queue_delay_ms: f32, local_queue_delay_ms: f32) -> Option<f32> {
    let viewer = if viewer_queue_delay_ms.is_finite() {
        viewer_queue_delay_ms.max(0.0)
    } else {
        0.0
    };
    let local = if local_queue_delay_ms.is_finite() {
        local_queue_delay_ms.max(0.0)
    } else {
        0.0
    };
    Some(viewer.max(local))
}

/// Coalescing latest-frame slot between the blocking hardware decoder thread and the `winit`/`wgpu`
/// render thread. Obsolete decoded frames are immediately overwritten and dropped (releasing GPU
/// `CVPixelBuffer`s back to VideoToolbox's pool without ever entering the OS event queue).
#[derive(Clone, Default)]
pub struct LatestFrameSlot {
    inner: Arc<Mutex<Option<(u32, NativeFrameHandle)>>>,
}

impl LatestFrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, frame: NativeFrameHandle) -> bool {
        self.push_display(0, frame)
    }

    /// Wake the consumer only on empty -> occupied. Keep the display ID and pixels in
    /// the same slot so a delayed decoder output cannot be shown against a new input map.
    pub fn push_display(&self, display_id: u32, frame: NativeFrameHandle) -> bool {
        let previous = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace((display_id, frame));
        previous.is_none()
    }

    pub fn take(&self) -> Option<NativeFrameHandle> {
        self.take_display(None)
    }

    /// Drain even on mismatch, so the first matching frame will wake the consumer.
    pub fn take_display(&self, expected: Option<u32>) -> Option<NativeFrameHandle> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|(id, _)| expected.is_none_or(|target| *id == target))
            .map(|(_, frame)| frame)
    }
}

#[test]
fn switching_display_drops_stale_pixels_and_rearms_frame_events() {
    let slot = LatestFrameSlot::new();
    let frame = NativeFrameHandle::CpuBgra {
        width: 1,
        height: 1,
        stride: 4,
        data: vec![0; 4].into(),
    };
    assert!(slot.push_display(7, frame.clone()));
    assert!(!slot.push_display(7, frame.clone()));
    assert!(slot.take_display(Some(9)).is_none());
    assert!(slot.push_display(9, frame));
    assert!(slot.take_display(Some(9)).is_some());
    assert!(slot.take().is_none());
}

/// Output of [`VideoFrameSequencer::push`] ready to be fed straight into the hardware video decoder.
#[derive(Debug, Default)]
pub struct SequencerOutcome {
    /// Frames guaranteed to be in strict monotonic order for the active display (empty if buffered
    /// awaiting an in-flight earlier frame or keyframe).
    pub ready: Vec<EncodedFrame>,
    /// True when the Host switched to a different `display_id` so the hardware decoder should flush
    /// its previous display's DPB before decoding `ready`.
    pub display_changed: bool,
    /// True when a genuine frame gap timed out or overflowed and Viewer should send a PLI keyframe
    /// request for `(display_id)`.
    pub request_pli_display: Option<u32>,
}

/// Lightweight Viewer-side video frame sequencer shared by GUI (`aether-desk`) and headless E2E
/// probe (`aether-viewer probe`).
///
/// Prevents a classic dual-track race where a small P-frame sent via low-latency QUIC datagram
/// (`<= 16 KiB`) overtakes a larger preceding Keyframe or P-frame (`> 16 KiB`) still in flight on
/// a QUIC uni-stream. Feeding P-frame `N+1` before Frame `N` corrupts HEVC/H.264 DPB references
/// and triggers endless `decode_none` + PLI storms.
///
/// - **0.000 ms latency on the common path**: contiguous frames (`frame_id == next_expected`) are
///   emitted immediately without buffering.
/// - **Bounded reorder window**: holds up to `MAX_PENDING` (6) out-of-order frames for at most
///   `MAX_HOLD` (65 ms) waiting for an in-flight uni-stream frame before requesting a clean PLI.
/// - **Display-switch & keyframe epoch safe**: immediately resets on `display_id` change and lets
///   any newer keyframe leap past stale gaps.
#[derive(Debug)]
pub struct VideoFrameSequencer {
    active_display_id: Option<u32>,
    next_expected_frame_id: Option<u32>,
    last_keyframe_id: u32,
    awaiting_keyframe: bool,
    pending: BTreeMap<u32, EncodedFrame>,
    gap_started: Option<Instant>,
    max_hold: Duration,
    max_pending: usize,
}

impl Default for VideoFrameSequencer {
    fn default() -> Self {
        Self::new(Duration::from_millis(65), 6)
    }
}

impl VideoFrameSequencer {
    pub fn new(max_hold: Duration, max_pending: usize) -> Self {
        Self {
            active_display_id: None,
            next_expected_frame_id: None,
            last_keyframe_id: 0,
            awaiting_keyframe: true,
            pending: BTreeMap::new(),
            gap_started: None,
            max_hold,
            max_pending: max_pending.max(2),
        }
    }

    fn is_older(id: u32, reference: u32) -> bool {
        id != reference && id.wrapping_sub(reference) > (u32::MAX / 2)
    }

    /// Insert an encoded frame arrived from either QUIC datagram FEC or MoQ uni-stream.
    pub fn push(&mut self, frame: EncodedFrame, now: Instant) -> SequencerOutcome {
        let mut out = SequencerOutcome::default();
        let disp = frame.display_id;

        if self.active_display_id != Some(disp) {
            self.active_display_id = Some(disp);
            self.next_expected_frame_id = None;
            self.last_keyframe_id = 0;
            self.awaiting_keyframe = true;
            self.pending.clear();
            self.gap_started = None;
            out.display_changed = true;
        }

        if frame.is_keyframe {
            // Drop stale relay keyframes that are strictly older than an already-accepted keyframe
            // within the same display epoch.
            if self.last_keyframe_id > 0 && Self::is_older(frame.frame_id, self.last_keyframe_id) {
                return out;
            }
            let kf_id = frame.frame_id;
            self.last_keyframe_id = kf_id;
            self.awaiting_keyframe = false;
            self.gap_started = None;
            // Drop any buffered frames older than or equal to this keyframe.
            self.pending
                .retain(|&id, _| !Self::is_older(id, kf_id) && id != kf_id);
            out.ready.push(frame);
            self.next_expected_frame_id = Some(kf_id.wrapping_add(1));
            self.drain_contiguous(&mut out.ready);
            if !self.pending.is_empty() {
                self.gap_started = Some(now);
            }
            return out;
        }

        // Non-keyframe (P-frame) path.
        if self.awaiting_keyframe {
            // Hold early P-frames while waiting for an in-flight IDR (allow 300 ms so a 250 KB
            // Relay IDR is never cancelled mid-flight by an impatient PLI!).
            self.insert_bounded(frame);
            let started = *self.gap_started.get_or_insert(now);
            let keyframe_wait = self.max_hold.max(Duration::from_millis(300));
            if now.saturating_duration_since(started) >= keyframe_wait {
                self.gap_started = Some(now);
                out.request_pli_display = Some(disp);
            }
            return out;
        }

        let Some(expected) = self.next_expected_frame_id else {
            self.awaiting_keyframe = true;
            self.insert_bounded(frame);
            self.gap_started = Some(now);
            return out;
        };

        if frame.frame_id == expected {
            // Zero-delay common path!
            out.ready.push(frame);
            self.next_expected_frame_id = Some(expected.wrapping_add(1));
            self.drain_contiguous(&mut out.ready);
            if self.pending.is_empty() {
                self.gap_started = None;
            } else {
                self.gap_started = Some(now);
            }
            return out;
        }

        if Self::is_older(frame.frame_id, expected) {
            // Obsolete duplicate or late P-frame behind already-decoded stream.
            return out;
        }

        // Future P-frame overtook an in-flight large P-frame/Keyframe: buffer briefly!
        self.insert_bounded(frame);
        let started = *self.gap_started.get_or_insert(now);
        if now.saturating_duration_since(started) >= self.max_hold
            || self.pending.len() >= self.max_pending
        {
            // Genuine packet loss: stop feeding broken P-frames into DPB and request clean IDR.
            self.pending.clear();
            self.awaiting_keyframe = true;
            self.gap_started = Some(now);
            out.request_pli_display = Some(disp);
        }
        out
    }

    /// Check whether a pending frame gap has exceeded its hold budget while idle.
    pub fn poll_gap_timeout(&mut self, now: Instant) -> Option<u32> {
        let started = self.gap_started?;
        if self.pending.is_empty() && !self.awaiting_keyframe {
            self.gap_started = None;
            return None;
        }
        let budget = if self.awaiting_keyframe {
            self.max_hold.max(Duration::from_millis(300))
        } else {
            self.max_hold
        };
        if now.saturating_duration_since(started) >= budget {
            self.gap_started = Some(now);
            if !self.awaiting_keyframe {
                self.pending.clear();
                self.awaiting_keyframe = true;
            }
            return self.active_display_id;
        }
        None
    }

    fn insert_bounded(&mut self, frame: EncodedFrame) {
        self.pending.insert(frame.frame_id, frame);
        while self.pending.len() > self.max_pending {
            if let Some(&oldest) = self.pending.keys().next() {
                self.pending.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn drain_contiguous(&mut self, ready: &mut Vec<EncodedFrame>) {
        while let Some(expected) = self.next_expected_frame_id {
            if let Some(next_frame) = self.pending.remove(&expected) {
                ready.push(next_frame);
                self.next_expected_frame_id = Some(expected.wrapping_add(1));
            } else {
                break;
            }
        }
    }
}

/// Spawn the Viewer's 250 Hz (4 ms) coalesced pointer-move sender task.
///
/// The first pointer move after idle is sent immediately with 0 ms delay; rapid gaming-mouse
/// bursts (up to 1000 Hz) are coalesced at 4 ms intervals while preserving exact accumulated
/// `(relative_dx, relative_dy)` deltas.
pub fn spawn_pointer_coalescer(
    conn: AetherConnection,
    mut pointer_rx: mpsc::UnboundedReceiver<PointerMoveDatagram>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut seq = 0u32;
        let min_interval = Duration::from_millis(4);
        let mut last_sent = Instant::now() - min_interval;
        while let Some(mut ptr) = pointer_rx.recv().await {
            let since = last_sent.elapsed();
            if since < min_interval {
                tokio::time::sleep(min_interval - since).await;
            }
            let mut sum_dx = ptr.relative_dx as i32;
            let mut sum_dy = ptr.relative_dy as i32;
            while let Ok(next) = pointer_rx.try_recv() {
                sum_dx += next.relative_dx as i32;
                sum_dy += next.relative_dy as i32;
                ptr.point = next.point;
            }
            ptr.relative_dx = sum_dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            ptr.relative_dy = sum_dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            seq = seq.wrapping_add(1);
            let _ = conn.send_pointer_move(seq, now_us(), &ptr);
            last_sent = Instant::now();
        }
    })
}

/// Spawn the Viewer's reliable input sender (mouse buttons, wheel, keyboard, `ReleaseAllKeys`).
///
/// Automatically migrates the ordered `ReliableInput` stream onto the promoted physical-NIC direct
/// QUIC link as soon as P2P hole-punching completes (eliminating relay click/key lag), and
/// transparently fails back to the baseline `iroh` link if the direct UDP path ever drops.
pub fn spawn_reliable_input_sender(
    conn: AetherConnection,
    mut input_tx: ReliableInputSender,
    mut reliable_rx: mpsc::UnboundedReceiver<ReliableInputEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let on_direct = input_tx.is_direct();
            tokio::select! {
                _ = conn.wait_direct_link_changed(on_direct) => {
                    let now_direct = conn.has_direct_link();
                    if now_direct != on_direct {
                        if let Ok(new_tx) = conn.open_reliable_input_stream().await {
                            let mut old_tx = std::mem::replace(&mut input_tx, new_tx);
                            let _ = old_tx.finish();
                            info!(
                                direct = input_tx.is_direct(),
                                "migrated ReliableInput stream to active transport path"
                            );
                        }
                    }
                }
                maybe_ev = reliable_rx.recv() => {
                    let Some(ev) = maybe_ev else { break };
                    if input_tx.send(&ev).await.is_err() {
                        // Direct link may have dropped mid-send; transparently re-open on baseline.
                        match conn.open_reliable_input_stream().await {
                            Ok(new_tx) => {
                                input_tx = new_tx;
                                if input_tx.send(&ev).await.is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        }
        let _ = input_tx.finish();
    })
}

#[cfg(feature = "host-platform")]
mod host_runtime {
    use super::*;

    // Host pause, viewer preference and session lifetime are independent.
    // Remote SetInputMode can only change the viewer preference.
    #[derive(Clone, Default)]
    pub struct InputGate {
        pub(super) viewer_only: Arc<AtomicBool>,
        pub(super) stopped: Arc<AtomicBool>,
    }

    impl InputGate {
        pub(super) fn blocked(&self, host_paused: &AtomicBool) -> bool {
            self.stopped.load(Ordering::Acquire)
                || self.viewer_only.load(Ordering::Acquire)
                || host_paused.load(Ordering::Acquire)
        }
    }

    /// Active Host-side input & ping-responder task handles (aborted cleanly when session ends).
    pub struct HostInputTasks {
        pub uni_task: JoinHandle<()>,
        pub dg_task: JoinHandle<()>,
        pub view_only: Arc<AtomicBool>,
        gate: InputGate,
        input_tx: std::sync::mpsc::Sender<ReliableInputEvent>,
        shortcut_tx: Option<std::sync::mpsc::Sender<SystemShortcut>>,
        wake_tx: Option<std::sync::mpsc::SyncSender<()>>,
        /// Dedicated injection thread; joined (bounded) so `release_all_keys()` is complete before
        /// a retiring session's stop signal and connection close are sent.
        input_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    impl Drop for HostInputTasks {
        fn drop(&mut self) {
            self.abort();
        }
    }

    impl HostInputTasks {
        /// Upper bound for waiting on the injection thread's final `release_all_keys()`.
        const INPUT_RELEASE_WAIT: Duration = Duration::from_secs(2);

        /// Block further input, abort the protocol tasks, and return only after the injection
        /// thread finished `release_all_keys()` (bounded wait), so no key or button stays held
        /// once control stops.
        pub fn release_and_abort(&self) {
            self.gate.stopped.store(true, Ordering::Release);
            if let Some(wake) = &self.wake_tx {
                let _ = wake.try_send(());
            }
            self.uni_task.abort();
            self.dg_task.abort();
            self.wait_input_thread_released();
        }

        pub fn abort(&self) {
            self.release_and_abort();
        }

        fn wait_input_thread_released(&self) {
            let handle = self
                .input_thread
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            let Some(handle) = handle else {
                return;
            };
            let deadline = Instant::now() + Self::INPUT_RELEASE_WAIT;
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
            // A wedged injector is detached instead of blocking session teardown forever.
        }

        pub fn shortcut_dispatcher(&self) -> Option<HostShortcutDispatcher> {
            Some(HostShortcutDispatcher {
                input_tx: self.input_tx.clone(),
                shortcut_tx: self.shortcut_tx.clone()?,
                wake_tx: self.wake_tx.clone()?,
            })
        }
    }

    /// Cloneable handle to trigger one-click OS system shortcuts on the dedicated Host input thread.
    #[derive(Clone)]
    pub struct HostShortcutDispatcher {
        pub(super) input_tx: std::sync::mpsc::Sender<ReliableInputEvent>,
        pub(super) shortcut_tx: std::sync::mpsc::Sender<SystemShortcut>,
        pub(super) wake_tx: std::sync::mpsc::SyncSender<()>,
    }

    impl HostShortcutDispatcher {
        pub fn send(&self, sc: SystemShortcut) {
            let _ = self.shortcut_tx.send(sc);
            let _ = self.wake_tx.try_send(());
        }
    }

    /// Spawn Host input injection tasks with default read-write input enabled.
    pub fn spawn_host_input_tasks(conn: &AetherConnection) -> HostInputTasks {
        spawn_host_input_tasks_with_guard(conn, Arc::new(AtomicBool::new(false)))
    }

    /// Spawn the Host's non-blocking `PingProbe` responder, reliable input receiver, and dedicated OS
    /// input injection thread (`MacInputInjector` / `WinInputInjector` / `LinuxInputInjector`) with
    /// latest-pointer coalescing, `view_only` enforcement, one-click system shortcut execution,
    /// and automatic `ReleaseAllKeys` safety guard on disconnect.
    pub fn spawn_host_input_tasks_with_guard(
        conn: &AetherConnection,
        view_only: Arc<AtomicBool>,
    ) -> HostInputTasks {
        spawn_host_input_tasks_with_guard_and_injection(conn, view_only, true)
    }

    /// As [`spawn_host_input_tasks_with_guard`], with an explicit switch for OS-level input
    /// injection. Protocol input and `PingProbe` remain active even when injection is disabled.
    pub fn spawn_host_input_tasks_with_guard_and_injection(
        conn: &AetherConnection,
        view_only: Arc<AtomicBool>,
        allow_os_input_injection: bool,
    ) -> HostInputTasks {
        spawn_input_with_gate(
            conn,
            view_only,
            allow_os_input_injection,
            InputGate::default(),
        )
    }

    fn spawn_input_with_gate(
        conn: &AetherConnection,
        view_only: Arc<AtomicBool>,
        allow_os_input_injection: bool,
        gate: InputGate,
    ) -> HostInputTasks {
        let (input_reliable_tx, latest_ptr_slot, shortcut_tx, input_wake_tx, input_thread) = {
            let (rel_tx, rel_rx) = std::sync::mpsc::channel::<ReliableInputEvent>();
            let (sc_tx, sc_rx) = std::sync::mpsc::channel::<SystemShortcut>();
            let latest_ptr: Arc<Mutex<Option<PointerMoveDatagram>>> = Arc::new(Mutex::new(None));
            let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel::<()>(1);
            let ptr_slot_thread = Arc::clone(&latest_ptr);
            let vo_thread = Arc::clone(&view_only);
            let thread_gate = gate.clone();
            let session = conn.clone();
            let ended = move || thread_gate.stopped.load(Ordering::Acquire) || session.is_closed();
            let inject_gate = gate.clone();
            let input_thread = if allow_os_input_injection {
                std::thread::Builder::new()
                    .name("aether-host-input".to_string())
                    .spawn(move || {
                        use aether_platform::InputInjector;
                        #[cfg(target_os = "macos")]
                        let mut injector = aether_platform::macos::MacInputInjector;
                        #[cfg(target_os = "windows")]
                        let mut injector = aether_platform::windows::WinInputInjector::default();
                        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                        let mut injector = aether_platform::linux::LinuxInputInjector::default();

                        'input: while wake_rx.recv().is_ok() && !ended() {
                            while let Ok(ev) = rel_rx.try_recv() {
                                if ended() {
                                    break 'input;
                                }
                                if inject_gate.blocked(&vo_thread)
                                    && !matches!(ev, ReliableInputEvent::ReleaseAllKeys)
                                {
                                    continue;
                                }
                                if let Err(e) = injector.inject_reliable(ev) {
                                    warn!(error = %e, "reliable input injection failed");
                                }
                            }
                            while let Ok(sc) = sc_rx.try_recv() {
                                if ended() {
                                    break 'input;
                                }
                                if inject_gate.blocked(&vo_thread) {
                                    continue;
                                }
                                if let Err(e) = execute_system_shortcut(sc, &mut injector) {
                                    warn!(error = %e, ?sc, "system shortcut execution failed");
                                }
                            }
                            let maybe_ptr = ptr_slot_thread.lock().ok().and_then(|mut g| g.take());
                            if !ended() && !inject_gate.blocked(&vo_thread) {
                                if let Some(ptr) = maybe_ptr {
                                    let _ = injector.inject_pointer(ptr);
                                }
                            }
                        }
                        let _ = injector.release_all_keys();
                    })
                    .ok()
            } else {
                // Benchmarks/probes can still exercise protocol input and PingProbe without
                // constructing an OS input injector or sending synthetic events to the desktop.
                std::thread::Builder::new()
                    .name("aether-host-input-disabled".to_string())
                    .spawn(move || {
                        while wake_rx.recv().is_ok() && !ended() {
                            while rel_rx.try_recv().is_ok() {}
                            while sc_rx.try_recv().is_ok() {}
                            let _ = ptr_slot_thread.lock().ok().and_then(|mut g| g.take());
                        }
                    })
                    .ok()
            };
            (rel_tx, latest_ptr, sc_tx, wake_tx, input_thread)
        };

        let conn_for_uni = conn.clone();
        let rel_tx_uni = input_reliable_tx.clone();
        let wake_uni = input_wake_tx.clone();
        let uni_task = tokio::spawn(async move {
            let mut readers = tokio::task::JoinSet::new();
            while let Ok(channel) = conn_for_uni.accept_uni_channel().await {
                if let IncomingUniChannel::ReliableInput(mut rx) = channel {
                    let rel_tx_s = rel_tx_uni.clone();
                    let wake_s = wake_uni.clone();
                    while readers.try_join_next().is_some() {}
                    readers.spawn(async move {
                        while let Ok(Some(ev)) = rx.recv().await {
                            let _ = rel_tx_s.send(ev);
                            let _ = wake_s.try_send(());
                        }
                    });
                }
            }
            readers.shutdown().await;
            let _ = rel_tx_uni.send(ReliableInputEvent::ReleaseAllKeys);
            let _ = wake_uni.try_send(());
        });

        let conn_for_dg = conn.clone();
        let ptr_slot_dg = Arc::clone(&latest_ptr_slot);
        let wake_dg = input_wake_tx.clone();
        let dg_task = tokio::spawn(async move {
            let mut reply_seq = 0u32;
            while let Ok(raw) = conn_for_dg.read_datagram().await {
                if let Ok((hdr, _)) = DatagramHeader::decode(raw.clone()) {
                    match hdr.kind {
                        DatagramKind::PingProbe => {
                            if let Ok((_, probe)) = decode_datagram_payload::<PingProbePayload>(raw)
                            {
                                if !probe.is_reply {
                                    let reply = PingProbePayload {
                                        probe_id: probe.probe_id,
                                        is_reply: true,
                                        sender_timestamp_us: now_us(),
                                        echoed_timestamp_us: probe.sender_timestamp_us,
                                    };
                                    reply_seq = reply_seq.wrapping_add(1);
                                    let _ =
                                        conn_for_dg.send_ping_probe(reply_seq, now_us(), &reply);
                                }
                            }
                        }
                        DatagramKind::PointerMove => {
                            if let Ok((_, ptr)) =
                                decode_datagram_payload::<PointerMoveDatagram>(raw)
                            {
                                if let Ok(mut g) = ptr_slot_dg.lock() {
                                    *g = Some(ptr);
                                }
                                let _ = wake_dg.try_send(());
                            }
                        }
                        _ => {}
                    }
                }
            }
        });

        HostInputTasks {
            uni_task,
            dg_task,
            view_only,
            gate,
            input_tx: input_reliable_tx,
            shortcut_tx: Some(shortcut_tx),
            wake_tx: Some(input_wake_tx),
            input_thread: Mutex::new(input_thread),
        }
    }

    /// Platform-agnostic live capture control handle (macOS VideoToolbox / Windows Media Foundation).
    #[derive(Clone)]
    pub enum PlatformCaptureControl {
        #[cfg(target_os = "macos")]
        Mac(aether_platform::macos::MacCaptureControl),
        #[cfg(target_os = "windows")]
        Win(aether_platform::windows::WinCaptureControl),
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        None,
    }

    impl PlatformCaptureControl {
        pub fn force_keyframe(&self) {
            match self {
                #[cfg(target_os = "macos")]
                Self::Mac(c) => c.force_keyframe(),
                #[cfg(target_os = "windows")]
                Self::Win(c) => c.force_keyframe(),
                #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                Self::None => {}
            }
        }

        pub fn set_bitrate_kbps(&self, bitrate_kbps: u32) {
            match self {
                #[cfg(target_os = "macos")]
                Self::Mac(c) => c.set_bitrate_kbps(bitrate_kbps),
                #[cfg(target_os = "windows")]
                Self::Win(c) => c.set_bitrate_kbps(bitrate_kbps),
                #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                Self::None => {
                    let _ = bitrate_kbps;
                }
            }
        }
    }

    /// Status callback events emitted by [`start_host_desktop_stream`] for GUI logs or headless tracing.
    #[derive(Debug, Clone)]
    pub enum HostStreamEvent {
        CaptureStarted {
            backend: &'static str,
            width: u32,
            height: u32,
            fps: u16,
        },
        CaptureFailed(String),
        FirstFrameSent {
            frame_id: u32,
            bytes: usize,
            delivery_mode: VideoDeliveryMode,
        },
        SendError(String),
    }

    /// Per-session Host security, privacy curtain, virtual display, and power policy.
    #[derive(Clone)]
    pub struct HostSessionPolicy {
        pub privacy: PrivacyCurtainController,
        pub auto_privacy_config: Option<PrivacyScreenConfig>,
        /// Live Host-configured default privacy screensaver (e.g. custom wallpaper / text).
        /// When a remote Viewer requests `SetPrivacyScreen(enabled=true, SolidBlack)` (such as a
        /// mobile 1-tap toggle), the Host upgrades it to this custom wallpaper/screensaver!
        pub host_default_privacy: Option<Arc<std::sync::RwLock<PrivacyScreenConfig>>>,
        pub allow_power_control: Arc<AtomicBool>,
        pub lock_on_disconnect: bool,
        pub peer_permissions: PeerPermissions,
        /// Optional live permission snapshot shared with the Host ACL. When present, permission
        /// checks read this lock so narrowing/widening applies to an already-running session.
        pub live_permissions: Option<Arc<std::sync::RwLock<PeerPermissions>>>,
        pub audit_logger: Option<AuditLogger>,
        pub view_only_flag: Arc<AtomicBool>,
        pub input_gate: InputGate,
        pub shortcut_dispatcher: Option<HostShortcutDispatcher>,
        pub allow_virtual_display_match: bool,
        /// Whether desktop video, still-RGB refinement, and audio frames may traverse the Relay
        /// server when `PathMode != DirectP2p`. Defaults to `false` (Relay carries signaling/control
        /// only; media starts automatically once P2P direct link is established).
        pub allow_relay_media: bool,
        /// When false, protocol input is received/acknowledged but no OS-level input injector is
        /// created. Used by automated probes/benchmarks to avoid synthesizing local desktop input.
        pub allow_os_input_injection: bool,
    }

    /// Record a desktop-session audit event with the canonical privacy-safe peer tag. Detail text
    /// (including privacy status summaries) is always sanitized and length-bounded before writing.
    #[cfg(feature = "host-platform")]
    pub(super) fn record_desktop_session_audit(
        logger: &AuditLogger,
        peer_id: &str,
        action: &str,
        detail: impl Into<String>,
        allowed: bool,
    ) {
        let peer_tag = crate::tunnel::audit_peer_tag(peer_id);
        let detail = sanitize_audit_text(&detail.into(), 160);
        logger.record(&peer_tag, action, detail, allowed);
    }

    impl HostSessionPolicy {
        /// Control messages and the injection thread share a single lifetime and
        /// viewer preference even when no shortcut dispatcher is installed.
        pub fn spawn_input(&mut self, conn: &AetherConnection) -> HostInputTasks {
            let tasks = spawn_input_with_gate(
                conn,
                self.view_only_flag.clone(),
                self.allow_os_input_injection,
                self.input_gate.clone(),
            );
            self.shortcut_dispatcher = tasks.shortcut_dispatcher();
            tasks
        }

        pub fn permissions(&self) -> PeerPermissions {
            self.live_permissions
                .as_ref()
                .and_then(|live| live.read().ok().map(|guard| *guard))
                .unwrap_or(self.peer_permissions)
        }

        pub fn desktop_access(&self) -> aether_protocol::control::DesktopAccess {
            let perms = self.permissions();
            aether_protocol::control::DesktopAccess {
                input_control: self.allow_os_input_injection && perms.input_control,
                audio: perms.audio,
                clipboard: perms.clipboard,
                privacy_screen: perms.privacy_screen,
            }
        }

        pub(super) fn restrict_preference(
            &self,
            pref: &mut aether_protocol::control::SessionPreference,
        ) {
            let perms = self.permissions();
            pref.enable_clipboard_sync &= perms.clipboard;
            pref.enable_audio &= perms.audio;
        }

        pub(super) fn power_allowed(&self) -> bool {
            self.allow_power_control.load(Ordering::Relaxed) && self.permissions().power_control
        }

        pub(super) fn shortcut_allowed(&self, shortcut: SystemShortcut) -> bool {
            self.allow_os_input_injection
                && self.permissions().input_control
                && !self.input_gate.blocked(&self.view_only_flag)
                && (shortcut != SystemShortcut::LockScreen || self.power_allowed())
        }

        pub(super) fn apply_privacy_defaults(&self, cfg: &mut PrivacyScreenConfig) {
            if !cfg.enabled {
                return;
            }
            if let Some(host) = self
                .host_default_privacy
                .as_ref()
                .and_then(|lock| lock.read().ok())
            {
                cfg.block_local_input |= host.block_local_input;
                if matches!(
                    cfg.mode,
                    aether_protocol::control::PrivacyScreenMode::SolidBlack
                ) {
                    cfg.mode = host.mode.clone();
                }
            }
        }

        pub(super) fn set_view_only(&self, requested: bool) {
            let blocked = requested || !self.desktop_access().input_control;
            let was_blocked = self.input_gate.viewer_only.swap(blocked, Ordering::AcqRel);
            if blocked && !was_blocked {
                if let Some(dispatch) = &self.shortcut_dispatcher {
                    // The control stream may overtake the reliable input stream.
                    let _ = dispatch.input_tx.send(ReliableInputEvent::ReleaseAllKeys);
                    let _ = dispatch.wake_tx.try_send(());
                }
            }
        }
    }

    impl Default for HostSessionPolicy {
        fn default() -> Self {
            Self {
                privacy: PrivacyCurtainController::new(),
                auto_privacy_config: None,
                host_default_privacy: None,
                allow_power_control: Arc::new(AtomicBool::new(false)),
                lock_on_disconnect: false,
                peer_permissions: PeerPermissions::default(),
                live_permissions: None,
                audit_logger: None,
                view_only_flag: Arc::new(AtomicBool::new(false)),
                input_gate: InputGate::default(),
                shortcut_dispatcher: None,
                allow_virtual_display_match: true,
                allow_relay_media: false,
                allow_os_input_injection: true,
            }
        }
    }

    /// Returns `true` when Host is permitted to capture and transmit desktop video/still/audio
    /// frames on the current link path.
    #[inline]
    pub fn should_allow_desktop_media(allow_relay_media: bool, path_mode: PathMode) -> bool {
        allow_relay_media || path_mode == PathMode::DirectP2p
    }

    /// Running Host desktop video stream + closed-loop control listener handles.
    pub struct HostStreamTasks {
        pub stream_task: Arc<Mutex<Option<JoinHandle<()>>>>,
        pub ctrl_task: JoinHandle<()>,
        audio_stop: Arc<AtomicBool>,
        privacy: PrivacyCurtainController,
        lock_on_disconnect: bool,
    }

    impl HostStreamTasks {
        pub fn abort(&self) {
            self.audio_stop.store(true, Ordering::Relaxed);
            self.ctrl_task.abort();
            if let Ok(mut guard) = self.stream_task.lock() {
                if let Some(t) = guard.take() {
                    t.abort();
                }
            }
            // Guaranteed safety teardown: always hide privacy curtain when session terminates.
            self.privacy.disable();
            if self.lock_on_disconnect {
                let _ = execute_power_action(RemotePowerAction::LockScreen);
            }
        }
    }

    /// Enumerate active local displays across macOS, Windows, and Linux with a safe fallback descriptor.
    pub fn enumerate_host_displays() -> Vec<DisplayDescriptor> {
        #[cfg(target_os = "macos")]
        {
            let found = aether_platform::macos::list_displays();
            if !found.is_empty() {
                return found;
            }
        }
        #[cfg(target_os = "windows")]
        {
            let found = aether_platform::windows::list_displays();
            if !found.is_empty() {
                return found;
            }
        }
        #[cfg(target_os = "linux")]
        {
            let found = aether_platform::linux::list_displays();
            if !found.is_empty() {
                return found;
            }
        }
        vec![DisplayDescriptor {
            display_id: 0,
            name: "Primary Display".to_string(),
            width: 2560,
            height: 1440,
            scale_factor_milli: 1000,
            refresh_hz: 60,
            is_virtual: false,
            is_primary: true,
        }]
    }

    #[derive(Clone)]
    pub(super) struct DisplaySwitchRuntime {
        negotiated: crate::negotiation::NegotiatedMedia,
        preference: Arc<Mutex<aether_protocol::control::SessionPreference>>,
        client_max_width: u32,
        client_max_height: u32,
        displays: Vec<DisplayDescriptor>,
        observed_loss_bits: Arc<AtomicU32>,
        audio_enabled: Arc<AtomicBool>,
        allow_relay_media: bool,
        notice_tx: mpsc::Sender<ControlMessage>,
        on_event: Arc<dyn Fn(HostStreamEvent) + Send + Sync>,
        pub(super) stream_task_slot: Arc<Mutex<Option<JoinHandle<()>>>>,
        /// Set once the initial synchronous capture attempt has populated `stream_task_slot`.
        /// The control loop starts before DXGI/NVENC initialization so DirectUpgradeOffer can be
        /// answered immediately, but it must not interpret the still-`None` slot as a dead
        /// capture pipeline and start a second one concurrently.
        pub(super) initial_capture_attempted: Arc<AtomicBool>,
        /// Wakes control-loop restart paths once the synchronous initial capture attempt has
        /// published its ownership slots.
        pub(super) initial_capture_notify: Arc<Notify>,
        /// Serializes capture transition attempts (restart or failed-capture recovery) across
        /// DirectUpgrade, retry, SelectDisplay, and macOS virtual-display paths.
        pub(super) capture_transition_in_progress: Arc<AtomicBool>,
        capture_done_slot: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
        capture_ctrl_tx: tokio::sync::watch::Sender<Option<PlatformCaptureControl>>,
        sender_backpressure: Arc<SenderBackpressureState>,
    }

    /// RAII ownership token for one capture transition. Dropping it releases the transition
    /// slot even if a caller returns early or is cancelled.
    pub(super) struct CaptureTransitionGuard {
        in_progress: Arc<AtomicBool>,
    }

    impl Drop for CaptureTransitionGuard {
        fn drop(&mut self) {
            self.in_progress.store(false, Ordering::Release);
        }
    }

    /// A replacement capture pipeline may only start after the initial capture attempt has
    /// finished, no transition is already in progress, and no live stream task is left behind.
    // reason: capture restart gating is driven by the desktop capture paths and covered by tests on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub(super) fn capture_restart_allowed(rt: &DisplaySwitchRuntime) -> bool {
        rt.initial_capture_attempted.load(Ordering::Acquire)
            && !rt.capture_transition_in_progress.load(Ordering::Acquire)
            && rt.stream_task_slot.lock().ok().is_some_and(|g| g.is_none())
    }

    /// Wait until the initial synchronous capture attempt has published its slot. Restart paths
    /// must never inspect the still-`None` slot before this point and mistake initialization for
    /// a dead pipeline.
    pub(super) async fn wait_for_initial_capture_attempt(rt: &DisplaySwitchRuntime) {
        if !rt.initial_capture_attempted.load(Ordering::Acquire) {
            let notified = rt.initial_capture_notify.notified();
            tokio::pin!(notified);
            // Register before re-checking the flag so a notification between the first load and
            // `notified()` cannot be lost.
            notified.as_mut().enable();
            if !rt.initial_capture_attempted.load(Ordering::Acquire) {
                notified.await;
            }
        }
    }

    /// Wait until the initial synchronous capture attempt has published its slot, then require
    /// capture ownership to be free. DirectUpgrade and the bounded retry path use this gate so
    /// they only start a replacement pipeline when the initial attempt failed to leave one live.
    // reason: capture restart gating is driven by the desktop capture paths and covered by tests on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub(super) async fn wait_for_capture_restart_allowed(rt: &DisplaySwitchRuntime) -> bool {
        wait_for_initial_capture_attempt(rt).await;
        capture_restart_allowed(rt)
    }

    /// Atomically claim the single capture-transition slot. Returns `None` while the initial
    /// capture attempt is still running or another transition owns the slot.
    pub(super) fn try_begin_capture_transition(
        rt: &DisplaySwitchRuntime,
    ) -> Option<CaptureTransitionGuard> {
        if !rt.initial_capture_attempted.load(Ordering::Acquire) {
            return None;
        }
        if rt
            .capture_transition_in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        Some(CaptureTransitionGuard {
            in_progress: Arc::clone(&rt.capture_transition_in_progress),
        })
    }

    /// Atomically claim a transition only when no replacement pipeline is already live.
    // reason: capture restart gating is driven by the desktop capture paths and covered by tests on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub(super) fn try_begin_capture_restart(
        rt: &DisplaySwitchRuntime,
    ) -> Option<CaptureTransitionGuard> {
        let guard = try_begin_capture_transition(rt)?;
        let slot_empty = rt.stream_task_slot.lock().ok().is_some_and(|g| g.is_none());
        if slot_empty {
            Some(guard)
        } else {
            drop(guard);
            None
        }
    }

    /// Wait for initial capture publication, then atomically claim a restart slot.
    // reason: capture restart gating is driven by the desktop capture paths and covered by tests on all hosts
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub(super) async fn acquire_capture_restart(
        rt: &DisplaySwitchRuntime,
    ) -> Option<CaptureTransitionGuard> {
        wait_for_initial_capture_attempt(rt).await;
        try_begin_capture_restart(rt)
    }

    /// Publish the initial capture attempt and wake any restart path that was waiting for it.
    pub(super) fn mark_initial_capture_attempted(rt: &DisplaySwitchRuntime) {
        rt.initial_capture_attempted.store(true, Ordering::Release);
        rt.initial_capture_notify.notify_waiters();
    }

    /// Stop the currently owned capture pipeline and wait for its OS bridge to release native
    /// resources before the caller may install a replacement pipeline.
    pub(super) async fn stop_capture_pipeline(rt: &DisplaySwitchRuntime) {
        if let Ok(mut guard) = rt.stream_task_slot.lock() {
            if let Some(prev) = guard.take() {
                prev.abort();
            }
        }
        let _ = rt.capture_ctrl_tx.send(None);
        let prev_done = rt.capture_done_slot.lock().ok().and_then(|mut g| g.take());
        if let Some(done_rx) = prev_done {
            let _ = tokio::time::timeout(Duration::from_millis(600), done_rx).await;
        } else {
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    }

    /// Serialize replacing the capture pipeline: wait for the initial attempt, atomically claim
    /// the transition slot, then stop and drain any live pipeline. The returned guard must be
    /// held until the replacement pipeline's slots have been installed.
    pub(super) async fn prepare_capture_restart(
        rt: &DisplaySwitchRuntime,
    ) -> Option<CaptureTransitionGuard> {
        wait_for_initial_capture_attempt(rt).await;
        let guard = try_begin_capture_transition(rt)?;
        stop_capture_pipeline(rt).await;
        Some(guard)
    }

    #[cfg(test)]
    impl DisplaySwitchRuntime {
        /// Test-only constructor exposing the two capture ownership slots while keeping all
        /// production fields private to the runtime module.
        pub(super) fn test_capture_ownership_runtime(
            stream_task_slot: Arc<Mutex<Option<JoinHandle<()>>>>,
            initial_capture_attempted: Arc<AtomicBool>,
        ) -> Self {
            let (capture_ctrl_tx, _capture_ctrl_rx) =
                tokio::sync::watch::channel::<Option<PlatformCaptureControl>>(None);
            Self {
                negotiated: crate::negotiation::NegotiatedMedia {
                    codec: aether_protocol::media::VideoCodec::Hevc,
                    bit_depth: aether_protocol::media::BitDepth::Bit8,
                    chroma: aether_protocol::media::ChromaSubsampling::Yuv420,
                    still_rgb_refinement_enabled: false,
                },
                preference: Arc::new(Mutex::new(
                    crate::config::ViewerConfig::default().default_preference,
                )),
                client_max_width: 1920,
                client_max_height: 1080,
                displays: Vec::new(),
                observed_loss_bits: Arc::new(AtomicU32::new(0)),
                audio_enabled: Arc::new(AtomicBool::new(false)),
                allow_relay_media: false,
                notice_tx: mpsc::channel(1).0,
                on_event: Arc::new(|_| {}),
                stream_task_slot,
                initial_capture_attempted,
                initial_capture_notify: Arc::new(Notify::new()),
                capture_transition_in_progress: Arc::new(AtomicBool::new(false)),
                capture_done_slot: Arc::new(Mutex::new(None)),
                capture_ctrl_tx,
                sender_backpressure: Arc::new(SenderBackpressureState::default()),
            }
        }
    }

    /// Start the OS-native hardware screen capture pipeline with default policy.
    pub fn start_host_desktop_stream(
        conn: &AetherConnection,
        session: HostSession,
        displays: &[DisplayDescriptor],
        on_event: Arc<dyn Fn(HostStreamEvent) + Send + Sync>,
    ) -> HostStreamTasks {
        start_host_desktop_stream_with_policy(
            conn,
            session,
            displays,
            HostSessionPolicy::default(),
            on_event,
        )
    }

    /// Start the OS-native hardware screen capture pipeline, zero-copy async video sender, and
    /// closed-loop control listener with full Privacy Screen, Virtual Display Resolution Match,
    /// System Shortcuts, Per-Peer ACL, and Power Policy enforcement.
    pub fn start_host_desktop_stream_with_policy(
        conn: &AetherConnection,
        session: HostSession,
        displays: &[DisplayDescriptor],
        policy: HostSessionPolicy,
        on_event: Arc<dyn Fn(HostStreamEvent) + Send + Sync>,
    ) -> HostStreamTasks {
        let HostSession {
            control,
            negotiated,
            negotiated_features,
            mut preference,
            client_max_width,
            client_max_height,
            ..
        } = session;
        let peer_supports_host_notice =
            (negotiated_features & aether_protocol::control::features::HOST_NOTICE) != 0;
        if !policy.desktop_access().input_control {
            policy.view_only_flag.store(true, Ordering::Relaxed);
        }
        let observed_loss_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let rate_ctrl = Arc::new(Mutex::new(AdaptiveRateController::from_preset(
            preference.quality_preset,
            preference.target_fps,
        )));
        let initial_bitrate_kbps = rate_ctrl
            .lock()
            .map(|g| g.current_bitrate_kbps)
            .unwrap_or(14_000);
        policy.restrict_preference(&mut preference);
        let initial_clipboard_enabled = preference.enable_clipboard_sync;
        let audio_enabled = Arc::new(AtomicBool::new(preference.enable_audio));
        let audio_stop = Arc::new(AtomicBool::new(false));

        let (ctrl_tx, ctrl_rx) = control.split();
        let (capture_ctrl_tx, capture_ctrl_rx) =
            tokio::sync::watch::channel::<Option<PlatformCaptureControl>>(None);
        let (notice_tx, notice_rx) = mpsc::channel::<ControlMessage>(16);
        if peer_supports_host_notice && !policy.desktop_access().input_control {
            let _ = notice_tx.try_send(ControlMessage::HostNotice {
                level: 0,
                message: "仅查看模式，对方未开放键鼠控制".into(),
            });
        }
        let stream_task_slot: Arc<Mutex<Option<JoinHandle<()>>>> = Arc::new(Mutex::new(None));
        let initial_capture_attempted = Arc::new(AtomicBool::new(false));
        let initial_capture_notify = Arc::new(Notify::new());
        let capture_transition_in_progress = Arc::new(AtomicBool::new(false));
        let capture_done_slot: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>> =
            Arc::new(Mutex::new(None));
        let sender_backpressure = Arc::new(SenderBackpressureState::default());

        // Wrap `on_event` so capture failures are ALWAYS logged to tracing (`aether-desk.log`) AND
        // forwarded as `ControlMessage::HostNotice` to the Viewer (deduplicated so retries never spam).
        let raw_on_event = on_event;
        let notice_tx_ev = notice_tx.clone();
        let last_notice_sent: Arc<Mutex<Option<(u8, String)>>> = Arc::new(Mutex::new(None));
        let on_event: Arc<dyn Fn(HostStreamEvent) + Send + Sync> =
            Arc::new(move |ev: HostStreamEvent| {
                let emit_notice = |level: u8, message: String| {
                    if !peer_supports_host_notice {
                        return;
                    }
                    let changed = last_notice_sent.lock().ok().is_none_or(|mut g| {
                        if g.as_ref() == Some(&(level, message.clone())) {
                            false
                        } else {
                            *g = Some((level, message.clone()));
                            true
                        }
                    });
                    if changed {
                        let _ =
                            notice_tx_ev.try_send(ControlMessage::HostNotice { level, message });
                    }
                };
                match &ev {
                    HostStreamEvent::CaptureStarted {
                        backend,
                        width,
                        height,
                        fps,
                    } => {
                        info!(
                            backend,
                            width, height, fps, "host screen capture pipeline started"
                        );
                        emit_notice(0, String::new());
                    }
                    HostStreamEvent::CaptureFailed(err) => {
                        warn!(error = %err, "host screen capture pipeline failed to start");
                        emit_notice(2, format!("被控端画面采集暂不可用：{err}"));
                    }
                    _ => {}
                }
                raw_on_event(ev);
            });

        let allow_relay_media = policy.allow_relay_media;
        let switch_rt = DisplaySwitchRuntime {
            negotiated,
            preference: Arc::new(Mutex::new(preference.clone())),
            client_max_width,
            client_max_height,
            displays: displays.to_vec(),
            observed_loss_bits: observed_loss_bits.clone(),
            audio_enabled: Arc::clone(&audio_enabled),
            allow_relay_media,
            notice_tx: notice_tx.clone(),
            on_event: on_event.clone(),
            stream_task_slot: Arc::clone(&stream_task_slot),
            initial_capture_attempted: Arc::clone(&initial_capture_attempted),
            initial_capture_notify: Arc::clone(&initial_capture_notify),
            capture_transition_in_progress: Arc::clone(&capture_transition_in_progress),
            capture_done_slot: Arc::clone(&capture_done_slot),
            capture_ctrl_tx: capture_ctrl_tx.clone(),
            sender_backpressure: Arc::clone(&sender_backpressure),
        };

        // Spawn Windows WASAPI Loopback audio streamer independently of display switches so audio
        // stays glitch-free even when switching monitors.
        #[cfg(target_os = "windows")]
        {
            let conn_audio = conn.clone();
            let enabled_audio = Arc::clone(&audio_enabled);
            let stop_audio = Arc::clone(&audio_stop);
            let _ = std::thread::Builder::new()
                .name("aether-win-audio-tx".to_string())
                .spawn(move || {
                    let Ok(cap) = aether_platform::windows::WinAudioCapturer::start() else {
                        debug!("Windows WASAPI loopback audio unavailable; continuing video-only");
                        return;
                    };
                    let mut encoder = aether_media::audio::StereoImaAdpcmEncoder::new();
                    let mut seq = 0u32;
                    while !stop_audio.load(Ordering::Relaxed) {
                        match cap.audio_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(pcm) => {
                                if !enabled_audio.load(Ordering::Relaxed)
                                    || !should_allow_desktop_media(
                                        allow_relay_media,
                                        conn_audio.link_metrics(0.0).path_mode,
                                    )
                                {
                                    continue;
                                }
                                for pkt in encoder.push_interleaved_48k_stereo(&pcm) {
                                    seq = seq.wrapping_add(1);
                                    let _ = conn_audio.send_audio_frame(seq, now_us(), &pkt);
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                });
        }

        let privacy_guard = policy.privacy.clone();
        let lock_on_disc = policy.lock_on_disconnect;
        let capture_ctrl_rx_sender = capture_ctrl_rx.clone();

        // Spawn the Host control loop BEFORE initializing DXGI/NVENC capture (~300–600 ms) so
        // Viewer's `DirectUpgradeOffer` is answered immediately before any media enters the link.
        let ctrl_task = spawn_host_control_loop(
            conn.clone(),
            ctrl_tx,
            ctrl_rx,
            if peer_supports_host_notice {
                Some(notice_rx)
            } else {
                None
            },
            initial_bitrate_kbps,
            initial_clipboard_enabled,
            Arc::clone(&audio_enabled),
            observed_loss_bits.clone(),
            rate_ctrl,
            Arc::clone(&sender_backpressure),
            capture_ctrl_rx,
            Some(switch_rt.clone()),
            policy,
        );

        if should_allow_desktop_media(allow_relay_media, conn.link_metrics(0.0).path_mode) {
            let (stream_task, capture_ctrl, capture_done_rx) = spawn_os_capture_and_sender(
                conn,
                &negotiated,
                &preference,
                client_max_width,
                client_max_height,
                displays,
                None,
                initial_bitrate_kbps,
                observed_loss_bits,
                audio_enabled,
                allow_relay_media,
                notice_tx.clone(),
                capture_ctrl_rx_sender,
                Arc::clone(&sender_backpressure),
                on_event,
            );
            if let Ok(mut guard) = stream_task_slot.lock() {
                *guard = stream_task;
            }
            if let Ok(mut guard) = capture_done_slot.lock() {
                *guard = capture_done_rx;
            }
            let _ = capture_ctrl_tx.send(capture_ctrl);
            // Publish the completed initial attempt only after the slot holds its result. Any
            // restart notification that raced ahead of this point observes the flag as false
            // and leaves capture ownership with this initial attempt.
            mark_initial_capture_attempted(&switch_rt);
        } else {
            info!(
            "deferring desktop screen capture until DirectP2p link is established (allow_relay_media=false)"
        );
            mark_initial_capture_attempted(&switch_rt);
            if peer_supports_host_notice {
                let _ = notice_tx.try_send(ControlMessage::HostNotice {
                    level: 1,
                    message: "正在建立 P2P 直连通道（已禁止画面走中继）…".to_string(),
                });
            }
        }

        HostStreamTasks {
            stream_task: stream_task_slot,
            ctrl_task,
            audio_stop,
            privacy: privacy_guard,
            lock_on_disconnect: lock_on_disc,
        }
    }

    /// Fit `(src_w, src_h)` within `(max_w, max_h)` while preserving exact aspect ratio and even
    /// dimensions so capture pipelines (`SCStream` / `DXGI`) never bake hidden pillarbox bars into
    /// the encoded video stream (which would otherwise cause cursor coordinate drift).
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "windows", test)),
        allow(dead_code)
    )]
    pub(super) fn aspect_preserving_capture_dims(
        src_w: u32,
        src_h: u32,
        max_w: u32,
        max_h: u32,
        min_dim: u32,
    ) -> (u32, u32) {
        let sw = src_w.max(min_dim) as f64;
        let sh = src_h.max(min_dim) as f64;
        let scale = (max_w.max(min_dim) as f64 / sw)
            .min(max_h.max(min_dim) as f64 / sh)
            .min(1.0);
        let w = (((sw * scale).round() as u32) & !1).max(min_dim);
        let h = (((sh * scale).round() as u32) & !1).max(min_dim);
        (w, h)
    }

    /// Start a replacement capture pipeline while holding the exclusive transition guard. The
    /// guard is released only after the new task, completion receiver, and capture control handle
    /// have been published (or after a failed start has explicitly cleared the ownership slots).
    // reason: replacement capture pipeline wires negotiated session channels and shared atomics directly
    #[allow(clippy::too_many_arguments)]
    fn start_capture_with_transition_guard(
        conn: &AetherConnection,
        rt: &DisplaySwitchRuntime,
        active_displays: &[DisplayDescriptor],
        selected_display_id: Option<u32>,
        initial_bitrate_kbps: u32,
        capture_ctrl_rx: tokio::sync::watch::Receiver<Option<PlatformCaptureControl>>,
        _transition_guard: CaptureTransitionGuard,
    ) -> bool {
        let pref_snapshot = rt
            .preference
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| crate::config::ViewerConfig::default().default_preference);
        let (new_task, new_ctrl, new_done) = spawn_os_capture_and_sender(
            conn,
            &rt.negotiated,
            &pref_snapshot,
            rt.client_max_width,
            rt.client_max_height,
            active_displays,
            selected_display_id,
            initial_bitrate_kbps,
            rt.observed_loss_bits.clone(),
            Arc::clone(&rt.audio_enabled),
            rt.allow_relay_media,
            rt.notice_tx.clone(),
            capture_ctrl_rx,
            rt.sender_backpressure.clone(),
            rt.on_event.clone(),
        );
        let started = new_task.is_some();
        if let Ok(mut guard) = rt.stream_task_slot.lock() {
            *guard = new_task;
        }
        if let Ok(mut guard) = rt.capture_done_slot.lock() {
            *guard = new_done;
        }
        let _ = rt.capture_ctrl_tx.send(new_ctrl);
        started
    }

    // reason: internal host capture pipeline wires all negotiated session channels and shared atomics directly
    #[allow(clippy::too_many_arguments)]
    fn spawn_os_capture_and_sender(
        conn: &AetherConnection,
        negotiated: &crate::negotiation::NegotiatedMedia,
        preference: &aether_protocol::control::SessionPreference,
        client_max_width: u32,
        client_max_height: u32,
        displays: &[DisplayDescriptor],
        selected_display_id: Option<u32>,
        initial_bitrate_kbps: u32,
        observed_loss_bits: Arc<AtomicU32>,
        #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] audio_enabled: Arc<
            AtomicBool,
        >,
        allow_relay_media: bool,
        notice_tx: mpsc::Sender<ControlMessage>,
        capture_ctrl_rx: tokio::sync::watch::Receiver<Option<PlatformCaptureControl>>,
        sender_backpressure: Arc<SenderBackpressureState>,
        on_event: Arc<dyn Fn(HostStreamEvent) + Send + Sync>,
    ) -> (
        Option<JoinHandle<()>>,
        Option<PlatformCaptureControl>,
        Option<tokio::sync::oneshot::Receiver<()>>,
    ) {
        #[cfg(target_os = "macos")]
        {
            let target_display = selected_display_id
                .and_then(|id| displays.iter().find(|d| d.display_id == id).cloned())
                .or_else(|| displays.first().cloned())
                .unwrap_or(DisplayDescriptor {
                    display_id: selected_display_id.unwrap_or(0),
                    name: "Primary".into(),
                    width: 2560,
                    height: 1440,
                    scale_factor_milli: 2000,
                    refresh_hz: 60,
                    is_virtual: false,
                    is_primary: true,
                });
            let (cap_w, cap_h) = aspect_preserving_capture_dims(
                target_display.width,
                target_display.height,
                client_max_width.clamp(640, 3840),
                client_max_height.clamp(480, 2400),
                2,
            );
            match aether_platform::macos::MacCapturePipeline::start(
                target_display.display_id,
                negotiated.codec,
                negotiated.bit_depth,
                cap_w,
                cap_h,
                preference.target_fps,
                initial_bitrate_kbps,
            ) {
                Ok(pipeline) => {
                    let ctrl = PlatformCaptureControl::Mac(pipeline.control_handle());
                    on_event(HostStreamEvent::CaptureStarted {
                        backend: "macOS ScreenCaptureKit -> VideoToolbox",
                        width: cap_w,
                        height: cap_h,
                        fps: preference.target_fps,
                    });
                    let (v_tx, v_rx) = mpsc::channel::<EncodedFrame>(4);
                    let (s_tx, s_rx) = mpsc::channel::<StillRefinementFrame>(2);
                    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
                    let conn_audio = conn.clone();
                    let _ = std::thread::Builder::new()
                        .name("aether-mac-cap-bridge".to_string())
                        .spawn(move || {
                            // Keep `pipeline` owned here for the entire streaming lifetime.
                            // Poll with a short timeout so StillRefinementFrames & ScreenCaptureKit
                            // system audio are forwarded promptly even on completely still screens.
                            let mut audio_enc = aether_media::audio::StereoImaAdpcmEncoder::new();
                            let mut audio_seq = 0u32;
                            loop {
                                match pipeline.video_rx.recv_timeout(Duration::from_millis(8)) {
                                    Ok(frame) => {
                                        if v_tx.blocking_send(frame).is_err() {
                                            break;
                                        }
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                        if v_tx.is_closed() {
                                            break;
                                        }
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                                while let Ok(still) = pipeline.still_rx.try_recv() {
                                    let _ = s_tx.try_send(still);
                                }
                                while let Ok(pcm) = pipeline.audio_rx.try_recv() {
                                    if audio_enabled.load(Ordering::Relaxed)
                                        && should_allow_desktop_media(
                                            allow_relay_media,
                                            conn_audio.link_metrics(0.0).path_mode,
                                        )
                                    {
                                        for pkt in audio_enc.push_interleaved_48k_stereo(&pcm) {
                                            audio_seq = audio_seq.wrapping_add(1);
                                            let _ = conn_audio.send_audio_frame(
                                                audio_seq,
                                                now_us(),
                                                &pkt,
                                            );
                                        }
                                    }
                                }
                            }
                            drop(pipeline);
                            let _ = done_tx.send(());
                        });
                    let task = spawn_async_frame_sender(
                        conn.clone(),
                        v_rx,
                        s_rx,
                        negotiated.still_rgb_refinement_enabled,
                        allow_relay_media,
                        observed_loss_bits,
                        notice_tx,
                        capture_ctrl_rx,
                        sender_backpressure.clone(),
                        on_event,
                    );
                    (Some(task), Some(ctrl), Some(done_rx))
                }
                Err(e) => {
                    on_event(HostStreamEvent::CaptureFailed(e.to_string()));
                    (None, None, None)
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            let target_display = selected_display_id
                .and_then(|id| displays.iter().find(|d| d.display_id == id).cloned())
                .or_else(|| displays.first().cloned())
                .unwrap_or(DisplayDescriptor {
                    display_id: selected_display_id.unwrap_or(0),
                    name: "Primary".into(),
                    width: 1920,
                    height: 1080,
                    scale_factor_milli: 1000,
                    refresh_hz: 60,
                    is_virtual: false,
                    is_primary: true,
                });
            let (cap_w, cap_h) = aspect_preserving_capture_dims(
                target_display.width,
                target_display.height,
                client_max_width.clamp(640, 3840),
                client_max_height.clamp(480, 2400),
                16,
            );
            match aether_platform::windows::WinCapturePipeline::start(
                target_display.display_id,
                negotiated.codec,
                cap_w,
                cap_h,
                preference.target_fps,
                initial_bitrate_kbps,
            ) {
                Ok(pipeline) => {
                    let ctrl = PlatformCaptureControl::Win(pipeline.control_handle());
                    on_event(HostStreamEvent::CaptureStarted {
                        backend: "Windows DXGI -> D3D11 -> NVENC/MF",
                        width: pipeline.negotiated_width,
                        height: pipeline.negotiated_height,
                        fps: preference.target_fps,
                    });
                    let (v_tx, v_rx) = mpsc::channel::<EncodedFrame>(4);
                    let (s_tx, s_rx) = mpsc::channel::<StillRefinementFrame>(2);
                    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
                    let _ = std::thread::Builder::new()
                        .name("aether-win-cap-bridge".to_string())
                        .spawn(move || {
                            // Keep `pipeline` (and its Drop guard) alive until sender stops.
                            // Poll with a short timeout so StillRefinementFrames are forwarded promptly
                            // even while the desktop is completely still (no video frames flowing).
                            loop {
                                match pipeline.video_rx.recv_timeout(Duration::from_millis(20)) {
                                    Ok(frame) => {
                                        if v_tx.blocking_send(frame).is_err() {
                                            break;
                                        }
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                        if v_tx.is_closed() {
                                            break;
                                        }
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                                while let Ok(still) = pipeline.still_rx.try_recv() {
                                    let _ = s_tx.try_send(still);
                                }
                            }
                            drop(pipeline);
                            let _ = done_tx.send(());
                        });
                    let task = spawn_async_frame_sender(
                        conn.clone(),
                        v_rx,
                        s_rx,
                        negotiated.still_rgb_refinement_enabled,
                        allow_relay_media,
                        observed_loss_bits,
                        notice_tx,
                        capture_ctrl_rx,
                        sender_backpressure.clone(),
                        on_event,
                    );
                    (Some(task), Some(ctrl), Some(done_rx))
                }
                Err(e) => {
                    on_event(HostStreamEvent::CaptureFailed(e.to_string()));
                    (None, None, None)
                }
            }
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (
                conn,
                negotiated,
                preference,
                client_max_width,
                client_max_height,
                displays,
                selected_display_id,
                initial_bitrate_kbps,
                observed_loss_bits,
                allow_relay_media,
                notice_tx,
                capture_ctrl_rx,
                sender_backpressure,
                on_event,
            );
            (None, None, None)
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    // reason: internal async frame sender receives independent video/still/control channels and telemetry state
    #[allow(clippy::too_many_arguments)]
    fn spawn_async_frame_sender(
        conn: AetherConnection,
        mut v_rx: mpsc::Receiver<EncodedFrame>,
        mut s_rx: mpsc::Receiver<StillRefinementFrame>,
        still_enabled: bool,
        allow_relay_media: bool,
        observed_loss_bits: Arc<AtomicU32>,
        notice_tx: mpsc::Sender<ControlMessage>,
        capture_ctrl_rx: tokio::sync::watch::Receiver<Option<PlatformCaptureControl>>,
        sender_backpressure: Arc<SenderBackpressureState>,
        on_event: Arc<dyn Fn(HostStreamEvent) + Send + Sync>,
    ) -> JoinHandle<()> {
        const MAX_RELAY_STILL_BYTES: usize = 384 * 1024;
        let mut sender = conn.video_sender();
        let still_in_flight = Arc::new(AtomicBool::new(false));
        let dispatch_still = move |conn: &AetherConnection,
                                   still: StillRefinementFrame,
                                   in_flight: &Arc<AtomicBool>| {
            if !still_enabled {
                return;
            }
            let total_bytes: usize = still.tiles.iter().map(|t| t.data.len()).sum();
            if total_bytes == 0 {
                return;
            }
            let path_mode = conn.link_metrics(0.0).path_mode;
            if !should_allow_desktop_media(allow_relay_media, path_mode) {
                return;
            }
            if path_mode == PathMode::RelayFallback && total_bytes > MAX_RELAY_STILL_BYTES {
                info!(
                base_frame_id = still.base_frame_id,
                tiles = still.tiles.len(),
                bytes = total_bytes,
                "skipping oversized full-screen still frame on RelayFallback to protect interactive video latency"
            );
                return;
            }
            if in_flight
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return;
            }
            let conn_s = conn.clone();
            let flag = Arc::clone(in_flight);
            tokio::spawn(async move {
                if let Err(e) = conn_s.send_still_refinement(&still).await {
                    warn!(error = %e, "failed sending still refinement frame");
                }
                flag.store(false, Ordering::Release);
            });
        };
        tokio::spawn(async move {
            let mut sent_frames = 0u64;
            let mut consecutive_errs = 0u32;
            let mut still_open = true;
            let mut blocked_on_relay = false;
            let mut awaiting_clean_idr_after_block = false;
            loop {
                tokio::select! {
                    biased;
                    maybe_frame = v_rx.recv() => {
                        let Some(frame) = maybe_frame else { break };
                        sender_backpressure.observe_queue_depth(v_rx.len());
                        if let Some(wait_us) = frame_queue_wait_us(frame.timestamp_us, now_us()) {
                            sender_backpressure.observe_queue_wait_us(wait_us);
                        }
                        let loss_pct = f32::from_bits(observed_loss_bits.load(Ordering::Relaxed));
                        let live = conn.link_metrics(loss_pct);
                        if !should_allow_desktop_media(allow_relay_media, live.path_mode) {
                            if !blocked_on_relay {
                                blocked_on_relay = true;
                                awaiting_clean_idr_after_block = true;
                                info!(
                                    "pausing desktop video transmission because path is RelayFallback and allow_relay_media=false"
                                );
                                let _ = notice_tx.try_send(ControlMessage::HostNotice {
                                    level: 1,
                                    message: "P2P 直连暂不可用，正在重连 P2P（已禁止画面走中继）…".to_string(),
                                });
                            }
                            continue;
                        }
                        if blocked_on_relay {
                            blocked_on_relay = false;
                            info!("DirectP2p link active; resuming desktop video transmission");
                            let _ = notice_tx.try_send(ControlMessage::HostNotice {
                                level: 0,
                                message: String::new(),
                            });
                            if !frame.is_keyframe {
                                if let Some(ctrl) = capture_ctrl_rx.borrow().as_ref() {
                                    ctrl.force_keyframe();
                                }
                                continue;
                            }
                        }
                        if awaiting_clean_idr_after_block {
                            if !frame.is_keyframe {
                                continue;
                            }
                            awaiting_clean_idr_after_block = false;
                        }
                        let payload_len = frame.payload.len();
                        let desc = FecFrameDescriptor {
                            frame_id: frame.frame_id,
                            display_id: frame.display_id,
                            codec: frame.codec,
                            chroma: frame.chroma,
                            bit_depth: frame.bit_depth,
                            is_keyframe: frame.is_keyframe,
                            timestamp_us: frame.timestamp_us,
                        };
                        match sender
                            .send_frame_bytes(
                                live.delivery_mode,
                                desc,
                                frame.encode_us,
                                frame.payload,
                                loss_pct,
                            )
                            .await
                        {
                            Ok(rep) => {
                                consecutive_errs = 0;
                                sender_backpressure.observe_sender_stats(sender.stats());
                                sender_backpressure.record_disposition(rep.disposition);
                                match rep.disposition {
                                    FrameDisposition::Sent => {
                                        sent_frames += 1;
                                        if sent_frames == 1 {
                                            info!(
                                                frame_id = frame.frame_id,
                                                bytes = payload_len,
                                                delivery_mode = ?rep.delivery_mode,
                                                "host sent first desktop video frame"
                                            );
                                            on_event(HostStreamEvent::FirstFrameSent {
                                                frame_id: frame.frame_id,
                                                bytes: payload_len,
                                                delivery_mode: rep.delivery_mode,
                                            });
                                        }
                                    }
                                    disposition => {
                                        debug!(
                                            frame_id = frame.frame_id,
                                            ?disposition,
                                            queue_depth = v_rx.len(),
                                            "host video frame skipped by sender backpressure policy"
                                        );
                                        sender_backpressure.request_keyframe_throttled(
                                            capture_ctrl_rx.borrow().as_ref(),
                                            now_us(),
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                consecutive_errs += 1;
                                sender_backpressure.observe_sender_stats(sender.stats());
                                warn!(error = %e, frame_id = frame.frame_id, "failed sending video frame");
                                if consecutive_errs == 1 {
                                    on_event(HostStreamEvent::SendError(e.to_string()));
                                }
                                if consecutive_errs >= 10 {
                                    break;
                                }
                            }
                        }
                        while let Ok(still) = s_rx.try_recv() {
                            dispatch_still(&conn, still, &still_in_flight);
                        }
                    }
                    maybe_still = s_rx.recv(), if still_open => {
                        let Some(still) = maybe_still else {
                            still_open = false;
                            continue;
                        };
                        dispatch_still(&conn, still, &still_in_flight);
                    }
                }
            }
        })
    }

    // reason: internal host control loop coordinates session channels, adaptive rate state, and display policy
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_host_control_loop(
        conn: AetherConnection,
        mut ctrl_tx: ControlSender,
        mut ctrl_rx: ControlReceiver,
        mut notice_rx: Option<mpsc::Receiver<ControlMessage>>,
        initial_bitrate_kbps: u32,
        initial_clipboard_enabled: bool,
        audio_enabled: Arc<AtomicBool>,
        observed_loss_bits: Arc<AtomicU32>,
        rate_ctrl: Arc<Mutex<AdaptiveRateController>>,
        sender_backpressure: Arc<SenderBackpressureState>,
        capture_ctrl_rx: tokio::sync::watch::Receiver<Option<PlatformCaptureControl>>,
        display_switch_rt: Option<DisplaySwitchRuntime>,
        policy: HostSessionPolicy,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            let peer_id_str = conn.remote_id().to_string();
            // Auto-activate Host privacy curtain on connect if configured.
            if let Some(auto_cfg) = policy.auto_privacy_config.clone() {
                if auto_cfg.enabled {
                    let status = policy.privacy.apply(auto_cfg);
                    if let Some(logger) = &policy.audit_logger {
                        record_desktop_session_audit(
                            logger,
                            &peer_id_str,
                            "privacy_auto_enable",
                            format!("active={} mode={}", status.active, status.mode_summary),
                            status.error.is_none(),
                        );
                    }
                    let _ = ctrl_tx
                        .send(&ControlMessage::PrivacyScreenState(status))
                        .await;
                }
            }
            #[cfg(target_os = "macos")]
            let mut dynamic_virtual_display: Option<
                aether_platform::macos::MacVirtualDisplay,
            > = None;

            // Keep `ctrl_tx` owned inside this task for the entire desktop session so dropping
            // the QUIC SendStream never sends an unintended FIN, and so Host can reply with
            // `DirectUpgradeOffer` for OS-kernel TUN-bypass P2P hole-punching.
            let mut last_applied_kbps = initial_bitrate_kbps;
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            // Initial capture uses the first advertised display. A returning UI may
            // reselect it while the same stream is still running.
            let mut active_display_id = display_switch_rt
                .as_ref()
                .and_then(|rt| rt.displays.first())
                .map(|d| d.display_id);
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            let mut pending_display_switch: Option<u32> = None;
            #[cfg(target_os = "macos")]
            let mut pending_virtual_display: Option<(
                u32,
                u32,
                u32,
                Vec<DisplayDescriptor>,
            )> = None;
            let mut active_punch_task: Option<JoinHandle<()>> = None;
            let direct_ready_notify = Arc::new(Notify::new());
            let (clip_out_tx, mut clip_out_rx) = mpsc::channel(8);
            let clipboard_sync = crate::clipboard::spawn_tagged_clipboard_sync(
                initial_clipboard_enabled,
                clip_out_tx,
            );
            let mut capture_retry_interval = tokio::time::interval(Duration::from_millis(250));
            capture_retry_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            capture_retry_interval.tick().await; // consume initial immediate tick
            let mut last_capture_start_attempt: Option<Instant> = None;
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let mut cursor_interval = tokio::time::interval(Duration::from_millis(60));
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                cursor_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let mut last_cursor_state: Option<(u64, bool)> = None;

            loop {
                let incoming = {
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    {
                        tokio::select! {
                            biased;
                            res = ctrl_rx.recv() => Some(res),
                            Some(notice_msg) = async {
                                match notice_rx.as_mut() {
                                    Some(rx) => rx.recv().await,
                                    None => std::future::pending().await,
                                }
                            } => {
                                if ctrl_tx.send(&notice_msg).await.is_err() {
                                    break;
                                }
                                None
                            }
                            Some((generation, clip_msg)) = clip_out_rx.recv() => {
                                if clipboard_sync.is_current(generation) && ctrl_tx.send(&clip_msg).await.is_err() {
                                    break;
                                }
                                None
                            }
                            _ = direct_ready_notify.notified() => {
                                if let Some(rt) = &display_switch_rt {
                                    let media_allowed = should_allow_desktop_media(
                                        rt.allow_relay_media,
                                        conn.link_metrics(0.0).path_mode,
                                    );
                                    #[cfg(target_os = "macos")]
                                    let has_pending = pending_virtual_display.is_some()
                                        || pending_display_switch.is_some();
                                    #[cfg(target_os = "windows")]
                                    let has_pending = pending_display_switch.is_some();
                                    if has_pending && media_allowed {
                                        if let Some(guard) = prepare_capture_restart(rt).await {
                                            last_capture_start_attempt = Some(Instant::now());
                                            #[cfg(target_os = "macos")]
                                            let started = if let Some((vd_id, _w, _h, updated)) =
                                                pending_virtual_display.as_ref()
                                            {
                                                start_capture_with_transition_guard(
                                                    &conn,
                                                    rt,
                                                    updated,
                                                    Some(*vd_id),
                                                    last_applied_kbps,
                                                    capture_ctrl_rx.clone(),
                                                    guard,
                                                )
                                            } else if let Some(display_id) =
                                                pending_display_switch
                                            {
                                                let active_displays = if rt
                                                    .displays
                                                    .iter()
                                                    .any(|d| d.display_id == display_id)
                                                {
                                                    rt.displays.clone()
                                                } else {
                                                    enumerate_host_displays()
                                                };
                                                start_capture_with_transition_guard(
                                                    &conn,
                                                    rt,
                                                    &active_displays,
                                                    Some(display_id),
                                                    last_applied_kbps,
                                                    capture_ctrl_rx.clone(),
                                                    guard,
                                                )
                                            } else {
                                                false
                                            };
                                            #[cfg(target_os = "windows")]
                                            let started = pending_display_switch.is_some_and(
                                                |display_id| {
                                                    let active_displays = if rt
                                                        .displays
                                                        .iter()
                                                        .any(|d| d.display_id == display_id)
                                                    {
                                                        rt.displays.clone()
                                                    } else {
                                                        enumerate_host_displays()
                                                    };
                                                    start_capture_with_transition_guard(
                                                        &conn,
                                                        rt,
                                                        &active_displays,
                                                        Some(display_id),
                                                        last_applied_kbps,
                                                        capture_ctrl_rx.clone(),
                                                        guard,
                                                    )
                                                },
                                            );
                                            if started {
                                                #[cfg(target_os = "macos")]
                                                if pending_virtual_display.is_some() {
                                                    pending_virtual_display = None;
                                                } else {
                                                    pending_display_switch = None;
                                                }
                                                #[cfg(target_os = "windows")]
                                                {
                                                    pending_display_switch = None;
                                                }
                                            }
                                        }
                                    } else if !has_pending && media_allowed {
                                        if let Some(guard) = acquire_capture_restart(rt).await {
                                            last_capture_start_attempt = Some(Instant::now());
                                            let active_displays = enumerate_host_displays();
                                            let _ = start_capture_with_transition_guard(
                                                &conn,
                                                rt,
                                                &active_displays,
                                                active_display_id,
                                                last_applied_kbps,
                                                capture_ctrl_rx.clone(),
                                                guard,
                                            );
                                        }
                                    } else if !has_pending {
                                        // Keep the existing wait-for-initial-attempt behavior even
                                        // when media is currently gated by relay fallback.
                                        let _ = wait_for_capture_restart_allowed(rt).await;
                                    }
                                }
                                None
                            }
                            _ = capture_retry_interval.tick() => {
                                if let Some(rt) = &display_switch_rt {
                                    let media_allowed = should_allow_desktop_media(
                                        rt.allow_relay_media,
                                        conn.link_metrics(0.0).path_mode,
                                    );
                                    let retry_ready = last_capture_start_attempt
                                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500));
                                    #[cfg(target_os = "macos")]
                                    let has_pending = pending_virtual_display.is_some()
                                        || pending_display_switch.is_some();
                                    #[cfg(target_os = "windows")]
                                    let has_pending = pending_display_switch.is_some();
                                    if has_pending {
                                        if media_allowed && retry_ready {
                                            if let Some(guard) = prepare_capture_restart(rt).await {
                                                last_capture_start_attempt = Some(Instant::now());
                                                #[cfg(target_os = "macos")]
                                                let started =
                                                    if let Some((vd_id, _w, _h, updated)) =
                                                        pending_virtual_display.as_ref()
                                                    {
                                                        start_capture_with_transition_guard(
                                                            &conn,
                                                            rt,
                                                            updated,
                                                            Some(*vd_id),
                                                            last_applied_kbps,
                                                            capture_ctrl_rx.clone(),
                                                            guard,
                                                        )
                                                    } else if let Some(display_id) =
                                                        pending_display_switch
                                                    {
                                                        let active_displays = if rt
                                                            .displays
                                                            .iter()
                                                            .any(|d| {
                                                                d.display_id == display_id
                                                            })
                                                        {
                                                            rt.displays.clone()
                                                        } else {
                                                            enumerate_host_displays()
                                                        };
                                                        start_capture_with_transition_guard(
                                                            &conn,
                                                            rt,
                                                            &active_displays,
                                                            Some(display_id),
                                                            last_applied_kbps,
                                                            capture_ctrl_rx.clone(),
                                                            guard,
                                                        )
                                                    } else {
                                                        false
                                                    };
                                                #[cfg(target_os = "windows")]
                                                let started = pending_display_switch.is_some_and(
                                                    |display_id| {
                                                        let active_displays = if rt
                                                            .displays
                                                            .iter()
                                                            .any(|d| {
                                                                d.display_id == display_id
                                                            })
                                                        {
                                                            rt.displays.clone()
                                                        } else {
                                                            enumerate_host_displays()
                                                        };
                                                        start_capture_with_transition_guard(
                                                            &conn,
                                                            rt,
                                                            &active_displays,
                                                            Some(display_id),
                                                            last_applied_kbps,
                                                            capture_ctrl_rx.clone(),
                                                            guard,
                                                        )
                                                    },
                                                );
                                                if started {
                                                    #[cfg(target_os = "macos")]
                                                    if pending_virtual_display.is_some() {
                                                        pending_virtual_display = None;
                                                    } else {
                                                        pending_display_switch = None;
                                                    }
                                                    #[cfg(target_os = "windows")]
                                                    {
                                                        pending_display_switch = None;
                                                    }
                                                }
                                            }
                                        }
                                    } else if media_allowed && retry_ready {
                                        if let Some(guard) = acquire_capture_restart(rt).await {
                                            last_capture_start_attempt = Some(Instant::now());
                                            let active_displays = enumerate_host_displays();
                                            let _ = start_capture_with_transition_guard(
                                                &conn,
                                                rt,
                                                &active_displays,
                                                active_display_id,
                                                last_applied_kbps,
                                                capture_ctrl_rx.clone(),
                                                guard,
                                            );
                                        }
                                    }
                                }
                                None
                            }
                            _ = cursor_interval.tick() => {
                                #[cfg(target_os = "macos")]
                                let captured = aether_platform::macos::capture_system_cursor();
                                #[cfg(target_os = "windows")]
                                let captured = aether_platform::windows::capture_system_cursor();
                                if let Some(cursor) = captured {
                                    let state = (cursor.cursor_hash, cursor.visible);
                                    if last_cursor_state != Some(state) {
                                        last_cursor_state = Some(state);
                                        if ctrl_tx.send(&ControlMessage::CursorUpdate(cursor)).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                None
                            }
                        }
                    }
                    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                    {
                        let _ = (&capture_retry_interval, &mut last_capture_start_attempt);
                        tokio::select! {
                            biased;
                            res = ctrl_rx.recv() => Some(res),
                            Some(notice_msg) = async {
                                match notice_rx.as_mut() {
                                    Some(rx) => rx.recv().await,
                                    None => std::future::pending().await,
                                }
                            } => {
                                if ctrl_tx.send(&notice_msg).await.is_err() {
                                    break;
                                }
                                None
                            }
                            Some((generation, clip_msg)) = clip_out_rx.recv() => {
                                if clipboard_sync.is_current(generation) && ctrl_tx.send(&clip_msg).await.is_err() {
                                    break;
                                }
                                None
                            }
                        }
                    }
                };
                let Some(res) = incoming else {
                    continue;
                };
                let Ok(Some(msg)) = res else {
                    break;
                };
                match msg {
                    ControlMessage::DirectUpgradeOffer(client_offer) => {
                        if conn.has_direct_link() {
                            debug!("ignoring redundant Viewer DirectUpgradeOffer; direct link already active");
                            continue;
                        }
                        if let Some(prev) = active_punch_task.take() {
                            prev.abort();
                        }
                        let base_rtt = Duration::from_secs_f32(
                            (conn.link_metrics(0.0).rtt_ms / 1000.0).max(0.0),
                        );
                        info!(
                            candidates = client_offer.candidates.len(),
                            nat_kind = ?client_offer.nat_kind,
                            base_rtt_ms = base_rtt.as_millis() as u64,
                            "host received Viewer DirectUpgradeOffer; preparing physical-NIC punch"
                        );
                        match DirectPunchPrepared::prepare(&[], conn.is_loopback_only()).await {
                            Ok(prep) => {
                                if let Err(e) = ctrl_tx
                                    .send(&ControlMessage::DirectUpgradeOffer(prep.offer.clone()))
                                    .await
                                {
                                    warn!(error = %e, "failed sending Host DirectUpgradeOffer reply");
                                    continue;
                                }
                                let conn_p = conn.clone();
                                let local_secret = conn.local_secret_key().clone();
                                let remote_id = conn.remote_id();
                                let ready_notify = Arc::clone(&direct_ready_notify);
                                active_punch_task = Some(tokio::spawn(async move {
                                    match prep
                                        .punch_and_establish_with_rtt(
                                            true,
                                            &local_secret,
                                            remote_id,
                                            client_offer,
                                            Some(base_rtt),
                                        )
                                        .await
                                    {
                                        Ok(link) => {
                                            conn_p.attach_direct_link(link);
                                            ready_notify.notify_one();
                                        }
                                        Err(e) => info!(
                                            error = %e,
                                            "host desktop direct P2P upgrade attempt did not converge; staying on baseline link"
                                        ),
                                    }
                                }));
                            }
                            Err(e) => {
                                warn!(error = %e, "host failed preparing physical-NIC direct P2P sockets");
                            }
                        }
                    }
                    ControlMessage::RequestKeyframe { reason, .. } => {
                        info!(?reason, "host received Viewer RequestKeyframe (PLI)");
                        if let Some(ctrl) = capture_ctrl_rx.borrow().as_ref() {
                            ctrl.force_keyframe();
                        }
                    }
                    ControlMessage::Telemetry(tel) => {
                        observed_loss_bits.store(
                            tel.packet_loss_pct.clamp(0.0, 100.0).to_bits(),
                            Ordering::Relaxed,
                        );
                        let new_kbps = if let Ok(mut rc) = rate_ctrl.lock() {
                            rc.on_network_feedback_with_queue_delay(
                                tel.rtt_ms,
                                tel.packet_loss_pct,
                                combined_queue_delay_ms(
                                    tel.queuing_delay_ms,
                                    sender_backpressure.local_queue_delay_ms(),
                                ),
                            )
                        } else {
                            last_applied_kbps
                        };
                        let snapshot = sender_backpressure.snapshot();
                        debug!(
                            queue_depth = snapshot.queue_depth,
                            peak_queue_depth = snapshot.peak_queue_depth,
                            queue_wait_max_ms = snapshot.queue_wait_max_ms,
                            stale_dropped = snapshot.stale_dropped,
                            backpressure_dropped = snapshot.backpressure_dropped,
                            awaiting_keyframe_skipped = snapshot.awaiting_keyframe_skipped,
                            inflight_moq = snapshot.inflight_moq,
                            peak_inflight_moq = snapshot.peak_inflight_moq,
                            permit_wait_total_us = snapshot.permit_wait_total_us,
                            permit_wait_max_us = snapshot.permit_wait_max_us,
                            keyframe_resets = snapshot.keyframe_resets,
                            keyframe_requests = snapshot.keyframe_requests,
                            "host video queue and sender backpressure snapshot"
                        );
                        let delta = new_kbps.abs_diff(last_applied_kbps);
                        if delta * 20 >= last_applied_kbps.max(1) {
                            last_applied_kbps = new_kbps;
                            if let Some(ctrl) = capture_ctrl_rx.borrow().as_ref() {
                                ctrl.set_bitrate_kbps(new_kbps);
                            }
                        }
                    }
                    ControlMessage::UpdatePreference(mut pref) => {
                        policy.restrict_preference(&mut pref);
                        clipboard_sync.set_enabled(pref.enable_clipboard_sync);
                        if !pref.enable_clipboard_sync {
                            while clip_out_rx.try_recv().is_ok() {}
                        }
                        audio_enabled.store(pref.enable_audio, Ordering::Relaxed);
                        if let Some(rt) = &display_switch_rt {
                            if let Ok(mut g) = rt.preference.lock() {
                                *g = pref.clone();
                            }
                        }
                        let new_kbps = if let Ok(mut rc) = rate_ctrl.lock() {
                            *rc = AdaptiveRateController::from_preset(
                                pref.quality_preset,
                                pref.target_fps,
                            );
                            rc.current_bitrate_kbps
                        } else {
                            last_applied_kbps
                        };
                        last_applied_kbps = new_kbps;
                        if let Some(ctrl) = capture_ctrl_rx.borrow().as_ref() {
                            ctrl.set_bitrate_kbps(new_kbps);
                            ctrl.force_keyframe();
                        }
                    }
                    ControlMessage::SelectDisplay { display_id } => {
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        {
                            // Restarting the same capture resets frame IDs without changing
                            // display epochs. The sequencer would discard the new frames as
                            // stale until the counter caught up. Preserve any pending retry.
                            if active_display_id == Some(display_id) {
                                if let Some(ctrl) = capture_ctrl_rx.borrow().as_ref() {
                                    ctrl.force_keyframe();
                                }
                                continue;
                            }
                            active_display_id = Some(display_id);
                            pending_display_switch = Some(display_id);
                            #[cfg(target_os = "macos")]
                            {
                                pending_virtual_display = None;
                            }
                        }
                        if let Some(rt) = &display_switch_rt {
                            info!(
                                display_id,
                                "host received runtime SelectDisplay; switching capture display"
                            );
                            if !should_allow_desktop_media(
                                rt.allow_relay_media,
                                conn.link_metrics(0.0).path_mode,
                            ) {
                                info!(
                                    display_id,
                                    "deferred SelectDisplay capture start until DirectP2p link is established"
                                );
                                continue;
                            }
                            let Some(guard) = prepare_capture_restart(rt).await else {
                                info!(
                                    display_id,
                                    "deferred SelectDisplay capture start while another capture transition owns the pipeline"
                                );
                                continue;
                            };
                            let active_displays =
                                if rt.displays.iter().any(|d| d.display_id == display_id) {
                                    rt.displays.clone()
                                } else {
                                    enumerate_host_displays()
                                };
                            if start_capture_with_transition_guard(
                                &conn,
                                rt,
                                &active_displays,
                                Some(display_id),
                                last_applied_kbps,
                                capture_ctrl_rx.clone(),
                                guard,
                            ) {
                                #[cfg(any(target_os = "windows", target_os = "macos"))]
                                {
                                    pending_display_switch = None;
                                }
                            }
                        }
                    }
                    ControlMessage::ClipboardText(_) | ControlMessage::ClipboardImage(_) => {
                        if policy.permissions().clipboard {
                            clipboard_sync.apply_remote(msg);
                        }
                    }
                    ControlMessage::Heartbeat { unix_ms } => {
                        let _ = ctrl_tx.send(&ControlMessage::Heartbeat { unix_ms }).await;
                    }
                    ControlMessage::SetPrivacyScreen(mut cfg) => {
                        let status = if !policy.permissions().privacy_screen {
                            PrivacyScreenStatus {
                                active: policy.privacy.is_active(),
                                blocking_local_input: false,
                                mode_summary: "无权控制防窥屏".into(),
                                error: Some("peer ACL forbids privacy screen control".into()),
                            }
                        } else {
                            policy.apply_privacy_defaults(&mut cfg);
                            policy.privacy.apply(cfg)
                        };
                        if let Some(logger) = &policy.audit_logger {
                            record_desktop_session_audit(
                                logger,
                                &peer_id_str,
                                "desktop_privacy_screen",
                                format!("active={} mode={}", status.active, status.mode_summary),
                                status.error.is_none(),
                            );
                        }
                        let _ = ctrl_tx
                            .send(&ControlMessage::PrivacyScreenState(status))
                            .await;
                    }
                    ControlMessage::PowerAction(action) => {
                        if policy.power_allowed() {
                            match execute_power_action(action) {
                                Ok(msg) => {
                                    info!(?action, %msg, "executed remote power action");
                                    if let Some(logger) = &policy.audit_logger {
                                        record_desktop_session_audit(
                                            logger,
                                            &peer_id_str,
                                            "desktop_power_action",
                                            format!("{action:?}: {msg}"),
                                            true,
                                        );
                                    }
                                }
                                Err(e) => {
                                    warn!(?action, error = %e, "remote power action failed");
                                    if let Some(logger) = &policy.audit_logger {
                                        record_desktop_session_audit(
                                            logger,
                                            &peer_id_str,
                                            "desktop_power_action",
                                            format!("{action:?} err: {e}"),
                                            false,
                                        );
                                    }
                                }
                            }
                        } else if let Some(logger) = &policy.audit_logger {
                            record_desktop_session_audit(
                                logger,
                                &peer_id_str,
                                "desktop_power_action",
                                format!("{action:?} denied"),
                                false,
                            );
                        }
                    }
                    ControlMessage::SendSystemShortcut(shortcut) => {
                        if policy.shortcut_allowed(shortcut) {
                            if let Some(disp) = &policy.shortcut_dispatcher {
                                disp.send(shortcut);
                            }
                        }
                    }
                    ControlMessage::SetInputMode { view_only, .. } => {
                        policy.set_view_only(view_only);
                    }
                    ControlMessage::ViewerViewportResize {
                        width,
                        height,
                        scale_factor_milli,
                    } => {
                        #[cfg(target_os = "macos")]
                        {
                            let match_res = policy.allow_virtual_display_match
                                && display_switch_rt
                                    .as_ref()
                                    .and_then(|rt| {
                                        rt.preference.lock().ok().map(|p| p.match_viewer_resolution)
                                    })
                                    .unwrap_or(false);
                            if match_res && width >= 1024 && height >= 720 {
                                let target_w = (width.clamp(1024, 3840)) & !1;
                                let target_h = (height.clamp(720, 2400)) & !1;
                                let hidpi = scale_factor_milli >= 1750;
                                match aether_platform::macos::MacVirtualDisplay::create(
                                    target_w, target_h, 60, hidpi,
                                ) {
                                    Ok(vd) => {
                                        let vd_id = vd.display_id;
                                        dynamic_virtual_display = Some(vd);
                                        tokio::time::sleep(Duration::from_millis(250)).await;
                                        let updated = enumerate_host_displays();
                                        active_display_id = Some(vd_id);
                                        pending_display_switch = None;
                                        pending_virtual_display =
                                            Some((vd_id, target_w, target_h, updated.clone()));
                                        let _ = ctrl_tx
                                            .send(&ControlMessage::DisplaysUpdated(updated.clone()))
                                            .await;
                                        if let Some(rt) = &display_switch_rt {
                                            let media_allowed = should_allow_desktop_media(
                                                rt.allow_relay_media,
                                                conn.link_metrics(0.0).path_mode,
                                            );
                                            let Some(guard) = (if media_allowed {
                                                prepare_capture_restart(rt).await
                                            } else {
                                                None
                                            }) else {
                                                debug!(
                                                    "deferred macOS virtual-display capture restart until media path is ready and capture transition is free"
                                                );
                                                continue;
                                            };
                                            if start_capture_with_transition_guard(
                                                &conn,
                                                rt,
                                                &updated,
                                                Some(vd_id),
                                                last_applied_kbps,
                                                capture_ctrl_rx.clone(),
                                                guard,
                                            ) {
                                                pending_virtual_display = None;
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        debug!(error = %e, "dynamic macOS virtual display match unavailable");
                                    }
                                }
                            }
                        }
                        #[cfg(not(target_os = "macos"))]
                        let _ = (width, height, scale_factor_milli);
                    }
                    _ => {}
                }
            }
            #[cfg(target_os = "macos")]
            drop(dynamic_virtual_display);
            policy.privacy.disable();
            if let Some(prev) = active_punch_task.take() {
                prev.abort();
            }
        })
    }
}

#[cfg(feature = "host-platform")]
pub use host_runtime::*;

/// Spawn Viewer-side non-blocking background physical-NIC TUN-bypass P2P upgrade for a desktop
/// session (`ALPN_AETHER_V1`).
///
/// Immediately prepares physical-NIC-pinned UDP sockets + multi-ISP STUN/UPnP candidates and
/// sends `ControlMessage::DirectUpgradeOffer` via `ctrl_out_tx`, with bounded retries if an
/// initial high-RTT Relay IDR burst delays the first exchange. Feed any incoming Host
/// `ControlMessage::DirectUpgradeOffer` into the returned channel to complete the direct QUIC
/// upgrade seamlessly with zero video interruption.
pub fn spawn_viewer_direct_upgrade(
    conn: AetherConnection,
    ctrl_out_tx: mpsc::Sender<ControlMessage>,
) -> mpsc::Sender<DirectPunchOffer> {
    let (host_offer_tx, mut host_offer_rx) = mpsc::channel::<DirectPunchOffer>(4);
    if conn.has_direct_link() {
        return host_offer_tx;
    }
    tokio::spawn(async move {
        const INITIAL_RETRY_DELAYS_SECS: [u64; 4] = [0, 2, 6, 15];
        let mut attempt_idx = 0usize;
        loop {
            if ctrl_out_tx.is_closed() {
                return;
            }
            if conn.has_direct_link() {
                attempt_idx = 0;
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            let delay_secs = INITIAL_RETRY_DELAYS_SECS
                .get(attempt_idx)
                .copied()
                .unwrap_or(20);
            if delay_secs > 0 {
                tokio::time::sleep(Duration::from_secs(delay_secs)).await;
            }
            if ctrl_out_tx.is_closed() {
                return;
            }
            if conn.has_direct_link() {
                attempt_idx = 0;
                continue;
            }
            attempt_idx = attempt_idx.saturating_add(1);
            // Drain any late Host offer left over from a timed-out earlier attempt.
            while host_offer_rx.try_recv().is_ok() {}

            let prep = match DirectPunchPrepared::prepare(&[], conn.is_loopback_only()).await {
                Ok(p) => p,
                Err(e) => {
                    info!(
                        attempt = attempt_idx,
                        error = %e,
                        "viewer failed preparing physical-NIC direct P2P sockets"
                    );
                    continue;
                }
            };
            if ctrl_out_tx
                .send(ControlMessage::DirectUpgradeOffer(prep.offer.clone()))
                .await
                .is_err()
            {
                return;
            }
            let Ok(Some(host_offer)) =
                tokio::time::timeout(Duration::from_secs(15), host_offer_rx.recv()).await
            else {
                info!(
                    attempt = attempt_idx,
                    "viewer timed out waiting for Host DirectUpgradeOffer reply"
                );
                continue;
            };
            if conn.has_direct_link() {
                attempt_idx = 0;
                continue;
            }
            let base_rtt =
                Duration::from_secs_f32((conn.link_metrics(0.0).rtt_ms / 1000.0).max(0.0));
            let local_secret = conn.local_secret_key().clone();
            let remote_id = conn.remote_id();
            match prep
                .punch_and_establish_with_rtt(
                    false,
                    &local_secret,
                    remote_id,
                    host_offer,
                    Some(base_rtt),
                )
                .await
            {
                Ok(link) => {
                    conn.attach_direct_link(link);
                    attempt_idx = 0;
                    // Trigger an immediate fresh keyframe on the newly promoted P2pDatagramFec path.
                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                        display_id: 0,
                        reason: KeyframeReason::Initial,
                    });
                }
                Err(e) => {
                    info!(
                        attempt = attempt_idx,
                        error = %e,
                        "viewer desktop direct P2P upgrade attempt did not converge; retrying later"
                    );
                }
            }
        }
    });
    host_offer_tx
}

#[cfg(all(test, feature = "host-platform"))]
mod tests {
    use super::host_runtime::record_desktop_session_audit;
    use super::*;
    use aether_protocol::control::ClientCapabilities;
    use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
    use aether_protocol::PROTOCOL_VERSION;
    use aether_transport::iroh_backend::AetherEndpoint;
    use aether_transport::session::TransportConfig;
    use aether_transport::SecretKey;

    use crate::config::{HostConfig, ViewerConfig};
    use crate::negotiation::HostMediaCapabilities;
    use crate::session::{host_perform_handshake, viewer_perform_handshake};

    #[test]
    fn combined_queue_delay_uses_the_larger_finite_positive_observation() {
        assert_eq!(combined_queue_delay_ms(12.0, 4.0), Some(12.0));
        assert_eq!(combined_queue_delay_ms(3.0, 18.0), Some(18.0));
        assert_eq!(combined_queue_delay_ms(0.0, 0.0), Some(0.0));
        assert_eq!(combined_queue_delay_ms(-5.0, -1.0), Some(0.0));
        assert_eq!(combined_queue_delay_ms(f32::NAN, 7.0), Some(7.0));
        assert_eq!(combined_queue_delay_ms(f32::INFINITY, f32::NAN), Some(0.0));
    }

    #[test]
    fn frame_queue_wait_accepts_only_sane_epoch_timestamps() {
        let now = 1_700_000_000_000_000u64;
        assert_eq!(frame_queue_wait_us(now - 30_000, now), Some(30_000));
        assert_eq!(frame_queue_wait_us(now, now), Some(0));
        assert_eq!(frame_queue_wait_us(now + 1, now), None);
        assert_eq!(frame_queue_wait_us(2_000_000, now), None);
    }

    #[test]
    fn sender_backpressure_tracks_queue_watermarks_and_does_not_double_count_dispositions() {
        let state = SenderBackpressureState::default();
        state.observe_queue_depth(3);
        state.observe_queue_depth(1);
        state.observe_queue_wait_us(10_000);
        state.observe_queue_wait_us(70_000);

        let stats = VideoSenderStats {
            inflight_moq: 2,
            peak_inflight_moq: 4,
            stale_dropped: 99,
            backpressure_dropped: 99,
            awaiting_keyframe_skipped: 99,
            permit_wait_total_us: 125_000,
            permit_wait_max_us: 80_000,
            keyframe_resets: 3,
        };
        state.observe_sender_stats(stats);
        state.observe_sender_stats(stats);
        state.record_disposition(FrameDisposition::DroppedStale);
        state.record_disposition(FrameDisposition::DroppedBackpressure);
        state.record_disposition(FrameDisposition::SkippedAwaitingKeyframe);
        state.record_disposition(FrameDisposition::Sent);

        let snapshot = state.snapshot();
        assert_eq!(snapshot.queue_depth, 1);
        assert_eq!(snapshot.peak_queue_depth, 3);
        assert_eq!(snapshot.queue_wait_max_ms, 70.0);
        assert_eq!(snapshot.inflight_moq, 2);
        assert_eq!(snapshot.peak_inflight_moq, 4);
        assert_eq!(snapshot.permit_wait_total_us, 125_000);
        assert_eq!(snapshot.permit_wait_max_us, 80_000);
        assert_eq!(snapshot.keyframe_resets, 3);
        assert_eq!(snapshot.stale_dropped, 1);
        assert_eq!(snapshot.backpressure_dropped, 1);
        assert_eq!(snapshot.awaiting_keyframe_skipped, 1);
        assert!(state.local_queue_delay_ms() > 20.0);
    }

    #[test]
    fn keyframe_request_slot_is_throttled_for_150ms() {
        let state = SenderBackpressureState::default();
        let now = 1_000_000;
        assert!(state.claim_keyframe_request_slot(now));
        assert!(!state.claim_keyframe_request_slot(now + 149_999));
        assert!(!state.claim_keyframe_request_slot(now + 149_999));
        assert!(state.claim_keyframe_request_slot(now + 150_000));
        assert!(!state.claim_keyframe_request_slot(now + 299_999));
    }

    #[test]
    fn missing_capture_control_does_not_consume_keyframe_request_cooldown() {
        let state = SenderBackpressureState::default();
        state.request_keyframe_throttled(None, 1_000_000);
        assert_eq!(state.last_keyframe_request_us.load(Ordering::Relaxed), 0);
        assert!(state.claim_keyframe_request_slot(1_000_000));
    }

    #[test]
    fn desktop_session_audit_uses_peer_tag_and_sanitizes_details() {
        let dir = std::env::temp_dir().join(format!(
            "aether-desktop-audit-test-{}-{}",
            std::process::id(),
            now_us()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let logger = AuditLogger::new(dir.join("audit.jsonl"));
        let peer_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let peer_short = crate::app_config::short_id(peer_id);
        let long_secret = format!(
            "mode=CustomColor bearer sk-secret-token-value\n{}\n{}",
            "line-two",
            "x".repeat(300)
        );
        record_desktop_session_audit(
            &logger,
            peer_id,
            "desktop_privacy_screen",
            long_secret,
            true,
        );
        record_desktop_session_audit(
            &logger,
            peer_id,
            "desktop_power_action",
            "LockScreen: denied",
            false,
        );

        let entries = logger.read_recent(10);
        assert_eq!(entries.len(), 2);
        let expected_tag = crate::tunnel::audit_peer_tag(peer_id);
        assert!(expected_tag.starts_with("peer#"));
        for entry in &entries {
            assert_eq!(entry.peer_id, expected_tag);
            assert!(!entry.peer_id.contains(&peer_id[..8]));
            assert!(!entry.peer_id.contains(&peer_short));
            assert!(!entry.detail.contains(&peer_short));
            assert!(!entry.detail.contains(peer_id));
            assert!(!entry.detail.contains('\n'));
            assert!(entry.detail.chars().count() <= 160);
        }
        let privacy = entries
            .iter()
            .find(|e| e.action == "desktop_privacy_screen")
            .unwrap();
        assert!(privacy.allowed);
        assert!(!privacy.detail.contains("sk-secret-token-value"));
        assert!(privacy.detail.ends_with('…'));
        let power = entries
            .iter()
            .find(|e| e.action == "desktop_power_action")
            .unwrap();
        assert!(!power.allowed);
        assert_eq!(power.detail, "LockScreen: denied");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_permission_updates_apply_to_existing_session_policy() {
        let live = Arc::new(std::sync::RwLock::new(PeerPermissions::default()));
        let policy = HostSessionPolicy {
            live_permissions: Some(Arc::clone(&live)),
            ..Default::default()
        };
        let mut pref = ViewerConfig::default().default_preference;
        pref.enable_clipboard_sync = true;
        pref.enable_audio = true;
        policy.restrict_preference(&mut pref);
        assert!(pref.enable_clipboard_sync);
        assert!(pref.enable_audio);

        // Narrow clipboard/audio/input/power in the shared live snapshot; the same policy
        // instance must observe the new values without rebuilding the session.
        {
            let mut guard = live.write().unwrap();
            guard.clipboard = false;
            guard.audio = false;
            guard.input_control = false;
            guard.power_control = false;
        }
        let mut pref = ViewerConfig::default().default_preference;
        pref.enable_clipboard_sync = true;
        pref.enable_audio = true;
        policy.restrict_preference(&mut pref);
        assert!(!pref.enable_clipboard_sync);
        assert!(!pref.enable_audio);
        assert!(!policy.permissions().input_control);
        assert!(!policy.desktop_access().input_control);
        assert!(!policy.desktop_access().audio);
        assert!(!policy.desktop_access().clipboard);
        assert!(!policy.power_allowed());
        assert!(!policy.shortcut_allowed(SystemShortcut::ShowDesktop));
        policy.set_view_only(false);
        assert!(!policy.shortcut_allowed(SystemShortcut::ShowDesktop));

        // Widening back is observed by the same policy instance; an explicit view-only toggle
        // can then re-enable input shortcuts.
        *live.write().unwrap() = PeerPermissions::default();
        assert!(policy.permissions().input_control);
        assert!(policy.permissions().clipboard);
        assert!(policy.permissions().audio);
        policy.set_view_only(false);
        assert!(policy.shortcut_allowed(SystemShortcut::ShowDesktop));
    }

    #[test]
    fn preference_updates_respect_independent_audio_and_clipboard_permissions() {
        let mut policy = HostSessionPolicy::default();
        for mask in 0u8..16 {
            policy.peer_permissions.clipboard = mask & 1 != 0;
            policy.peer_permissions.audio = mask & 2 != 0;
            let mut pref = ViewerConfig::default().default_preference;
            pref.enable_clipboard_sync = mask & 4 != 0;
            pref.enable_audio = mask & 8 != 0;
            policy.restrict_preference(&mut pref);
            assert_eq!(pref.enable_clipboard_sync, mask & 5 == 5);
            assert_eq!(pref.enable_audio, mask & 10 == 10);
        }
    }

    #[test]
    fn lock_shortcut_requires_both_power_and_input_permissions() {
        let mut policy = HostSessionPolicy::default();
        policy.peer_permissions.input_control = true;
        for global in [false, true] {
            policy.allow_power_control.store(global, Ordering::Relaxed);
            for peer in [false, true] {
                policy.peer_permissions.power_control = peer;
                assert_eq!(
                    policy.shortcut_allowed(SystemShortcut::LockScreen),
                    global && peer
                );
                assert!(policy.shortcut_allowed(SystemShortcut::ShowDesktop));
            }
        }
        policy.set_view_only(true);
        assert!(!policy.shortcut_allowed(SystemShortcut::LockScreen));
        policy.set_view_only(false);
        policy.peer_permissions.input_control = false;
        assert!(!policy.shortcut_allowed(SystemShortcut::LockScreen));
    }

    #[test]
    fn privacy_input_lock_is_independent_of_curtain_style() {
        use aether_protocol::control::PrivacyScreenMode;
        let policy = HostSessionPolicy {
            host_default_privacy: Some(Arc::new(std::sync::RwLock::new(PrivacyScreenConfig {
                enabled: true,
                block_local_input: true,
                ..Default::default()
            }))),
            ..Default::default()
        };
        let mut cfg = PrivacyScreenConfig::default();
        policy.apply_privacy_defaults(&mut cfg);
        assert!(!cfg.block_local_input);
        for mode in [
            PrivacyScreenMode::SolidBlack,
            PrivacyScreenMode::CustomColor { r: 1, g: 2, b: 3 },
        ] {
            let mut request = PrivacyScreenConfig {
                enabled: true,
                mode: mode.clone(),
                block_local_input: false,
            };
            policy.apply_privacy_defaults(&mut request);
            assert!(request.block_local_input);
            assert_eq!(request.mode, mode);
        }
    }

    #[test]
    fn control_first_releases_held_inputs_and_preserves_host_permissions() {
        let (input_tx, input_rx) = std::sync::mpsc::channel();
        let (shortcut_tx, _) = std::sync::mpsc::channel();
        let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
        let mut policy = HostSessionPolicy {
            shortcut_dispatcher: Some(HostShortcutDispatcher {
                input_tx,
                shortcut_tx,
                wake_tx,
            }),
            ..HostSessionPolicy::default()
        };
        let gate = policy.input_gate.clone();
        policy.peer_permissions.input_control = true;
        policy.set_view_only(true);
        wake_rx.try_recv().unwrap();
        assert!(gate.blocked(&policy.view_only_flag));
        assert_eq!(
            input_rx.try_recv().unwrap(),
            ReliableInputEvent::ReleaseAllKeys
        );
        policy.set_view_only(true);
        assert!(input_rx.try_recv().is_err());
        policy.set_view_only(false);
        assert!(!gate.blocked(&policy.view_only_flag));
        policy.view_only_flag.store(true, Ordering::Release);
        policy.set_view_only(false);
        assert!(
            gate.blocked(&policy.view_only_flag),
            "viewer cannot clear host pause"
        );
        policy.view_only_flag.store(false, Ordering::Release);
        policy.peer_permissions.input_control = false;
        policy.set_view_only(false);
        assert!(gate.blocked(&policy.view_only_flag));
        assert_eq!(
            input_rx.try_recv().unwrap(),
            ReliableInputEvent::ReleaseAllKeys
        );
        policy.peer_permissions.input_control = true;
        gate.stopped.store(true, Ordering::Release);
        policy.set_view_only(false);
        assert!(
            gate.blocked(&policy.view_only_flag),
            "queued input stays blocked after shutdown"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_direct_upgrade_offer_promotes_both_ends_and_requests_keyframe() {
        let host_key = SecretKey::generate();
        let viewer_key = SecretKey::generate();

        let mut host_transport = TransportConfig::loopback();
        host_transport.allowed_peer_ids = vec![viewer_key.public().to_string()];
        let host_ep = AetherEndpoint::bind(host_transport.clone(), Some(host_key))
            .await
            .expect("bind host");
        let host_addr = host_ep.endpoint_addr();

        let viewer_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .expect("bind viewer");

        let host_task = tokio::spawn(async move {
            let conn = host_ep.accept_once().await.expect("accept viewer");
            let host_cfg = HostConfig {
                transport: host_transport,
                ..Default::default()
            };
            let displays = vec![DisplayDescriptor {
                display_id: 0,
                name: "Test".into(),
                width: 1920,
                height: 1080,
                scale_factor_milli: 1000,
                refresh_hz: 60,
                is_virtual: false,
                is_primary: true,
            }];
            let session = host_perform_handshake(
                &conn,
                &host_cfg,
                &HostMediaCapabilities::for_current_os(),
                displays,
                None,
            )
            .await
            .expect("host handshake");
            let (ctrl_tx, ctrl_rx) = session.control.split();
            let (_cap_tx, cap_rx) = tokio::sync::watch::channel(None);
            let ctrl_loop = spawn_host_control_loop(
                conn.clone(),
                ctrl_tx,
                ctrl_rx,
                None,
                14_000,
                false,
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicU32::new(0)),
                Arc::new(Mutex::new(AdaptiveRateController::from_preset(
                    session.preference.quality_preset,
                    session.preference.target_fps,
                ))),
                Arc::new(SenderBackpressureState::default()),
                cap_rx,
                None,
                HostSessionPolicy::default(),
            );

            let deadline = Instant::now() + Duration::from_secs(10);
            while !conn.has_direct_link() && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let promoted = conn.has_direct_link();
            let metrics = conn.link_metrics(0.0);
            tokio::time::sleep(Duration::from_millis(120)).await;
            ctrl_loop.abort();
            conn.close(0, b"done");
            host_ep.close().await;
            (promoted, metrics)
        });

        let vconn = viewer_ep.connect(host_addr).await.expect("viewer connect");
        let vcfg = ViewerConfig {
            transport: TransportConfig::loopback(),
            ..Default::default()
        };
        let caps = ClientCapabilities {
            protocol_version: PROTOCOL_VERSION,
            os: aether_protocol::control::OsKind::MacOs,
            app_version: "test".into(),
            supported_codecs: vec![VideoCodec::Hevc, VideoCodec::H264],
            supported_chroma: vec![ChromaSubsampling::Yuv420],
            supported_bit_depths: vec![BitDepth::Bit8],
            supports_still_rgb_refinement: true,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
        };
        let vsess = viewer_perform_handshake(&vconn, &vcfg, caps, None)
            .await
            .expect("viewer handshake");
        let (mut ctrl_tx_s, mut ctrl_rx_s) = vsess.control.split();
        let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::channel::<ControlMessage>(16);
        let tx_task = tokio::spawn(async move {
            while let Some(msg) = ctrl_out_rx.recv().await {
                if ctrl_tx_s.send(&msg).await.is_err() {
                    break;
                }
            }
        });
        let offer_tx = spawn_viewer_direct_upgrade(vconn.clone(), ctrl_out_tx.clone());
        let rx_task = tokio::spawn(async move {
            while let Ok(Some(msg)) = ctrl_rx_s.recv().await {
                if let ControlMessage::DirectUpgradeOffer(host_offer) = msg {
                    let _ = offer_tx.try_send(host_offer);
                }
            }
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        while !vconn.has_direct_link() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(vconn.has_direct_link(), "viewer must promote to DirectP2p");
        let vm = vconn.link_metrics(0.0);
        assert_eq!(vm.path_mode, PathMode::DirectP2p);
        assert_eq!(vm.delivery_mode, VideoDeliveryMode::P2pDatagramFec);

        let (host_promoted, hm) = host_task.await.expect("host task");
        assert!(host_promoted, "host must promote to DirectP2p");
        assert_eq!(hm.path_mode, PathMode::DirectP2p);
        assert_eq!(hm.delivery_mode, VideoDeliveryMode::P2pDatagramFec);

        drop(ctrl_out_tx);
        tx_task.abort();
        rx_task.abort();
        vconn.close(0, b"done");
        viewer_ep.close().await;
    }

    #[test]
    fn aspect_preserving_capture_dims_never_distorts_macbook_retina() {
        // 16" MacBook Pro (3456x2234) within 3840x2400 stays native 1:1.
        assert_eq!(
            aspect_preserving_capture_dims(3456, 2234, 3840, 2400, 2),
            (3456, 2234)
        );
        // When clamped by a 3840x2160 client ceiling, BOTH width and height scale proportionally
        // (3340x2160 or 3342x2160), NEVER squashing into 3456x2160!
        let (w, h) = aspect_preserving_capture_dims(3456, 2234, 3840, 2160, 2);
        assert_eq!(h, 2160);
        assert!(
            (3340..=3342).contains(&w) && w % 2 == 0,
            "expected aspect-fit width ~3342, got {w}"
        );
        let orig_ar = 3456.0f64 / 2234.0;
        let cap_ar = (w as f64) / (h as f64);
        assert!(
            (orig_ar - cap_ar).abs() < 0.002,
            "aspect ratio drifted: {orig_ar} vs {cap_ar}"
        );
    }

    fn dummy_frame(display_id: u32, frame_id: u32, is_keyframe: bool) -> EncodedFrame {
        EncodedFrame {
            frame_id,
            display_id,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe,
            timestamp_us: frame_id as u64 * 16_666,
            encode_us: 1000,
            payload: bytes::Bytes::from_static(b"nal"),
        }
    }

    #[test]
    fn video_sequencer_reorders_datagram_overtaking_unistream_keyframe_and_pframe() {
        let mut seq = VideoFrameSequencer::new(Duration::from_millis(65), 6);
        let t0 = Instant::now();

        // P-frame #2 arrives over fast datagram BEFORE IDR #1 finishes on uni-stream.
        let r0 = seq.push(dummy_frame(1, 2, false), t0);
        assert!(r0.display_changed);
        assert!(
            r0.ready.is_empty(),
            "must hold P-frame #2 until IDR #1 arrives"
        );
        assert!(r0.request_pli_display.is_none());

        // IDR #1 arrives 10ms later -> BOTH #1 and #2 emit in strict order!
        let r1 = seq.push(dummy_frame(1, 1, true), t0 + Duration::from_millis(10));
        assert!(!r1.display_changed);
        let ids: Vec<u32> = r1.ready.iter().map(|f| f.frame_id).collect();
        assert_eq!(ids, vec![1, 2]);

        // Small datagram P-frame #4 overtakes large uni-stream P-frame #3.
        let r2 = seq.push(dummy_frame(1, 4, false), t0 + Duration::from_millis(20));
        assert!(r2.ready.is_empty());
        let r3 = seq.push(dummy_frame(1, 3, false), t0 + Duration::from_millis(28));
        let ids2: Vec<u32> = r3.ready.iter().map(|f| f.frame_id).collect();
        assert_eq!(ids2, vec![3, 4]);

        // Switch to display 2: early P-frame #2 held until IDR #1 arrives, signaling display_changed.
        let r4 = seq.push(dummy_frame(2, 2, false), t0 + Duration::from_millis(40));
        assert!(r4.display_changed);
        assert!(r4.ready.is_empty());
        let r5 = seq.push(dummy_frame(2, 1, true), t0 + Duration::from_millis(50));
        let ids3: Vec<u32> = r5.ready.iter().map(|f| f.frame_id).collect();
        assert_eq!(ids3, vec![1, 2]);
    }

    #[test]
    fn video_sequencer_triggers_pli_on_genuine_gap_timeout() {
        let mut seq = VideoFrameSequencer::new(Duration::from_millis(50), 6);
        let t0 = Instant::now();
        assert_eq!(seq.push(dummy_frame(1, 1, true), t0).ready.len(), 1);
        // Frame #2 lost; #3 arrives.
        let r1 = seq.push(dummy_frame(1, 3, false), t0 + Duration::from_millis(10));
        assert!(r1.ready.is_empty());
        assert!(r1.request_pli_display.is_none());
        // After 60ms timeout -> requests PLI cleanly.
        assert_eq!(
            seq.poll_gap_timeout(t0 + Duration::from_millis(70)),
            Some(1)
        );
        // Fresh IDR #5 immediately resumes clean output!
        let r2 = seq.push(dummy_frame(1, 5, true), t0 + Duration::from_millis(80));
        assert_eq!(r2.ready.len(), 1);
        assert_eq!(r2.ready[0].frame_id, 5);
    }

    #[test]
    fn relay_media_gate_blocks_relay_video_by_default_and_allows_direct_p2p() {
        assert!(!HostSessionPolicy::default().allow_relay_media);
        assert!(!crate::app_config::DeskAppConfig::default().allow_relay_media);

        // Legacy app-config.json without `allow_relay_media` must default to false (P2P-only media).
        let legacy: crate::app_config::DeskAppConfig =
            serde_json::from_str(r#"{"allow_relay_fallback":true}"#).unwrap();
        assert!(legacy.allow_relay_fallback);
        assert!(!legacy.allow_relay_media);

        assert!(!should_allow_desktop_media(false, PathMode::RelayFallback));
        assert!(should_allow_desktop_media(false, PathMode::DirectP2p));
        assert!(should_allow_desktop_media(true, PathMode::RelayFallback));
        assert!(should_allow_desktop_media(true, PathMode::DirectP2p));
    }

    #[test]
    fn capture_restart_waits_for_initial_capture_attempt_to_finish() {
        let runtime = DisplaySwitchRuntime::test_capture_ownership_runtime(
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
        );

        // DirectUpgrade can complete before the synchronous DXGI/NVENC initialization returns.
        // Even though `stream_task_slot` is still None, no second pipeline may be launched.
        assert!(!capture_restart_allowed(&runtime));

        // Once the initial attempt publishes its result, a failed capture (slot remains None)
        // becomes eligible for the bounded retry path.
        runtime
            .initial_capture_attempted
            .store(true, Ordering::Release);
        assert!(capture_restart_allowed(&runtime));

        // A live stream task always owns capture; restart is suppressed until it is cleared.
        let handle = tokio::runtime::Runtime::new()
            .expect("test runtime")
            .spawn(async {});
        *runtime.stream_task_slot.lock().expect("slot") = Some(handle);
        assert!(!capture_restart_allowed(&runtime));
    }

    #[tokio::test]
    async fn capture_restart_waiter_unblocks_only_after_initial_attempt_publishes() {
        let runtime = DisplaySwitchRuntime::test_capture_ownership_runtime(
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        let waiter_rt = runtime.clone();
        let waiter =
            tokio::spawn(async move { wait_for_capture_restart_allowed(&waiter_rt).await });

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !waiter.is_finished(),
            "restart must wait for initial capture"
        );

        mark_initial_capture_attempted(&runtime);
        let allowed = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("initial capture notification should wake waiter")
            .expect("waiter task should complete");
        assert!(allowed);
    }

    #[tokio::test]
    async fn select_display_style_restart_serializes_live_capture_ownership() {
        let runtime = DisplaySwitchRuntime::test_capture_ownership_runtime(
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
        );

        // Initial synchronous capture is still in flight and then succeeds, leaving a live
        // pipeline in the slot. SelectDisplay must wait for that attempt, stop/drain the live
        // pipeline, and only then report that a replacement may take ownership.
        let restart_rt = runtime.clone();
        let restarting = tokio::spawn(async move { prepare_capture_restart(&restart_rt).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !restarting.is_finished(),
            "SelectDisplay restart must wait for the initial capture attempt"
        );

        let handle = tokio::spawn(async {
            std::future::pending::<()>().await;
        });
        *runtime.stream_task_slot.lock().expect("slot") = Some(handle);
        mark_initial_capture_attempted(&runtime);

        let guard = tokio::time::timeout(Duration::from_secs(2), restarting)
            .await
            .expect("SelectDisplay restart should stop and drain the live pipeline")
            .expect("restart task should complete")
            .expect("restart transition should acquire its exclusive guard");
        assert!(!capture_restart_allowed(&runtime));
        assert!(runtime.stream_task_slot.lock().expect("slot").is_none());
        drop(guard);
        assert!(capture_restart_allowed(&runtime));

        // Once the initial attempt has completed, the same gate also drains a live pipeline that
        // was installed later by a prior SelectDisplay/macOS virtual-display switch.
        let handle = tokio::spawn(async {
            std::future::pending::<()>().await;
        });
        *runtime.stream_task_slot.lock().expect("slot") = Some(handle);
        assert!(!capture_restart_allowed(&runtime));
        let prepared =
            tokio::time::timeout(Duration::from_secs(2), prepare_capture_restart(&runtime))
                .await
                .expect("restart preparation should finish");
        let prepared_guard = prepared.expect("restart transition should acquire its guard");
        assert!(!capture_restart_allowed(&runtime));
        assert!(runtime.stream_task_slot.lock().expect("slot").is_none());
        drop(prepared_guard);
        assert!(capture_restart_allowed(&runtime));
    }

    #[test]
    fn capture_transition_guard_blocks_concurrent_restart_paths_until_dropped() {
        let initializing = DisplaySwitchRuntime::test_capture_ownership_runtime(
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(
            try_begin_capture_transition(&initializing).is_none(),
            "initial capture must publish before any transition can start"
        );
        assert!(try_begin_capture_restart(&initializing).is_none());

        let runtime = DisplaySwitchRuntime::test_capture_ownership_runtime(
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(true)),
        );

        let barrier = Arc::new(std::sync::Barrier::new(3));
        let mut handles = Vec::new();
        for use_restart in [false, true] {
            let rt = runtime.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                if use_restart {
                    try_begin_capture_restart(&rt)
                } else {
                    try_begin_capture_transition(&rt)
                }
            }));
        }
        barrier.wait();
        let mut guards: Vec<CaptureTransitionGuard> = handles
            .into_iter()
            .filter_map(|h| h.join().expect("transition thread"))
            .collect();
        assert_eq!(
            guards.len(),
            1,
            "exactly one concurrent capture transition may acquire the slot"
        );
        let winner = guards.pop().expect("winning transition guard");
        assert!(
            !capture_restart_allowed(&runtime),
            "the losing caller must not observe capture ownership as free while a transition is active"
        );
        assert!(try_begin_capture_restart(&runtime).is_none());
        drop(winner);
        assert!(capture_restart_allowed(&runtime));
        assert!(try_begin_capture_restart(&runtime).is_some());
    }
}
