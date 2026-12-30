//! Generation-gated reconnect scheduling shared by desktop shells.
//!
//! Reconnect timers are asynchronous: a timer scheduled before a successful connection,
//! a manual disconnect, or a second disconnect event may still fire later. Every timer
//! carries a generation token; only the most recently scheduled, still-pending token
//! can start one reconnect attempt, and accepting it consumes the token.

use std::time::Duration;

/// Maximum backoff delay shared by Viewer and Tunnel reconnects.
pub const MAX_RECONNECT_DELAY_SECS: u64 = 10;

/// Delay for the next Viewer reconnect attempt (1-based attempt number).
///
/// 1s, 2s, 4s, 6s, then a 10s cap.
pub fn viewer_reconnect_delay(attempt: u32) -> Duration {
    let secs = match attempt {
        0 | 1 => 1,
        2 => 2,
        3 => 4,
        4 => 6,
        _ => MAX_RECONNECT_DELAY_SECS,
    };
    Duration::from_secs(secs)
}

/// Delay for the next Tunnel reconnect attempt (1-based attempt number).
///
/// 2s, 4s, 6s, 8s, then a 10s cap.
pub fn tunnel_reconnect_delay(attempt: u32) -> Duration {
    let secs = (attempt.min(5) as u64) * 2;
    Duration::from_secs(secs.min(MAX_RECONNECT_DELAY_SECS))
}

/// One-shot generation gate for a single reconnect owner (Viewer or Tunnel).
///
/// `schedule` invalidates any older pending timer and returns a fresh generation.
/// `accept` returns `true` at most once for the latest generation.
#[derive(Debug, Default, Clone)]
pub struct ReconnectGate {
    next_generation: u64,
    pending_generation: Option<u64>,
}

impl ReconnectGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedule a new reconnect timer, automatically invalidating older timers.
    pub fn schedule(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.pending_generation = Some(self.next_generation);
        self.next_generation
    }

    /// Cancel any pending reconnect timer (manual disconnect, connect started, success, exit).
    pub fn invalidate(&mut self) {
        self.pending_generation = None;
    }

    /// Whether a scheduled timer is currently pending.
    pub fn is_pending(&self) -> bool {
        self.pending_generation.is_some()
    }

    /// Consume the pending timer if `generation` is the latest one.
    pub fn accept(&mut self, generation: u64) -> bool {
        if self.pending_generation == Some(generation) {
            self.pending_generation = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_backoff_has_expected_bounds() {
        let delays: Vec<u64> = (1..=8)
            .map(|attempt| viewer_reconnect_delay(attempt).as_secs())
            .collect();
        assert_eq!(delays, vec![1, 2, 4, 6, 10, 10, 10, 10]);
        assert_eq!(viewer_reconnect_delay(0), Duration::from_secs(1));
        assert_eq!(
            viewer_reconnect_delay(500),
            Duration::from_secs(MAX_RECONNECT_DELAY_SECS)
        );
    }

    #[test]
    fn tunnel_backoff_has_expected_bounds() {
        let delays: Vec<u64> = (1..=8)
            .map(|attempt| tunnel_reconnect_delay(attempt).as_secs())
            .collect();
        assert_eq!(delays, vec![2, 4, 6, 8, 10, 10, 10, 10]);
        assert_eq!(tunnel_reconnect_delay(0), Duration::from_secs(0));
        assert_eq!(
            tunnel_reconnect_delay(u32::MAX),
            Duration::from_secs(MAX_RECONNECT_DELAY_SECS)
        );
    }

    #[test]
    fn stale_generation_is_rejected_and_latest_is_consumed_once() {
        let mut gate = ReconnectGate::new();
        let first = gate.schedule();
        assert!(gate.is_pending());
        let second = gate.schedule();
        assert_ne!(first, second);

        assert!(!gate.accept(first), "superseded timer must not reconnect");
        assert!(gate.is_pending(), "latest timer is still valid");
        assert!(gate.accept(second));
        assert!(!gate.accept(second), "a tick can fire only once");
        assert!(!gate.is_pending());
        assert!(!gate.accept(first));
    }

    #[test]
    fn invalidate_cancels_pending_timer_for_user_disconnect_or_success() {
        let mut gate = ReconnectGate::new();
        let generation = gate.schedule();
        gate.invalidate();
        assert!(!gate.is_pending());
        assert!(!gate.accept(generation));

        let fresh = gate.schedule();
        assert_ne!(fresh, generation);
        assert!(gate.accept(fresh));
    }

    #[test]
    fn stale_timers_never_fire_across_128_cancel_and_takeover_cycles() {
        const ROUNDS: u32 = 128;
        let mut gate = ReconnectGate::new();
        let mut stale_fires = 0u32;
        let mut live_fires = 0u32;
        for round in 0..ROUNDS {
            let stale = gate.schedule();
            if round % 3 == 0 {
                // Manual disconnect / successful connect cancels the pending timer.
                gate.invalidate();
                assert!(!gate.is_pending());
            } else {
                // Takeover or a newer disconnect event supersedes the pending timer.
                let newer = gate.schedule();
                assert_ne!(newer, stale);
                assert!(gate.is_pending());
            }
            if gate.accept(stale) {
                stale_fires += 1;
            }
        }
        assert_eq!(
            stale_fires, 0,
            "a superseded or cancelled timer must never fire"
        );

        let fresh = gate.schedule();
        if gate.accept(fresh) {
            live_fires += 1;
        }
        assert_eq!(live_fires, 1, "the newest timer still fires exactly once");
        assert!(!gate.accept(fresh), "a timer never fires twice");
    }

    #[test]
    fn generation_wraparound_never_reuses_zero() {
        let mut gate = ReconnectGate {
            next_generation: u64::MAX,
            pending_generation: None,
        };
        let a = gate.schedule();
        let b = gate.schedule();
        assert_eq!(a, 1);
        assert_eq!(b, 2);
        assert!(gate.accept(b));
    }
}
