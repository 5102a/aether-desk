//! Multi-viewer slot leases, single input-focus handoff, and device-level revocation.
//!
//! Pure local state machine with no network or platform I/O. Focus handoff emits a
//! deterministic action sequence:
//! `ReleaseInput(old_slot)` -> `FocusChanged` -> `ActivateFocus(new_slot)`,
//! so the previous slot always drops its keyboard/mouse state before the new slot may send
//! input. Every input route is validated against the slot binding
//! `(slot_id, device_id, display_uid, epoch, display_generation)` plus focus state, lease
//! validity, revocation state and granted input capabilities.

use std::collections::BTreeMap;

use thiserror::Error;

/// Stable identifier for one viewer slot.
pub type SlotId = u64;

/// Monotonic lease deadline in caller-supplied ticks (same clock unit as `now`).
/// A slot is expired once `now >= lease_expiry`.
pub type LeaseExpiry = u64;

/// Capability flags granted to a viewer slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SlotCapabilities(u32);

impl SlotCapabilities {
    pub const EMPTY: Self = Self(0);
    pub const VIEW: Self = Self(1 << 0);
    pub const INPUT_KEYBOARD: Self = Self(1 << 1);
    pub const INPUT_POINTER: Self = Self(1 << 2);
    pub const CLIPBOARD: Self = Self(1 << 3);
    pub const AUDIO: Self = Self(1 << 4);
    /// Default read-write viewer grant: view + keyboard + pointer.
    pub const VIEW_WRITE: Self =
        Self(Self::VIEW.0 | Self::INPUT_KEYBOARD.0 | Self::INPUT_POINTER.0);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn remove(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn has_input(self) -> bool {
        (self.0 & (Self::INPUT_KEYBOARD.0 | Self::INPUT_POINTER.0)) != 0
    }
}

/// Immutable binding for one viewer slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotBinding {
    pub slot_id: SlotId,
    pub peer_id: String,
    pub device_id: String,
    pub display_uid: String,
    pub epoch: u64,
    pub display_generation: u64,
    pub lease_expiry: LeaseExpiry,
    pub capabilities: SlotCapabilities,
}

/// Why a slot was closed. Closed slots remain as tombstones so late writes stay rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotCloseReason {
    LocalClose,
    Disconnected,
    LeaseExpired,
    CapabilityReduced,
    RevokedByDevice,
    RevokedByPeer,
    Evicted,
}

/// Lifecycle state of a slot record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Active,
    Closed(SlotCloseReason),
}

/// Side effects the caller (tunnel/dispatch layer) must execute in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotAction {
    /// Release every held keyboard key and pointer button for `slot_id`.
    ReleaseInput { slot_id: SlotId },
    /// Internal focus owner changed from `from` to `to` (appears between release and activate).
    FocusChanged {
        from: Option<SlotId>,
        to: Option<SlotId>,
    },
    /// Arm input routing for the focused slot.
    ActivateFocus { slot_id: SlotId },
    /// Close the slot record; `device_id`/`peer_id` identify the affected binding.
    SlotClosed {
        slot_id: SlotId,
        device_id: String,
        peer_id: String,
        reason: SlotCloseReason,
    },
}

/// Error conditions for slot operations.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SlotError {
    #[error("slot {0} already active")]
    DuplicateSlot(SlotId),
    #[error("slot {0} not found")]
    SlotNotFound(SlotId),
    #[error("slot {0} is closed")]
    SlotClosed(SlotId),
    #[error("slot {0} lease expired")]
    SlotExpired(SlotId),
    #[error("slot capacity reached (max {0})")]
    CapacityReached(usize),
    #[error("slot {0} lacks input capability")]
    NoInputCapability(SlotId),
    #[error("slot {0} re-open requires epoch > {1}")]
    StaleEpoch(SlotId, u64),
    #[error("slot capabilities must not be empty")]
    EmptyCapabilities,
    #[error("max_slots must be >= 1")]
    InvalidMaxSlots,
}

/// Capability negotiation mode for the slot protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotCapabilityMode {
    /// N-1 / legacy peer: exactly one slot, single input focus.
    LegacySingleSlot,
    /// New peer: up to `max_slots` concurrent viewer slots, still one input focus.
    MultiSlotV2,
}

/// Advertised offer used during Hello/Welcome slot capability negotiation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotCapabilityOffer {
    pub mode: SlotCapabilityMode,
    /// Maximum concurrent slots the peer can host; ignored when mode is legacy.
    pub max_slots: u16,
}

impl SlotCapabilityOffer {
    pub const LEGACY: Self = Self {
        mode: SlotCapabilityMode::LegacySingleSlot,
        max_slots: 1,
    };

