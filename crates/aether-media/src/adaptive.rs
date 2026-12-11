use aether_protocol::control::PathMode;
use aether_protocol::media::{QualityPreset, VideoDeliveryMode};

/// Bandwidth congestion state driven by One-Way Delay (OWD) gradient and packet loss
/// (GCC / SCReAM-inspired pre-loss pacing to stay below QUIC Cubic cwnd).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CongestionState {
    Underuse,
    Normal,
    Overuse,
}

/// Network feedback sample consumed by [`AdaptiveRateController`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetworkFeedback {
    /// Smoothed round-trip time in milliseconds.
    pub rtt_ms: f32,
    /// Observed packet loss percentage in `[0.0, 100.0]`.
    pub loss_pct: f32,
    /// Optional raw one-way delay sample `recv_ts_us - send_ts_us` in microseconds.
    /// Arbitrary constant clock offset between host and viewer cancels out automatically.
    pub raw_owd_us: Option<i64>,
}

/// Dynamic bitrate + OWD delay-gradient + damage-driven variable framerate controller.
#[derive(Debug, Clone)]
pub struct AdaptiveRateController {
    pub preset: QualityPreset,
    pub min_bitrate_kbps: u32,
    pub max_bitrate_kbps: u32,
    pub current_bitrate_kbps: u32,
    pub max_fps: u16,
    /// Number of consecutive unchanged frames before triggering lossless RGB still refinement.
    pub idle_threshold_frames: u32,
    still_frames: u32,
    baseline_owd_us: Option<i64>,
    smoothed_queuing_delay_ms: f32,
    prev_queuing_delay_ms: f32,
    last_state: CongestionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureCadence {
    Active {
        target_fps: u16,
    },
    /// Trigger one pixel-accurate lossless RGB dirty-rect refinement overlay after motion stops.
    StillRefinement,
    /// Screen unchanged: idle at 1fps keepalive to save power and bandwidth.
    Idle,
}

impl AdaptiveRateController {
    pub fn from_preset(preset: QualityPreset, max_fps: u16) -> Self {
        let (min_kbps, start_kbps, max_kbps) = match preset {
            QualityPreset::CodingSharp => (4_000, 14_000, 25_000),
            QualityPreset::Smooth => (2_500, 7_000, 15_000),
            QualityPreset::BandwidthSaver => (800, 2_500, 5_000),
        };
        Self {
            preset,
            min_bitrate_kbps: min_kbps,
            max_bitrate_kbps: max_kbps,
            current_bitrate_kbps: start_kbps,
            max_fps,
            idle_threshold_frames: 12,
            still_frames: 0,
            baseline_owd_us: None,
            smoothed_queuing_delay_ms: 0.0,
            prev_queuing_delay_ms: 0.0,
            last_state: CongestionState::Normal,
        }
    }

    /// Recommend the Route A2 video transport track for the currently active network path.
    pub const fn recommended_delivery_mode(path_mode: PathMode) -> VideoDeliveryMode {
        match path_mode {
            PathMode::DirectP2p => VideoDeliveryMode::P2pDatagramFec,
            PathMode::RelayFallback => VideoDeliveryMode::RelayCancellableStream,
        }
    }

    /// Current estimated network queuing delay above baseline propagation delay (in ms).
    pub fn queuing_delay_ms(&self) -> f32 {
        self.smoothed_queuing_delay_ms
    }

    /// Latest congestion state classification.
    pub fn congestion_state(&self) -> CongestionState {
        self.last_state
    }

    /// Update target encoder bitrate using OWD delay gradient (proactive pre-loss) + loss backoff.
    pub fn on_feedback(&mut self, feedback: NetworkFeedback) -> u32 {
        if let Some(raw_owd_us) = feedback.raw_owd_us {
            let baseline = match self.baseline_owd_us {
                Some(prev) => {
                    if raw_owd_us < prev {
                        raw_owd_us
                    } else {
                        // Gently allow baseline to drift upward by 50us/sample to track slow clock skew.
                        prev.saturating_add(50).min(raw_owd_us)
                    }
                }
                None => raw_owd_us,
            };
            self.baseline_owd_us = Some(baseline);

            let instant_queue_ms = ((raw_owd_us - baseline).max(0) as f32) / 1000.0;
            self.prev_queuing_delay_ms = self.smoothed_queuing_delay_ms;
            self.smoothed_queuing_delay_ms =
                self.smoothed_queuing_delay_ms * 0.65 + instant_queue_ms * 0.35;
        }

        let gradient_ms = self.smoothed_queuing_delay_ms - self.prev_queuing_delay_ms;

        if feedback.loss_pct > 2.0
            || self.smoothed_queuing_delay_ms > 45.0
            || feedback.rtt_ms > 150.0
        {
            // Severe congestion or packet loss: fast multiplicative decrease.
            self.last_state = CongestionState::Overuse;
            self.current_bitrate_kbps = ((self.current_bitrate_kbps as f32) * 0.75) as u32;
        } else if self.smoothed_queuing_delay_ms > 12.0 && gradient_ms > 1.5 {
            // Pre-loss queuing delay growth: throttle proactively before QUIC Cubic halves cwnd.
            self.last_state = CongestionState::Overuse;
            self.current_bitrate_kbps = ((self.current_bitrate_kbps as f32) * 0.85) as u32;
        } else if feedback.loss_pct < 0.3
            && self.smoothed_queuing_delay_ms < 5.0
            && feedback.rtt_ms < 60.0
        {
            // Clean link with negligible queuing: gently probe upward.
            self.last_state = CongestionState::Underuse;
            self.current_bitrate_kbps = ((self.current_bitrate_kbps as f32) * 1.05 + 150.0) as u32;
        } else {
            self.last_state = CongestionState::Normal;
        }

        self.current_bitrate_kbps = self
            .current_bitrate_kbps
            .clamp(self.min_bitrate_kbps, self.max_bitrate_kbps);
        self.current_bitrate_kbps
    }

