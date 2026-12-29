//! Multi-viewer slot leases, single input-focus handoff, and device-level revocation.
//!
//! Pure local state machine with no network or platform I/O. Focus handoff emits a
//! deterministic action sequence:
//! `ReleaseInput(old_slot)` -> `FocusChanged` -> `ActivateFocus(new_slot)`,
//! so the previous slot always drops its keyboard/mouse state before the new slot may send
//! input. Every input route is validated against the slot binding
//! `(slot_id, device_id, display_uid, epoch, display_generation)` plus focus state, lease
//! validity, revocation state and granted input capabilities.
//!
//! Lazy expiration triggered inside `open_slot`, `renew_lease`, `request_focus` or
//! `route_input` never drops side effects: actions are queued in `pending_actions` and
//! surfaced first by the next action-returning call or `drain_actions`.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

/// Stable identifier for one viewer slot.
pub type SlotId = u64;

/// Monotonic lease deadline in caller-supplied ticks (same clock unit as `now`).
/// A slot is expired once `now >= lease_expiry`.
pub type LeaseExpiry = u64;

/// Hard cap applied to negotiated `MultiSlotV2` concurrency.
pub const MAX_MULTI_SLOTS: u16 = 16;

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

    /// True when every bit in `self` is also present in `current` (no privilege escalation).
    pub const fn is_subset_of(self, current: Self) -> bool {
        (self.0 & !current.0) == 0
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

/// Immutable binding for one viewer slot. `peer_id` and `device_id` are stored normalized
/// (`trim().to_ascii_lowercase()`), matching `peer_acl`.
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
    #[error("capability reduction may not add grant bits")]
    CapabilityEscalationDenied,
    #[error("lease expiry must be strictly after now")]
    InvalidLeaseExpiry,
    #[error("device is revoked")]
    DeviceRevoked,
    #[error("peer is revoked")]
    PeerRevoked,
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

/// Negotiate slot mode. `MultiSlotV2` requires both sides and a non-zero slot count; a zero
/// offer or any legacy side degrades safely to `LegacySingleSlot` with an effective limit
/// of 1 slot (zero cross-control). Multi-slot limits are clamped to [`MAX_MULTI_SLOTS`].
pub fn negotiate_slot_capabilities(
    local: SlotCapabilityOffer,
    remote: SlotCapabilityOffer,
) -> SlotNegotiation {
    match (local.mode, remote.mode) {
        (SlotCapabilityMode::MultiSlotV2, SlotCapabilityMode::MultiSlotV2)
            if local.max_slots > 0 && remote.max_slots > 0 =>
        {
            SlotNegotiation {
                mode: SlotCapabilityMode::MultiSlotV2,
                effective_max_slots: local.max_slots.min(remote.max_slots).min(MAX_MULTI_SLOTS),
            }
        }
        _ => SlotNegotiation {
            mode: SlotCapabilityMode::LegacySingleSlot,
            effective_max_slots: 1,
        },
    }
}

/// Which input capability a frame requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Keyboard,
    Pointer,
}

impl InputKind {
    pub const fn required(self) -> SlotCapabilities {
        match self {
            Self::Keyboard => SlotCapabilities::INPUT_KEYBOARD,
            Self::Pointer => SlotCapabilities::INPUT_POINTER,
        }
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
    /// Rejected because the slot lacked the required keyboard or pointer capability.
    pub rejected_no_capability: u64,
    /// Real slot-to-slot focus handoffs executed (initial `None -> Some` focus is not counted).
    pub focus_handoffs: u64,
    /// `ReleaseInput` actions emitted (returned or queued), never dropped.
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

/// Normalize an identifier for binding and revocation matching (same rule as `peer_acl`).
fn normalize_id(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// Multi-viewer slot registry with at most one crisp input-focus lease.
#[derive(Debug)]
pub struct ViewerSlotManager {
    max_slots: usize,
    slots: BTreeMap<SlotId, SlotRecord>,
    focus: Option<SlotId>,
    /// Highest epoch observed per slot id, so stale re-open epochs are rejected.
    epoch_high_water: BTreeMap<SlotId, u64>,
    /// Monotonic clock guard: ticks never move backwards.
    last_now: u64,
    /// Lazily produced actions not yet surfaced to the caller.
    pending_actions: Vec<SlotAction>,
    /// Normalized device ids denied for slot creation until explicitly re-authorized.
    revoked_devices: BTreeSet<String>,
    /// Normalized peer ids denied for slot creation until explicitly re-authorized.
    revoked_peers: BTreeSet<String>,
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
            last_now: 0,
            pending_actions: Vec::new(),
            revoked_devices: BTreeSet::new(),
            revoked_peers: BTreeSet::new(),
            metrics: SlotMetrics::default(),
        })
    }