    pub const fn multi_slot(max_slots: u16) -> Self {
        Self {
            mode: SlotCapabilityMode::MultiSlotV2,
            max_slots,
        }
    }
}

/// Result of slot capability negotiation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotNegotiation {
    pub mode: SlotCapabilityMode,
    pub effective_max_slots: u16,
}

/// Negotiate slot mode. `MultiSlotV2` requires both sides; otherwise the pair degrades to
/// `LegacySingleSlot` with an effective limit of 1 slot (zero cross-control).
pub fn negotiate_slot_capabilities(
    local: SlotCapabilityOffer,
    remote: SlotCapabilityOffer,
) -> SlotNegotiation {
    match (local.mode, remote.mode) {
        (SlotCapabilityMode::MultiSlotV2, SlotCapabilityMode::MultiSlotV2) => SlotNegotiation {
            mode: SlotCapabilityMode::MultiSlotV2,
            effective_max_slots: local.max_slots.min(remote.max_slots).max(1),
        },
        _ => SlotNegotiation {
            mode: SlotCapabilityMode::LegacySingleSlot,
            effective_max_slots: 1,
        },
    }
}

/// Input route key carried by an incoming input frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputRouteKey {
    pub slot_id: SlotId,
    pub device_id: String,
    pub display_uid: String,
    pub epoch: u64,
    pub display_generation: u64,
}

/// Reason an input route was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRejectReason {
    UnknownSlot,
    SlotClosed,
    SlotExpired,
    Revoked,
    NotFocused,
    DeviceMismatch,
    DisplayMismatch,
    StaleEpoch,
    StaleGeneration,
    MissingInputCapability,
}

/// Routing decision for one input frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputRouteDecision {
    Allow {
        slot_id: SlotId,
    },
    Reject {
        slot_id: SlotId,
        reason: InputRejectReason,
    },
}

impl InputRouteDecision {
    pub fn allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }
}

/// Rejection and isolation counters for observability and tests.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SlotMetrics {
    /// Accepted input routes.
    pub input_allowed: u64,
    /// Rejected input routes, total.
    pub input_rejected: u64,
    /// Rejected because the frame came from a non-focused slot.
    pub rejected_non_focus: u64,
    /// Rejected because of stale epoch or display generation.
    pub rejected_stale: u64,
    /// Rejected because of wrong device or display.
    pub rejected_wrong_target: u64,
    /// Rejected because the slot was closed, expired or revoked.
    pub rejected_inactive: u64,
    /// Rejected because the slot lacked keyboard/pointer capability.
    pub rejected_no_capability: u64,
    /// Focus handoffs executed.
    pub focus_handoffs: u64,
    /// Focus releases executed (includes releasing on close/revocation).
    pub input_releases: u64,
    /// Stuck-key violations observed by the invariant checker.
    pub stuck_key_violations: u64,
    /// Cross-delivery (wrong target slot) violations.
    pub misdeliveries: u64,
}

/// One managed slot record, kept after close as a tombstone.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotRecord {
    binding: SlotBinding,
    state: SlotState,
}

/// Multi-viewer slot registry with at most one crisp input-focus lease.
#[derive(Debug)]
pub struct ViewerSlotManager {
    max_slots: usize,
    slots: BTreeMap<SlotId, SlotRecord>,
    focus: Option<SlotId>,
    /// Highest epoch observed per slot id, so stale re-open epochs are rejected.
    epoch_high_water: BTreeMap<SlotId, u64>,
    metrics: SlotMetrics,
}

impl ViewerSlotManager {
    pub fn new(max_slots: usize) -> Result<Self, SlotError> {
        if max_slots == 0 {
            return Err(SlotError::InvalidMaxSlots);
        }
        Ok(Self {
            max_slots,
            slots: BTreeMap::new(),
            focus: None,
            epoch_high_water: BTreeMap::new(),
            metrics: SlotMetrics::default(),
        })
    }

    pub fn max_slots(&self) -> usize {
        self.max_slots
    }

    pub fn metrics(&self) -> &SlotMetrics {
        &self.metrics
    }

    pub fn focus_owner(&self) -> Option<SlotId> {
        self.focus
    }

    pub fn active_count(&self) -> usize {
        self.slots
            .values()
            .filter(|r| r.state == SlotState::Active)
            .count()
    }

    /// Returns the binding of an active slot, if any.
    pub fn binding(&self, slot_id: SlotId) -> Option<&SlotBinding> {
        self.slots
            .get(&slot_id)
            .filter(|r| r.state == SlotState::Active)
            .map(|r| &r.binding)
    }