    /// Convenience wrapper when only RTT and loss percentage are available.
    pub fn on_network_feedback(&mut self, rtt_ms: f32, loss_pct: f32) -> u32 {
        self.on_feedback(NetworkFeedback {
            rtt_ms,
            loss_pct,
            raw_owd_us: None,
        })
    }

    /// Determine whether to encode at full FPS, emit a lossless RGB still-refinement overlay, or idle.
    pub fn on_frame_damage(&mut self, has_damage: bool) -> CaptureCadence {
        if has_damage {
            self.still_frames = 0;
            CaptureCadence::Active {
                target_fps: self.max_fps,
            }
        } else {
            self.still_frames = self.still_frames.saturating_add(1);
            if self.still_frames == self.idle_threshold_frames {
                CaptureCadence::StillRefinement
            } else if self.still_frames > self.idle_threshold_frames {
                CaptureCadence::Idle
            } else {
                CaptureCadence::Active {
                    target_fps: self.max_fps,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owd_gradient_throttles_before_packet_loss_despite_clock_skew() {
        let mut ctrl = AdaptiveRateController::from_preset(QualityPreset::CodingSharp, 60);
        let initial = ctrl.current_bitrate_kbps;

        // Simulate a massive +5,000,000 us (+5s) clock offset between Windows and macOS.
        let skew_us: i64 = 5_000_000;
        ctrl.on_feedback(NetworkFeedback {
            rtt_ms: 20.0,
            loss_pct: 0.0,
            raw_owd_us: Some(skew_us + 10_000),
        });
        assert!(ctrl.queuing_delay_ms() < 1.0);

        // Now router queue grows by +25ms -> +38ms with ZERO packet loss yet.
        ctrl.on_feedback(NetworkFeedback {
            rtt_ms: 45.0,
            loss_pct: 0.0,
            raw_owd_us: Some(skew_us + 35_000),
        });
        let after_spike = ctrl.on_feedback(NetworkFeedback {
            rtt_ms: 58.0,
            loss_pct: 0.0,
            raw_owd_us: Some(skew_us + 48_000),
        });

        assert_eq!(ctrl.congestion_state(), CongestionState::Overuse);
        assert!(
            after_spike < initial,
            "expected pre-loss OWD overuse throttling: initial={initial}, after={after_spike}"
        );
    }

    #[test]
    fn delivery_mode_switches_cleanly_between_p2p_and_relay() {
        assert_eq!(
            AdaptiveRateController::recommended_delivery_mode(PathMode::DirectP2p),
            VideoDeliveryMode::P2pDatagramFec
        );
        assert_eq!(
            AdaptiveRateController::recommended_delivery_mode(PathMode::RelayFallback),
            VideoDeliveryMode::RelayCancellableStream
        );
    }

    #[test]
    fn still_refinement_triggers_once_then_idles() {
        let mut ctrl = AdaptiveRateController::from_preset(QualityPreset::CodingSharp, 60);
        ctrl.idle_threshold_frames = 3;

        assert_eq!(
            ctrl.on_frame_damage(false),
            CaptureCadence::Active { target_fps: 60 }
        );
        assert_eq!(
            ctrl.on_frame_damage(false),
            CaptureCadence::Active { target_fps: 60 }
        );
        assert_eq!(ctrl.on_frame_damage(false), CaptureCadence::StillRefinement);
        assert_eq!(ctrl.on_frame_damage(false), CaptureCadence::Idle);
        assert_eq!(
            ctrl.on_frame_damage(true),
            CaptureCadence::Active { target_fps: 60 }
        );
    }
}
