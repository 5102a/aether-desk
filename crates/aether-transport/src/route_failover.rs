//! Deterministic direct-first path selection and bounded reconnect state machine.
//!
//! NET-03: prefer direct P2P (`ActivePath::Direct`), fall back to the relay/fallback link
//! (`ActivePath::Relay`) when direct is blocked or fails, and fail back to direct only after
//! consecutive healthy observations plus a switch cooldown (hysteresis / no flapping).
//!
//! NET-05: when no path is usable, enter an explicit bounded `Reconnecting` phase with
//! exponential backoff; once attempts are exhausted enter `Unavailable` (never a silent success)
//! and still allow explicit/background recovery when a path returns. Cancellation is explicit
//! and reversible via `resume`.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivePath {
    /// Upgraded direct physical-NIC P2P link (`DirectQuicLink`).
    Direct,
    /// Baseline fallback channel (in production usually relay; loopback tests use the baseline
    /// iroh connection for offline determinism).
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutePhase {
    /// No path observation has arrived yet.
    Probing,
    /// Direct path is carrying traffic.
    DirectActive,
    /// Relay/fallback path is carrying traffic.
    RelayActive,
    /// No path is active; bounded reconnect attempts with backoff are in progress.
    Reconnecting,
    /// Reconnect attempts exhausted or cancelled; no path is active until a path/observation
    /// returns (or `resume` is called).
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteSwitchReason {
    InitialDirect,
    InitialRelay,
    DirectFailed,
    DirectLost,
    RelayFailed,
    RelayLost,
    DirectRecovered,
    RelayRecovered,
    ReconnectedDirect,
    ReconnectedRelay,
    NoPathAtStartup,
    ConnectionLost,
    ReconnectExhausted,
    Cancelled,
    Resumed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePolicy {
    /// Consecutive failed direct observations required before leaving DirectActive.
    pub direct_failure_threshold: u8,
    /// Consecutive healthy direct observations required before failing back from RelayActive.
    pub direct_recovery_threshold: u8,
    /// Consecutive failed relay observations required before leaving RelayActive.
    pub relay_failure_threshold: u8,
    /// Minimum time between path activations before failback to direct is allowed.
    pub min_switch_cooldown_ms: u64,
    /// First reconnect backoff delay (bounded below by 1 ms to prevent busy loops).
    pub reconnect_base_ms: u64,
    /// Upper bound for exponential reconnect backoff.
    pub reconnect_max_ms: u64,
    /// Maximum reconnect attempts before entering Unavailable.
    pub max_reconnect_attempts: u32,
    /// Interval between background route health probes.
    pub probe_interval_ms: u64,
    /// Timeout for a tunnel liveness probe.
    pub probe_timeout_ms: u64,
    /// Timeout for dialing a replacement tunnel connection.
    pub connect_timeout_ms: u64,
    /// Timeout for a direct P2P upgrade attempt during connect/recovery.
    pub direct_timeout_ms: u64,
    /// Timeout for the whole in-flight operation recovery wait.
    pub operation_timeout_ms: u64,
    /// Maximum reconnect/query recovery rounds for one idempotent operation call.
    pub max_operation_recovery_rounds: u32,
}

impl Default for RoutePolicy {
    fn default() -> Self {
        Self {
            direct_failure_threshold: 1,
            direct_recovery_threshold: 2,
            relay_failure_threshold: 1,
            min_switch_cooldown_ms: 1_000,
            reconnect_base_ms: 250,
            reconnect_max_ms: 4_000,
            max_reconnect_attempts: 5,
            probe_interval_ms: 1_000,
            probe_timeout_ms: 1_500,
            connect_timeout_ms: 5_000,
            direct_timeout_ms: 5_000,
            operation_timeout_ms: 30_000,
            max_operation_recovery_rounds: 5,
        }
    }
}

impl RoutePolicy {
    /// Normalize caller-provided timing/threshold values so the state machine can never busy-loop
    /// or accept a zero threshold/attempt budget.
    pub fn sanitized(mut self) -> Self {
        self.direct_failure_threshold = self.direct_failure_threshold.max(1);
        self.direct_recovery_threshold = self.direct_recovery_threshold.max(1);
        self.relay_failure_threshold = self.relay_failure_threshold.max(1);
        self.reconnect_base_ms = self.reconnect_base_ms.max(1);
        self.reconnect_max_ms = self.reconnect_max_ms.max(self.reconnect_base_ms);
        self.max_reconnect_attempts = self.max_reconnect_attempts.max(1);
        self.probe_interval_ms = self.probe_interval_ms.max(1);
        self.probe_timeout_ms = self.probe_timeout_ms.max(1);
        self.connect_timeout_ms = self.connect_timeout_ms.max(1);
        self.direct_timeout_ms = self.direct_timeout_ms.max(1);
        self.operation_timeout_ms = self.operation_timeout_ms.max(1);
        self.max_operation_recovery_rounds = self.max_operation_recovery_rounds.max(1);
        self
    }

    pub fn probe_interval(&self) -> Duration {
        Duration::from_millis(self.probe_interval_ms)
    }

    pub fn probe_timeout(&self) -> Duration {
        Duration::from_millis(self.probe_timeout_ms)
    }

    pub fn connect_timeout(&self) -> Duration {
        Duration::from_millis(self.connect_timeout_ms)
    }

    pub fn direct_timeout(&self) -> Duration {
        Duration::from_millis(self.direct_timeout_ms)
    }

    pub fn operation_timeout(&self) -> Duration {
        Duration::from_millis(self.operation_timeout_ms)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAction {
    /// No state change.
    Keep,
    /// A path became active (initial selection, failover, failback, or recovery).
    Activate {
        path: ActivePath,
        previous: Option<ActivePath>,
        reason: RouteSwitchReason,
    },
    /// Wait `delay_ms` (cancellable) and retry the reconnect attempt numbered `attempt`.
    Reconnect { attempt: u32, delay_ms: u64 },
    /// No path is active; reconnect budget exhausted or route cancelled.
    Unavailable { reason: RouteSwitchReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteStatus {
    pub phase: RoutePhase,
    pub active_path: Option<ActivePath>,
    pub last_reason: Option<RouteSwitchReason>,
    /// Number of path activations (initial selection counts as the first activation).
    pub switch_count: u32,
    pub reconnect_attempt: u32,
    /// Delay the next reconnect attempt should wait for (0 when not reconnecting).
    pub next_retry_delay_ms: u64,
    pub direct_healthy: bool,
    pub relay_healthy: bool,
    pub direct_fail_streak: u8,
    pub relay_fail_streak: u8,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RouteTransitionError {
    #[error("path {requested:?} is not active (active={active:?})")]
    NotActivePath {
        requested: ActivePath,
        active: Option<ActivePath>,
    },
    #[error("route state machine is cancelled")]
    Cancelled,
    #[error("route state machine is already cancelled")]
    AlreadyCancelled,
    #[error("resume is only valid from Unavailable (phase={phase:?})")]
    NotUnavailable { phase: RoutePhase },
    #[error("no connected route can be dropped (phase={phase:?})")]
    NotConnected { phase: RoutePhase },
}

#[derive(Debug, Clone)]
pub struct RouteStateMachine {
    policy: RoutePolicy,
    phase: RoutePhase,
    active_path: Option<ActivePath>,
    last_reason: Option<RouteSwitchReason>,
    switch_count: u32,
    reconnect_attempt: u32,
    next_retry_delay_ms: u64,
    direct_healthy: bool,
    relay_healthy: bool,
    direct_ok_streak: u8,
    direct_fail_streak: u8,
    relay_fail_streak: u8,
    last_switch_at_ms: Option<u64>,
    cancelled: bool,
}

impl RouteStateMachine {
    pub fn new(policy: RoutePolicy) -> Self {
        Self {
            policy: policy.sanitized(),
            phase: RoutePhase::Probing,
            active_path: None,
            last_reason: None,
            switch_count: 0,
            reconnect_attempt: 0,
            next_retry_delay_ms: 0,
            direct_healthy: false,
            relay_healthy: false,
            direct_ok_streak: 0,
            direct_fail_streak: 0,
            relay_fail_streak: 0,
            last_switch_at_ms: None,
            cancelled: false,
        }
    }

    pub fn policy(&self) -> &RoutePolicy {
        &self.policy
    }

    pub fn status(&self) -> RouteStatus {
        RouteStatus {
            phase: self.phase,
            active_path: self.active_path,
            last_reason: self.last_reason,
            switch_count: self.switch_count,
            reconnect_attempt: self.reconnect_attempt,
            next_retry_delay_ms: self.next_retry_delay_ms,
            direct_healthy: self.direct_healthy,
            relay_healthy: self.relay_healthy,
            direct_fail_streak: self.direct_fail_streak,
            relay_fail_streak: self.relay_fail_streak,
            cancelled: self.cancelled,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Feed a synthetic or observed health sample. `direct_ok` represents the upgraded direct
    /// link; `relay_ok` represents the baseline fallback connection.
    pub fn observe(
        &mut self,
        now_ms: u64,
        direct_ok: bool,
        relay_ok: bool,
    ) -> Result<RouteAction, RouteTransitionError> {
        if self.cancelled {
            return Err(RouteTransitionError::Cancelled);
        }
        self.direct_healthy = direct_ok;
        self.relay_healthy = relay_ok;
        if direct_ok {
            self.direct_ok_streak = self.direct_ok_streak.saturating_add(1);
            self.direct_fail_streak = 0;
        } else {
            self.direct_ok_streak = 0;
            self.direct_fail_streak = self.direct_fail_streak.saturating_add(1);
        }
        if relay_ok {
            self.relay_fail_streak = 0;
        } else {
            self.relay_fail_streak = self.relay_fail_streak.saturating_add(1);
        }

        match self.phase {
            RoutePhase::Probing => {
                if direct_ok {
                    Ok(self.activate(ActivePath::Direct, RouteSwitchReason::InitialDirect, now_ms))
                } else if relay_ok {
                    Ok(self.activate(ActivePath::Relay, RouteSwitchReason::InitialRelay, now_ms))
                } else {
                    Ok(self.enter_reconnecting(now_ms, RouteSwitchReason::NoPathAtStartup))
                }
            }
            RoutePhase::DirectActive => {
                if direct_ok {
                    Ok(RouteAction::Keep)
                } else if self.direct_fail_streak >= self.policy.direct_failure_threshold {
                    if relay_ok {
                        Ok(self.activate(
                            ActivePath::Relay,
                            RouteSwitchReason::DirectFailed,
                            now_ms,
                        ))
                    } else {
                        Ok(self.enter_reconnecting(now_ms, RouteSwitchReason::DirectFailed))
                    }
                } else {
                    Ok(RouteAction::Keep)
                }
            }
            RoutePhase::RelayActive => {
                let relay_lost =
                    !relay_ok && self.relay_fail_streak >= self.policy.relay_failure_threshold;
                if relay_lost {
                    if direct_ok {
                        Ok(self.activate(
                            ActivePath::Direct,
                            RouteSwitchReason::RelayFailed,
                            now_ms,
                        ))
                    } else {
                        Ok(self.enter_reconnecting(now_ms, RouteSwitchReason::RelayFailed))
                    }
                } else if direct_ok
                    && self.direct_ok_streak >= self.policy.direct_recovery_threshold
                    && self.cooldown_elapsed(now_ms)
                {
                    Ok(self.activate(
                        ActivePath::Direct,
                        RouteSwitchReason::DirectRecovered,
                        now_ms,
                    ))
                } else {
                    Ok(RouteAction::Keep)
                }
            }
            RoutePhase::Reconnecting => {
                if direct_ok {
                    Ok(self.activate(
                        ActivePath::Direct,
                        RouteSwitchReason::ReconnectedDirect,
                        now_ms,
                    ))
                } else if relay_ok {
                    Ok(self.activate(
                        ActivePath::Relay,
                        RouteSwitchReason::ReconnectedRelay,
                        now_ms,
                    ))
                } else {
                    Ok(self.next_reconnect_attempt())
                }
            }
            RoutePhase::Unavailable => {
                if direct_ok {
                    Ok(self.activate(
                        ActivePath::Direct,
                        RouteSwitchReason::DirectRecovered,
                        now_ms,
                    ))
                } else if relay_ok {
                    Ok(self.activate(ActivePath::Relay, RouteSwitchReason::RelayRecovered, now_ms))
                } else {
                    Ok(RouteAction::Keep)
                }
            }
        }
    }

    /// Signal that a specific active path was lost. Rejects requests for a path that is not the
    /// active path so callers cannot silently corrupt state.
    pub fn path_lost(
        &mut self,
        now_ms: u64,
        path: ActivePath,
    ) -> Result<RouteAction, RouteTransitionError> {
        if self.cancelled {
            return Err(RouteTransitionError::Cancelled);
        }
        if self.active_path != Some(path) {
            return Err(RouteTransitionError::NotActivePath {
                requested: path,
                active: self.active_path,
            });
        }
        match path {
            ActivePath::Direct => {
                self.direct_healthy = false;
                self.direct_ok_streak = 0;
                self.direct_fail_streak = self.policy.direct_failure_threshold;
                if self.relay_healthy {
                    Ok(self.activate(ActivePath::Relay, RouteSwitchReason::DirectLost, now_ms))
                } else {
                    Ok(self.enter_reconnecting(now_ms, RouteSwitchReason::DirectLost))
                }
            }
            ActivePath::Relay => {
                self.relay_healthy = false;
                self.relay_fail_streak = self.policy.relay_failure_threshold;
                if self.direct_healthy {
                    Ok(self.activate(ActivePath::Direct, RouteSwitchReason::RelayLost, now_ms))
                } else {
                    Ok(self.enter_reconnecting(now_ms, RouteSwitchReason::RelayLost))
                }
            }
        }
    }

    /// Signal that the whole underlying connection dropped (network switch / outage). Active and
    /// probing connections transition to the first bounded reconnect attempt; already
    /// disconnected phases reject the redundant event.
    pub fn connection_dropped(&mut self, now_ms: u64) -> Result<RouteAction, RouteTransitionError> {
        if self.cancelled {
            return Err(RouteTransitionError::Cancelled);
        }
        match self.phase {
            RoutePhase::Probing | RoutePhase::DirectActive | RoutePhase::RelayActive => {
                self.direct_healthy = false;
                self.relay_healthy = false;
                self.direct_ok_streak = 0;
                self.direct_fail_streak = 0;
                self.relay_fail_streak = 0;
                Ok(self.enter_reconnecting(now_ms, RouteSwitchReason::ConnectionLost))
            }
            RoutePhase::Reconnecting | RoutePhase::Unavailable => {
                Err(RouteTransitionError::NotConnected { phase: self.phase })
            }
        }
    }

    /// Cancel route activity (e.g. while a reconnect is backing off). Observations are rejected
    /// until `resume` moves the machine back to `Probing`.
    pub fn cancel(&mut self) -> Result<RouteAction, RouteTransitionError> {
        if self.cancelled {
            return Err(RouteTransitionError::AlreadyCancelled);
        }
        self.cancelled = true;
        self.phase = RoutePhase::Unavailable;
        self.active_path = None;
        self.last_reason = Some(RouteSwitchReason::Cancelled);
        self.reconnect_attempt = 0;
        self.next_retry_delay_ms = 0;
        self.direct_healthy = false;
        self.relay_healthy = false;
        Ok(RouteAction::Unavailable {
            reason: RouteSwitchReason::Cancelled,
        })
    }

    /// Reset an `Unavailable` machine back to `Probing` (explicit user resume or fresh reconnect
    /// cycle after reconnect budget exhaustion).
    pub fn resume(&mut self) -> Result<RouteAction, RouteTransitionError> {
        if self.phase != RoutePhase::Unavailable {
            return Err(RouteTransitionError::NotUnavailable { phase: self.phase });
        }
        self.cancelled = false;
        self.phase = RoutePhase::Probing;
        self.active_path = None;
        self.last_reason = Some(RouteSwitchReason::Resumed);
        self.reconnect_attempt = 0;
        self.next_retry_delay_ms = 0;
        self.direct_ok_streak = 0;
        self.direct_fail_streak = 0;
        self.relay_fail_streak = 0;
        Ok(RouteAction::Keep)
    }

    fn activate(
        &mut self,
        path: ActivePath,
        reason: RouteSwitchReason,
        now_ms: u64,
    ) -> RouteAction {
        let previous = self.active_path;
        self.active_path = Some(path);
        self.phase = match path {
            ActivePath::Direct => RoutePhase::DirectActive,
            ActivePath::Relay => RoutePhase::RelayActive,
        };
        self.last_reason = Some(reason);
        self.switch_count = self.switch_count.saturating_add(1);
        self.last_switch_at_ms = Some(now_ms);
        self.reconnect_attempt = 0;
        self.next_retry_delay_ms = 0;
        RouteAction::Activate {
            path,
            previous,
            reason,
        }
    }

    fn enter_reconnecting(&mut self, _now_ms: u64, reason: RouteSwitchReason) -> RouteAction {
        self.phase = RoutePhase::Reconnecting;
        self.active_path = None;
        self.last_reason = Some(reason);
        self.reconnect_attempt = 1;
        let delay_ms = self.backoff_ms(1);
        self.next_retry_delay_ms = delay_ms;
        RouteAction::Reconnect {
            attempt: 1,
            delay_ms,
        }
    }

    fn next_reconnect_attempt(&mut self) -> RouteAction {
        let attempt = self.reconnect_attempt.saturating_add(1);
        if attempt > self.policy.max_reconnect_attempts {
            self.phase = RoutePhase::Unavailable;
            self.active_path = None;
            self.reconnect_attempt = attempt;
            self.next_retry_delay_ms = 0;
            self.last_reason = Some(RouteSwitchReason::ReconnectExhausted);
            RouteAction::Unavailable {
                reason: RouteSwitchReason::ReconnectExhausted,
            }
        } else {
            self.reconnect_attempt = attempt;
            let delay_ms = self.backoff_ms(attempt);
            self.next_retry_delay_ms = delay_ms;
            RouteAction::Reconnect { attempt, delay_ms }
        }
    }

    fn backoff_ms(&self, attempt: u32) -> u64 {
        let base = self.policy.reconnect_base_ms;
        let shift = attempt.saturating_sub(1).min(31);
        let scaled = base.saturating_mul(1u64 << shift);
        scaled.min(self.policy.reconnect_max_ms).max(base)
    }

    fn cooldown_elapsed(&self, now_ms: u64) -> bool {
        self.last_switch_at_ms
            .map(|last| now_ms.saturating_sub(last) >= self.policy.min_switch_cooldown_ms)
            .unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast_policy() -> RoutePolicy {
        RoutePolicy {
            direct_failure_threshold: 2,
            direct_recovery_threshold: 2,
            relay_failure_threshold: 2,
            min_switch_cooldown_ms: 1_000,
            reconnect_base_ms: 100,
            reconnect_max_ms: 500,
            max_reconnect_attempts: 3,
            probe_interval_ms: 10,
            probe_timeout_ms: 10,
            connect_timeout_ms: 100,
            direct_timeout_ms: 100,
            operation_timeout_ms: 1_000,
            max_operation_recovery_rounds: 3,
        }
    }

    #[test]
    fn direct_preferred_then_fallback_then_failback_with_thresholds_and_cooldown() {
        let mut sm = RouteStateMachine::new(fast_policy());

        assert_eq!(
            sm.observe(0, true, true).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Direct,
                previous: None,
                reason: RouteSwitchReason::InitialDirect,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::DirectActive);
        assert_eq!(sm.status().active_path, Some(ActivePath::Direct));
        assert_eq!(sm.status().switch_count, 1);

        // One direct failure is below threshold 2: hysteresis keeps DirectActive.
        assert_eq!(sm.observe(10, false, true).unwrap(), RouteAction::Keep);
        assert_eq!(sm.status().phase, RoutePhase::DirectActive);
        assert_eq!(sm.status().direct_fail_streak, 1);

        // Second consecutive failure falls back to relay.
        assert_eq!(
            sm.observe(20, false, true).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Relay,
                previous: Some(ActivePath::Direct),
                reason: RouteSwitchReason::DirectFailed,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::RelayActive);
        assert_eq!(sm.status().active_path, Some(ActivePath::Relay));
        assert_eq!(sm.status().switch_count, 2);

        // Direct healthy again but only one sample: below recovery threshold.
        assert_eq!(sm.observe(30, true, true).unwrap(), RouteAction::Keep);
        // Two samples but cooldown since switch at 20 has not elapsed (need >= 1020).
        assert_eq!(sm.observe(40, true, true).unwrap(), RouteAction::Keep);
        assert_eq!(sm.status().phase, RoutePhase::RelayActive);

        // Cooldown satisfied: fail back to direct with DirectRecovered reason.
        assert_eq!(
            sm.observe(1_020, true, true).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Direct,
                previous: Some(ActivePath::Relay),
                reason: RouteSwitchReason::DirectRecovered,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::DirectActive);
        assert_eq!(sm.status().switch_count, 3);
        assert_eq!(
            sm.status().last_reason,
            Some(RouteSwitchReason::DirectRecovered)
        );
    }

    #[test]
    fn relay_only_startup_bounded_reconnect_exhaustion_and_path_recovery() {
        let mut sm = RouteStateMachine::new(fast_policy());
        assert_eq!(
            sm.observe(0, false, true).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Relay,
                previous: None,
                reason: RouteSwitchReason::InitialRelay,
            }
        );

        // Relay lost with no direct backup -> reconnect attempt 1 (relay threshold is 2).
        assert_eq!(sm.observe(10, false, false).unwrap(), RouteAction::Keep);
        assert_eq!(
            sm.observe(20, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 1,
                delay_ms: 100,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::Reconnecting);
        assert_eq!(sm.status().active_path, None);
        assert_eq!(sm.status().reconnect_attempt, 1);

        // attempt 2 (200 ms), attempt 3 (400 ms), then Unavailable (max = 3).
        assert_eq!(
            sm.observe(30, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 2,
                delay_ms: 200,
            }
        );
        assert_eq!(
            sm.observe(40, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 3,
                delay_ms: 400,
            }
        );
        assert_eq!(
            sm.observe(50, false, false).unwrap(),
            RouteAction::Unavailable {
                reason: RouteSwitchReason::ReconnectExhausted,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::Unavailable);
        assert_eq!(sm.status().active_path, None);
        assert_eq!(sm.status().next_retry_delay_ms, 0);

        // Path returns while Unavailable: explicit recovery (no silent success before this).
        assert_eq!(
            sm.observe(60, true, false).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Direct,
                previous: None,
                reason: RouteSwitchReason::DirectRecovered,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::DirectActive);
    }

    #[test]
    fn backoff_is_exponential_and_clamped_to_max() {
        let policy = RoutePolicy {
            reconnect_base_ms: 100,
            reconnect_max_ms: 350,
            max_reconnect_attempts: 5,
            ..fast_policy()
        };
        let mut sm = RouteStateMachine::new(policy);
        assert_eq!(
            sm.observe(0, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 1,
                delay_ms: 100,
            }
        );
        assert_eq!(
            sm.observe(1, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 2,
                delay_ms: 200,
            }
        );
        assert_eq!(
            sm.observe(2, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 3,
                delay_ms: 350,
            }
        );
        assert_eq!(
            sm.observe(3, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 4,
                delay_ms: 350,
            }
        );
        assert_eq!(
            sm.observe(4, false, false).unwrap(),
            RouteAction::Reconnect {
                attempt: 5,
                delay_ms: 350,
            }
        );
        assert!(matches!(
            sm.observe(5, false, false).unwrap(),
            RouteAction::Unavailable { .. }
        ));
    }

    #[test]
    fn path_lost_transitions_and_illegal_transitions_are_rejected() {
        let mut sm = RouteStateMachine::new(fast_policy());
        // No active path yet: both path_lost requests are rejected.
        assert!(matches!(
            sm.path_lost(0, ActivePath::Direct),
            Err(RouteTransitionError::NotActivePath { active: None, .. })
        ));
        assert!(matches!(
            sm.resume(),
            Err(RouteTransitionError::NotUnavailable {
                phase: RoutePhase::Probing
            })
        ));

        sm.observe(0, true, true).unwrap();
        // Wrong path rejected while Direct is active.
        assert!(matches!(
            sm.path_lost(5, ActivePath::Relay),
            Err(RouteTransitionError::NotActivePath {
                requested: ActivePath::Relay,
                active: Some(ActivePath::Direct)
            })
        ));
        assert_eq!(
            sm.path_lost(10, ActivePath::Direct).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Relay,
                previous: Some(ActivePath::Direct),
                reason: RouteSwitchReason::DirectLost,
            }
        );
        // Relay lost while last known direct health is false -> reconnect.
        assert_eq!(
            sm.path_lost(20, ActivePath::Relay).unwrap(),
            RouteAction::Reconnect {
                attempt: 1,
                delay_ms: 100,
            }
        );
        // Dropping again while Reconnecting is rejected.
        assert!(matches!(
            sm.connection_dropped(25),
            Err(RouteTransitionError::NotConnected {
                phase: RoutePhase::Reconnecting
            })
        ));
    }

    #[test]
    fn direct_loss_with_relay_available_and_relay_loss_with_direct_available_switch_immediately() {
        let mut sm = RouteStateMachine::new(fast_policy());
        sm.observe(0, true, true).unwrap();
        assert_eq!(
            sm.path_lost(10, ActivePath::Direct).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Relay,
                previous: Some(ActivePath::Direct),
                reason: RouteSwitchReason::DirectLost,
            }
        );

        // Start directly on relay, but observe direct healthy while cooldown blocks failback.
        let mut relay_first = RouteStateMachine::new(fast_policy());
        relay_first.observe(0, false, true).unwrap();
        relay_first.observe(10, true, true).unwrap();
        relay_first.observe(20, true, true).unwrap();
        assert_eq!(relay_first.status().phase, RoutePhase::RelayActive);
        assert!(relay_first.status().direct_healthy);
        // Relay lost while direct is known healthy -> immediate direct switch.
        assert_eq!(
            relay_first.path_lost(30, ActivePath::Relay).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Direct,
                previous: Some(ActivePath::Relay),
                reason: RouteSwitchReason::RelayLost,
            }
        );
        assert_eq!(relay_first.status().phase, RoutePhase::DirectActive);
    }

    #[test]
    fn connection_dropped_resets_active_path_and_cancel_resume_roundtrip() {
        let mut sm = RouteStateMachine::new(fast_policy());
        sm.observe(0, true, true).unwrap();
        assert_eq!(
            sm.connection_dropped(10).unwrap(),
            RouteAction::Reconnect {
                attempt: 1,
                delay_ms: 100,
            }
        );
        assert_eq!(sm.status().active_path, None);
        assert_eq!(sm.status().phase, RoutePhase::Reconnecting);

        // Cancel from reconnect: observations rejected until resume.
        assert_eq!(
            sm.cancel().unwrap(),
            RouteAction::Unavailable {
                reason: RouteSwitchReason::Cancelled,
            }
        );
        assert_eq!(sm.status().phase, RoutePhase::Unavailable);
        assert!(sm.status().cancelled);
        assert!(matches!(
            sm.observe(20, true, true),
            Err(RouteTransitionError::Cancelled)
        ));
        assert!(matches!(
            sm.cancel(),
            Err(RouteTransitionError::AlreadyCancelled)
        ));

        // Resume returns to Probing and allows a fresh activation.
        sm.resume().unwrap();
        assert_eq!(sm.status().phase, RoutePhase::Probing);
        assert!(!sm.status().cancelled);
        assert!(matches!(
            sm.observe(30, false, true).unwrap(),
            RouteAction::Activate {
                path: ActivePath::Relay,
                reason: RouteSwitchReason::InitialRelay,
                ..
            }
        ));
    }

    #[test]
    fn policy_is_sanitized_against_zero_thresholds_and_busy_retry_delays() {
        let policy = RoutePolicy {
            direct_failure_threshold: 0,
            direct_recovery_threshold: 0,
            relay_failure_threshold: 0,
            reconnect_base_ms: 0,
            reconnect_max_ms: 0,
            max_reconnect_attempts: 0,
            ..RoutePolicy::default()
        }
        .sanitized();
        assert_eq!(policy.direct_failure_threshold, 1);
        assert_eq!(policy.direct_recovery_threshold, 1);
        assert_eq!(policy.relay_failure_threshold, 1);
        assert_eq!(policy.reconnect_base_ms, 1);
        assert_eq!(policy.reconnect_max_ms, 1);
        assert_eq!(policy.max_reconnect_attempts, 1);
    }
}