    /// Returns active slot ids ordered by id.
    pub fn active_slots(&self) -> Vec<SlotId> {
        self.slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Returns the close reason for a slot, or `None` if active/unknown.
    pub fn close_reason(&self, slot_id: SlotId) -> Option<SlotCloseReason> {
        match self.slots.get(&slot_id).map(|r| r.state) {
            Some(SlotState::Closed(reason)) => Some(reason),
            _ => None,
        }
    }

    /// Open a new slot. Rejects duplicate active ids, capacity overflow, empty capabilities,
    /// non-monotonic epochs for a reused slot id, and slots whose lease is already expired
    /// at `now`.
    pub fn open_slot(&mut self, binding: SlotBinding, now: u64) -> Result<SlotId, SlotError> {
        let id = binding.slot_id;
        if binding.capabilities.is_empty() {
            return Err(SlotError::EmptyCapabilities);
        }
        if let Some(record) = self.slots.get(&id) {
            if record.state == SlotState::Active {
                return Err(SlotError::DuplicateSlot(id));
            }
        }
        if let Some(&high) = self.epoch_high_water.get(&id) {
            if binding.epoch <= high {
                return Err(SlotError::StaleEpoch(id, high));
            }
        }
        if now >= binding.lease_expiry {
            return Err(SlotError::SlotExpired(id));
        }
        // Reap expired active slots to free capacity before deciding the cap is hit.
        let _ = self.reap_expired(now);
        if self.active_count() >= self.max_slots {
            return Err(SlotError::CapacityReached(self.max_slots));
        }
        self.epoch_high_water.insert(id, binding.epoch);
        self.slots.insert(
            id,
            SlotRecord {
                binding,
                state: SlotState::Active,
            },
        );
        Ok(id)
    }

    /// Renew a slot lease (must be active and its binding unchanged).
    pub fn renew_lease(
        &mut self,
        slot_id: SlotId,
        lease_expiry: LeaseExpiry,
        now: u64,
    ) -> Result<(), SlotError> {
        let record = self
            .slots
            .get_mut(&slot_id)
            .ok_or(SlotError::SlotNotFound(slot_id))?;
        match record.state {
            SlotState::Closed(_) => return Err(SlotError::SlotClosed(slot_id)),
            SlotState::Active => {}
        }
        if now >= record.binding.lease_expiry {
            let _ = self.close_slot(slot_id, SlotCloseReason::LeaseExpired, now);
            return Err(SlotError::SlotExpired(slot_id));
        }
        record.binding.lease_expiry = lease_expiry;
        Ok(())
    }

    /// Reap all active slots whose lease expired at `now`, emitting the ordered actions.
    pub fn reap_expired(&mut self, now: u64) -> Vec<SlotAction> {
        let expired: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active && now >= r.binding.lease_expiry)
            .map(|(id, _)| *id)
            .collect();
        let mut actions = Vec::new();
        for id in expired {
            self.close_into(id, SlotCloseReason::LeaseExpired, &mut actions);
        }
        actions
    }

    /// Close one slot (local close, disconnect, capability reduction, etc.). Only that slot
    /// is affected; if it held focus, input is released first and focus clears.
    pub fn close_slot(
        &mut self,
        slot_id: SlotId,
        reason: SlotCloseReason,
        now: u64,
    ) -> Vec<SlotAction> {
        // Expired-but-not-yet-reaped slots still report lease expiry semantics to callers
        // through `reap_expired`; explicit close keeps the caller's reason.
        let _ = now;
        let mut actions = Vec::new();
        self.close_into(slot_id, reason, &mut actions);
        actions
    }

    fn close_into(
        &mut self,
        slot_id: SlotId,
        reason: SlotCloseReason,
        actions: &mut Vec<SlotAction>,
    ) {
        let Some(record) = self.slots.get_mut(&slot_id) else {
            return;
        };
        if record.state != SlotState::Active {
            return;
        }
        record.state = SlotState::Closed(reason);
        let binding = record.binding.clone();
        if self.focus == Some(slot_id) {
            // Release keys/mouse before clearing focus.
            actions.push(SlotAction::ReleaseInput { slot_id });
            actions.push(SlotAction::FocusChanged {
                from: Some(slot_id),
                to: None,
            });
            self.focus = None;
            self.metrics.input_releases += 1;
        }
        actions.push(SlotAction::SlotClosed {
            slot_id,
            device_id: binding.device_id,
            peer_id: binding.peer_id,
            reason,
        });
    }