    fn effective_now(&mut self, now: u64) -> u64 {
        self.last_now = self.last_now.max(now);
        self.last_now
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

    /// Number of lazily emitted actions awaiting delivery.
    pub fn pending_action_count(&self) -> usize {
        self.pending_actions.len()
    }

    /// Take all queued lazy actions in emission order.
    pub fn drain_actions(&mut self) -> Vec<SlotAction> {
        std::mem::take(&mut self.pending_actions)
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

    pub fn is_device_revoked(&self, device_id: &str) -> bool {
        self.revoked_devices.contains(&normalize_id(device_id))
    }

    pub fn is_peer_revoked(&self, peer_id: &str) -> bool {
        self.revoked_peers.contains(&normalize_id(peer_id))
    }

    /// Explicitly lift a device revocation so new slots may open for it again.
    pub fn clear_device_revocation(&mut self, device_id: &str) -> bool {
        self.revoked_devices.remove(&normalize_id(device_id))
    }

    /// Explicitly lift a peer revocation so new slots may open for it again.
    pub fn clear_peer_revocation(&mut self, peer_id: &str) -> bool {
        self.revoked_peers.remove(&normalize_id(peer_id))
    }

    /// Open a new slot. Normalizes `peer_id`/`device_id`, reaps expired slots first, then
    /// rejects revoked peers/devices, empty capabilities, duplicate active ids, stale epochs,
    /// already-expired leases, and capacity overflow.
    pub fn open_slot(&mut self, mut binding: SlotBinding, now: u64) -> Result<SlotId, SlotError> {
        let now = self.effective_now(now);
        binding.peer_id = normalize_id(&binding.peer_id);
        binding.device_id = normalize_id(&binding.device_id);

        // Lazy expiry runs before duplicate check so an expired slot can be reopened.
        // Queued actions stay in `pending_actions` for the next drain.
        self.reap_into_pending(now);
        let id = binding.slot_id;
        let result = (|| -> Result<SlotId, SlotError> {
            if self.revoked_peers.contains(&binding.peer_id) {
                return Err(SlotError::PeerRevoked);
            }
            if self.revoked_devices.contains(&binding.device_id) {
                return Err(SlotError::DeviceRevoked);
            }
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
            if self.active_count() >= self.max_slots {
                return Err(SlotError::CapacityReached(self.max_slots));
            }
            Ok(id)
        })();
        result?;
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

    /// Renew a slot lease. Rejects non-future expiries (`new_lease_expiry <= now`) and
    /// lazily expires already-expired slots into `pending_actions`.
    pub fn renew_lease(
        &mut self,
        slot_id: SlotId,
        lease_expiry: LeaseExpiry,
        now: u64,
    ) -> Result<(), SlotError> {
        let now = self.effective_now(now);
        let current_expiry = {
            let record = self
                .slots
                .get(&slot_id)
                .ok_or(SlotError::SlotNotFound(slot_id))?;
            match record.state {
                SlotState::Closed(_) => return Err(SlotError::SlotClosed(slot_id)),
                SlotState::Active => record.binding.lease_expiry,
            }
        };
        if now >= current_expiry {
            self.lazy_expire_slot(slot_id);
            return Err(SlotError::SlotExpired(slot_id));
        }
        if lease_expiry <= now {
            return Err(SlotError::InvalidLeaseExpiry);
        }
        if let Some(record) = self.slots.get_mut(&slot_id) {
            record.binding.lease_expiry = lease_expiry;
        }
        Ok(())
    }

    /// Reap all active slots whose lease expired at `now` and return the ordered actions.
    pub fn reap_expired(&mut self, now: u64) -> Vec<SlotAction> {
        let now = self.effective_now(now);
        let mut actions = self.drain_actions();
        self.reap_expired_into(now, &mut actions);
        actions
    }

    fn reap_expired_into(&mut self, now: u64, actions: &mut Vec<SlotAction>) {
        let expired: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active && now >= r.binding.lease_expiry)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.close_into(id, SlotCloseReason::LeaseExpired, actions);
        }
    }

    /// Close all expired active slots, queueing their actions in `pending_actions`.
    fn reap_into_pending(&mut self, now: u64) {
        let mut actions = Vec::new();
        self.reap_expired_into(now, &mut actions);
        self.pending_actions.extend(actions);
    }

    /// Lazily expire one slot, queueing its actions in `pending_actions`.
    fn lazy_expire_slot(&mut self, slot_id: SlotId) {
        let mut actions = Vec::new();
        self.close_into(slot_id, SlotCloseReason::LeaseExpired, &mut actions);
        self.pending_actions.extend(actions);
    }

    /// Close one slot (local close, disconnect, capability reduction, etc.). Only that slot
    /// is affected; if it held focus, input is released first and focus clears.
    pub fn close_slot(
        &mut self,
        slot_id: SlotId,
        reason: SlotCloseReason,
        now: u64,
    ) -> Vec<SlotAction> {
        let _ = self.effective_now(now);
        let mut actions = self.drain_actions();
        // Expired-but-not-yet-reaped slots still close with the caller's explicit reason
        // here; callers wanting lease-expiry semantics use `reap_expired`.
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

    /// Strictly narrow capabilities on one slot. Rejects escalation (any bit outside the
    /// current grant). Lazily expires an expired slot and returns `SlotExpired`. An empty
    /// subset closes the slot; dropping input capability releases its keys and clears focus.
    pub fn reduce_capabilities(
        &mut self,
        slot_id: SlotId,
        capabilities: SlotCapabilities,
        now: u64,
    ) -> Result<Vec<SlotAction>, SlotError> {
        let now = self.effective_now(now);
        let current = {
            let record = self
                .slots
                .get(&slot_id)
                .ok_or(SlotError::SlotNotFound(slot_id))?;
            match record.state {
                SlotState::Closed(_) => return Err(SlotError::SlotClosed(slot_id)),
                SlotState::Active => record.binding.capabilities,
            }
        };
        let expiry = self.slots[&slot_id].binding.lease_expiry;
        if now >= expiry {
            self.lazy_expire_slot(slot_id);
            return Err(SlotError::SlotExpired(slot_id));
        }
        if !capabilities.is_subset_of(current) {
            return Err(SlotError::CapabilityEscalationDenied);
        }
        let mut actions = self.drain_actions();
        if let Some(record) = self.slots.get_mut(&slot_id) {
            record.binding.capabilities = capabilities;
        }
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

    /// Device-level revocation: normalize the id, add it to the denylist, close every active
    /// slot bound to it and release input first if one held focus. Unrelated devices untouched.
    pub fn revoke_device(&mut self, device_id: &str) -> Vec<SlotAction> {
        let key = normalize_id(device_id);
        if !key.is_empty() {
            self.revoked_devices.insert(key.clone());
        }
        let affected: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active && r.binding.device_id == key)
            .map(|(id, _)| *id)
            .collect();
        let mut actions = self.drain_actions();
        for id in affected {
            self.close_into(id, SlotCloseReason::RevokedByDevice, &mut actions);
        }
        actions
    }

    /// Peer-level revocation: normalize the id, add it to the denylist, close every active
    /// slot bound to it.
    pub fn revoke_peer(&mut self, peer_id: &str) -> Vec<SlotAction> {
        let key = normalize_id(peer_id);
        if !key.is_empty() {
            self.revoked_peers.insert(key.clone());
        }
        let affected: Vec<SlotId> = self
            .slots
            .iter()
            .filter(|(_, r)| r.state == SlotState::Active && r.binding.peer_id == key)
            .map(|(id, _)| *id)
            .collect();
        let mut actions = self.drain_actions();
        for id in affected {
            self.close_into(id, SlotCloseReason::RevokedByPeer, &mut actions);
        }
        actions
    }

    /// Request focus handoff to `target_slot_id`.
    ///
    /// Emits, in exact order:
    /// - any queued lazy actions first (`ReleaseInput(old)` -> `FocusChanged(old -> None)` ->
    ///   `SlotClosed(old)`), then
    /// - if another slot holds focus: `ReleaseInput(old)` then `FocusChanged{old -> target}`
    /// - `ActivateFocus(target)`
    ///
    /// Re-focusing the same slot returns only queued lazy actions (or empty).
    pub fn request_focus(
        &mut self,
        target_slot_id: SlotId,
        now: u64,
    ) -> Result<Vec<SlotAction>, SlotError> {
        let now = self.effective_now(now);
        let expired = {
            let target = self
                .slots
                .get(&target_slot_id)
                .ok_or(SlotError::SlotNotFound(target_slot_id))?;
            match target.state {
                SlotState::Closed(_) => return Err(SlotError::SlotClosed(target_slot_id)),
                SlotState::Active => now >= target.binding.lease_expiry,
            }
        };
        if expired {
            self.lazy_expire_slot(target_slot_id);
            return Err(SlotError::SlotExpired(target_slot_id));
        }
        // Reap any other expired slot first so a focus-holding expired slot always
        // surfaces its `ReleaseInput` before the new focus is activated.
        self.reap_into_pending(now);
        if !self.slots[&target_slot_id].binding.capabilities.has_input() {
            return Err(SlotError::NoInputCapability(target_slot_id));
        }
        let mut actions = self.drain_actions();
        if self.focus == Some(target_slot_id) {
            return Ok(actions);
        }

        let old = self.focus;
        if let Some(old_id) = old {
            actions.push(SlotAction::ReleaseInput { slot_id: old_id });
            self.metrics.input_releases += 1;
            actions.push(SlotAction::FocusChanged {
                from: Some(old_id),
                to: Some(target_slot_id),
            });
            self.metrics.focus_handoffs += 1;
        } else {
            actions.push(SlotAction::FocusChanged {
                from: None,
                to: Some(target_slot_id),
            });
        }
        self.focus = Some(target_slot_id);
        actions.push(SlotAction::ActivateFocus {
            slot_id: target_slot_id,
        });
        Ok(actions)
    }

    /// Clear the current focus (if any), emitting queued lazy actions first, then
    /// `ReleaseInput` and `FocusChanged{..->None}`.
    pub fn clear_focus(&mut self) -> Vec<SlotAction> {
        let mut actions = self.drain_actions();
        let Some(old_id) = self.focus.take() else {
            return actions;
        };
        self.metrics.input_releases += 1;
        actions.push(SlotAction::ReleaseInput { slot_id: old_id });
        actions.push(SlotAction::FocusChanged {
            from: Some(old_id),
            to: None,
        });
        actions
    }

    /// Validate and route an input frame. Increments rejection counters and returns a decision.
    /// Lazily expired slots are closed and their `ReleaseInput` actions queued in
    /// `pending_actions`.
    pub fn route_input(&mut self, key: &InputRouteKey, now: u64) -> InputRouteDecision {
        let decision = self.route_input_precheck(key, now);
        match decision {
            Ok(()) => {
                let has_input = self
                    .slots
                    .get(&key.slot_id)
                    .map(|r| r.binding.capabilities.has_input())
                    .unwrap_or(false);
                if !has_input {
                    self.metrics.input_rejected += 1;
                    self.metrics.rejected_no_capability += 1;
                    return InputRouteDecision::Reject {
                        slot_id: key.slot_id,
                        reason: InputRejectReason::MissingInputCapability,
                    };
                }
                self.metrics.input_allowed += 1;
                InputRouteDecision::Allow {
                    slot_id: key.slot_id,
                }
            }
            Err(reason) => InputRouteDecision::Reject {
                slot_id: key.slot_id,
                reason,
            },
        }
    }
    /// Route an input frame requiring a specific `kind` (keyboard or pointer capability).
    /// Shares validation semantics with [`route_input`] but enforces the exact capability bit.
    pub fn route_input_kind(
        &mut self,
        key: &InputRouteKey,
        kind: InputKind,
        now: u64,
    ) -> InputRouteDecision {
        // Validate everything except capability through the shared path, then check the kind.
        // A rejected frame already consumed its rejection counter there.
        let decision = self.route_input_precheck(key, now);
        match decision {
            Ok(()) => {
                let has_kind = self
                    .slots
                    .get(&key.slot_id)
                    .map(|r| r.binding.capabilities.contains(kind.required()))
                    .unwrap_or(false);
                if !has_kind {
                    self.metrics.input_rejected += 1;
                    self.metrics.rejected_no_capability += 1;
                    return InputRouteDecision::Reject {
                        slot_id: key.slot_id,
                        reason: InputRejectReason::MissingInputCapability,
                    };
                }
                self.metrics.input_allowed += 1;
                InputRouteDecision::Allow {
                    slot_id: key.slot_id,
                }
            }
            Err(reason) => InputRouteDecision::Reject {
                slot_id: key.slot_id,
                reason,
            },
        }
    }

    /// Shared structural validation for `route_input` / `route_input_kind`: performs expiry,
    /// focus, binding epoch/generation/display/device checks and counts rejections. Does not
    /// check capability bits or count acceptance.
    fn route_input_precheck(
        &mut self,
        key: &InputRouteKey,
        now: u64,
    ) -> Result<(), InputRejectReason> {
        let now = self.effective_now(now);
        let reject_count = |this: &mut Self, reason: InputRejectReason| {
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
        };
        let Some(record) = self.slots.get(&key.slot_id) else {
            reject_count(self, InputRejectReason::UnknownSlot);
            return Err(InputRejectReason::UnknownSlot);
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
                reject_count(self, mapped);
                return Err(mapped);
            }
            SlotState::Active => {}
        }
        if now >= record.binding.lease_expiry {
            self.lazy_expire_slot(key.slot_id);
            reject_count(self, InputRejectReason::SlotExpired);
            return Err(InputRejectReason::SlotExpired);
        }
        if self.focus != Some(key.slot_id) {
            reject_count(self, InputRejectReason::NotFocused);
            return Err(InputRejectReason::NotFocused);
        }
        let b = &self.slots[&key.slot_id].binding;
        if b.device_id != normalize_id(&key.device_id) {
            reject_count(self, InputRejectReason::DeviceMismatch);
            return Err(InputRejectReason::DeviceMismatch);
        }
        if b.display_uid != key.display_uid {
            reject_count(self, InputRejectReason::DisplayMismatch);
            return Err(InputRejectReason::DisplayMismatch);
        }
        if key.epoch != b.epoch {
            reject_count(self, InputRejectReason::StaleEpoch);
            return Err(InputRejectReason::StaleEpoch);
        }
        if key.display_generation != b.display_generation {
            reject_count(self, InputRejectReason::StaleGeneration);
            return Err(InputRejectReason::StaleGeneration);
        }
        Ok(())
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
/// keys are released before focus changes, at most one slot is activated at a time, and
/// `FocusChanged.from` matches the previously tracked owner.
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
            SlotAction::FocusChanged { from, to } => {
                let mut ok = true;
                if *from != self.focused {
                    self.misdeliveries += 1;
                    ok = false;
                }
                // Any slot still holding keys other than `to` is a stuck-key violation.
                let stale: Vec<SlotId> = self
                    .keys_held
                    .keys()
                    .copied()
                    .filter(|held| Some(*held) != *to)
                    .collect();
                if !stale.is_empty() {
                    self.stuck_key_violations += stale.len() as u64;
                    for id in stale {
                        self.keys_held.remove(&id);
                    }
                    ok = false;
                }
                self.focused = *to;
                ok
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
                    return false;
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