    /// Grant or reduce capabilities on one slot. Reducing below any input capability while
    /// the slot holds focus releases its keys and clears focus; other slots untouched.
    pub fn reduce_capabilities(
        &mut self,
        slot_id: SlotId,
        capabilities: SlotCapabilities,
    ) -> Result<Vec<SlotAction>, SlotError> {
        let record = self
            .slots
            .get_mut(&slot_id)
            .ok_or(SlotError::SlotNotFound(slot_id))?;
        match record.state {
            SlotState::Closed(reason) => {
                let _ = reason;
                return Err(SlotError::SlotClosed(slot_id));
            }
            SlotState::Active => {}
        }
        record.binding.capabilities = capabilities;
        let mut actions = Vec::new();
        if capabilities.is_empty() {
            self.close_into(slot_id, SlotCloseReason::CapabilityReduced, &mut actions);
            return Ok(actions);
        }
        if !capabilities.has_input() && self.focus == Some(slot_id) {
            actions.push(SlotAction::ReleaseInput { slot_id });
            actions.push(SlotAction::FocusChanged {
                from: Some(slot_id),
                to: None,
            });
            self.focus = None;
            self.metrics.input_releases += 1;
        }
        Ok(actions)
    }

    /// Device-level revocation: close every active slot bound to `device_id` and release
    /// input first if any of them held focus. Unrelated devices are untouched.
    pub fn revoke_device(&mut self, device_id: &str) -> Vec<SlotAction> {
        let affected: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active && r.binding.device_id == device_id)
            .map(|(id, _)| *id)
            .collect();
        let mut actions = Vec::new();
        for id in affected {
            self.close_into(id, SlotCloseReason::RevokedByDevice, &mut actions);
        }
        actions
    }

    /// Peer-level revocation: close every active slot bound to `peer_id`.
    pub fn revoke_peer(&mut self, peer_id: &str) -> Vec<SlotAction> {
        let affected: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active && r.binding.peer_id == peer_id)
            .map(|(id, _)| *id)
            .collect();
        let mut actions = Vec::new();
        for id in affected {
            self.close_into(id, SlotCloseReason::RevokedByPeer, &mut actions);
        }
        actions
    }

    /// Request focus handoff to `target_slot_id`.
    ///
    /// Emits, in exact order:
    /// - if another slot holds focus: `ReleaseInput(old)` then `FocusChanged{old -> target}`
    /// - if target was not focused: `ActivateFocus(target)`
    ///
    /// Re-focusing the same slot is a no-op (`Ok(vec![])`).
    pub fn request_focus(
        &mut self,
        target_slot_id: SlotId,
        now: u64,
    ) -> Result<Vec<SlotAction>, SlotError> {
        let target = self
            .slots
            .get(&target_slot_id)
            .ok_or(SlotError::SlotNotFound(target_slot_id))?;
        match target.state {
            SlotState::Closed(_) => return Err(SlotError::SlotClosed(target_slot_id)),
            SlotState::Active => {}
        }
        if now >= target.binding.lease_expiry {
            let _ = self.close_slot(target_slot_id, SlotCloseReason::LeaseExpired, now);
            return Err(SlotError::SlotExpired(target_slot_id));
        }
        if !target.binding.capabilities.has_input() {
            return Err(SlotError::NoInputCapability(target_slot_id));
        }
        if self.focus == Some(target_slot_id) {
            return Ok(Vec::new());
        }

        let mut actions = Vec::new();
        let old = self.focus;
        if let Some(old_id) = old {
            actions.push(SlotAction::ReleaseInput { slot_id: old_id });
            self.metrics.input_releases += 1;
            actions.push(SlotAction::FocusChanged {
                from: Some(old_id),
                to: Some(target_slot_id),
            });
        } else {
            actions.push(SlotAction::FocusChanged {
                from: None,
                to: Some(target_slot_id),
            });
        }
        self.focus = Some(target_slot_id);
        self.metrics.focus_handoffs += 1;
        actions.push(SlotAction::ActivateFocus {
            slot_id: target_slot_id,
        });
        Ok(actions)
    }

    /// Clear the current focus (if any), emitting `ReleaseInput` then `FocusChanged{..->None}`.
    pub fn clear_focus(&mut self) -> Vec<SlotAction> {
        let Some(old_id) = self.focus.take() else {
            return Vec::new();
        };
        self.metrics.input_releases += 1;
        vec![
            SlotAction::ReleaseInput { slot_id: old_id },
            SlotAction::FocusChanged {
                from: Some(old_id),
                to: None,
            },
        ]
    }

    /// Validate and route an input frame. Increments rejection counters and returns a decision.
    pub fn route_input(&mut self, key: &InputRouteKey, now: u64) -> InputRouteDecision {
        let reject = |this: &mut Self, reason: InputRejectReason| {
            this.metrics.input_rejected += 1;
            match reason {
                InputRejectReason::NotFocused => this.metrics.rejected_non_focus += 1,
                InputRejectReason::StaleEpoch | InputRejectReason::StaleGeneration => {
                    this.metrics.rejected_stale += 1
                }
                InputRejectReason::DeviceMismatch | InputRejectReason::DisplayMismatch => {
                    this.metrics.rejected_wrong_target += 1
                }
                InputRejectReason::UnknownSlot
                | InputRejectReason::SlotClosed
                | InputRejectReason::SlotExpired
                | InputRejectReason::Revoked => this.metrics.rejected_inactive += 1,
                InputRejectReason::MissingInputCapability => {
                    this.metrics.rejected_no_capability += 1
                }
            }
            InputRouteDecision::Reject {
                slot_id: key.slot_id,
                reason,
            }
        };

        let Some(record) = self.slots.get(&key.slot_id) else {
            return reject(self, InputRejectReason::UnknownSlot);
        };
        match record.state {
            SlotState::Closed(reason) => {
                let mapped = match reason {
                    SlotCloseReason::RevokedByDevice | SlotCloseReason::RevokedByPeer => {
                        InputRejectReason::Revoked
                    }
                    SlotCloseReason::LeaseExpired => InputRejectReason::SlotExpired,
                    _ => InputRejectReason::SlotClosed,
                };
                return reject(self, mapped);
            }
            SlotState::Active => {}
        }
        if now >= record.binding.lease_expiry {
            let _ = self.close_slot(key.slot_id, SlotCloseReason::LeaseExpired, now);
            return reject(self, InputRejectReason::SlotExpired);
        }
        if self.focus != Some(key.slot_id) {
            return reject(self, InputRejectReason::NotFocused);
        }
        let b = &record.binding;
        if b.device_id != key.device_id {
            return reject(self, InputRejectReason::DeviceMismatch);
        }
        if b.display_uid != key.display_uid {
            return reject(self, InputRejectReason::DisplayMismatch);
        }
        if b.epoch != key.epoch || key.epoch < b.epoch {
            return reject(self, InputRejectReason::StaleEpoch);
        }
        if key.display_generation != b.display_generation {
            return reject(self, InputRejectReason::StaleGeneration);
        }
        if !b.capabilities.has_input() {
            return reject(self, InputRejectReason::MissingInputCapability);
        }
        self.metrics.input_allowed += 1;
        InputRouteDecision::Allow {
            slot_id: key.slot_id,
        }
    }

    /// Records a detected stuck-key violation (for invariant audits).
    pub fn note_stuck_key_violation(&mut self) {
        self.metrics.stuck_key_violations += 1;
    }

    /// Records a detected cross-delivery violation (for invariant audits).
    pub fn note_misdelivery(&mut self) {
        self.metrics.misdeliveries += 1;
    }
}

/// Applies emitted actions to a simulated focus state and checks ordering invariants:
/// keys are released before focus changes, and at most one slot is activated at a time.
#[derive(Debug, Default)]
pub struct FocusActionAudit {
    pub focused: Option<SlotId>,
    pub keys_held: BTreeMap<SlotId, bool>,
    pub stuck_key_violations: u64,
    pub misdeliveries: u64,
}

impl FocusActionAudit {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply one action; returns `false` if an invariant was violated.
    pub fn apply(&mut self, action: &SlotAction) -> bool {
        match action {
            SlotAction::ReleaseInput { slot_id } => {
                self.keys_held.remove(slot_id);
                true
            }
            SlotAction::FocusChanged { from: _, to } => {
                // Any slot still holding keys other than `to` is a stuck-key violation.
                for &held in self.keys_held.keys() {
                    if Some(held) != *to {
                        self.stuck_key_violations += 1;
                    }
                }
                self.focused = *to;
                true
            }
            SlotAction::ActivateFocus { slot_id } => {
                if self.focused != Some(*slot_id) {
                    self.misdeliveries += 1;
                    return false;
                }
                self.keys_held.insert(*slot_id, true);
                true
            }
            SlotAction::SlotClosed { slot_id, .. } => {
                self.keys_held.remove(slot_id);
                if self.focused == Some(*slot_id) {
                    self.stuck_key_violations += 1;
                }
                true
            }
        }
    }

    pub fn apply_all(&mut self, actions: &[SlotAction]) -> bool {
        let mut ok = true;
        for action in actions {
            ok &= self.apply(action);
        }
        ok
    }
}
