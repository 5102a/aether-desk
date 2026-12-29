//! SLOT-01 contract tests: multi-viewer slots, focus lease handoff, revocation isolation,
//! hot-switch stress, and N-1 slot capability negotiation matrix.

use aether_core::viewer_slots::{
    negotiate_slot_capabilities, FocusActionAudit, InputRejectReason, InputRouteDecision,
    InputRouteKey, SlotAction, SlotBinding, SlotCapabilities, SlotCapabilityMode,
    SlotCapabilityOffer, SlotCloseReason, SlotError, SlotId, ViewerSlotManager,
};

fn binding(
    slot_id: SlotId,
    peer_id: &str,
    device_id: &str,
    display_uid: &str,
    epoch: u64,
    display_generation: u64,
    lease_expiry: u64,
) -> SlotBinding {
    SlotBinding {
        slot_id,
        peer_id: peer_id.to_string(),
        device_id: device_id.to_string(),
        display_uid: display_uid.to_string(),
        epoch,
        display_generation,
        lease_expiry,
        capabilities: SlotCapabilities::VIEW_WRITE,
    }
}

fn key(b: &SlotBinding) -> InputRouteKey {
    InputRouteKey {
        slot_id: b.slot_id,
        device_id: b.device_id.clone(),
        display_uid: b.display_uid.clone(),
        epoch: b.epoch,
        display_generation: b.display_generation,
    }
}

fn assert_rejected(decision: InputRouteDecision, slot_id: SlotId, reason: InputRejectReason) {
    assert_eq!(
        decision,
        InputRouteDecision::Reject { slot_id, reason },
        "expected rejection {reason:?} for slot {slot_id}"
    );
}

#[test]
fn scenario1_same_host_two_displays_parallel_with_focus_handoff() {
    let mut mgr = ViewerSlotManager::new(4).expect("manager");
    let a = binding(1, "viewer-a", "host-1", "display-a", 1, 10, 100);
    let b = binding(2, "viewer-b", "host-1", "display-b", 1, 20, 100);
    mgr.open_slot(a.clone(), 0).unwrap();
    mgr.open_slot(b.clone(), 0).unwrap();
    assert_eq!(mgr.active_count(), 2);

    // Focus A, route input to A only.
    let actions = mgr.request_focus(1, 0).unwrap();
    assert_eq!(
        actions,
        vec![
            SlotAction::FocusChanged {
                from: None,
                to: Some(1)
            },
            SlotAction::ActivateFocus { slot_id: 1 },
        ]
    );
    assert!(mgr.route_input(&key(&a), 0).allowed());
    assert_rejected(
        mgr.route_input(&key(&b), 0),
        2,
        InputRejectReason::NotFocused,
    );

    // Hand off A -> B: release A first, then activate B.
    let actions = mgr.request_focus(2, 0).unwrap();
    assert_eq!(
        actions,
        vec![
            SlotAction::ReleaseInput { slot_id: 1 },
            SlotAction::FocusChanged {
                from: Some(1),
                to: Some(2)
            },
            SlotAction::ActivateFocus { slot_id: 2 },
        ]
    );
    assert_eq!(mgr.focus_owner(), Some(2));
    assert_rejected(
        mgr.route_input(&key(&a), 0),
        1,
        InputRejectReason::NotFocused,
    );
    assert!(mgr.route_input(&key(&b), 0).allowed());

    // Hand off B -> A again.
    let actions = mgr.request_focus(1, 0).unwrap();
    assert_eq!(actions[0], SlotAction::ReleaseInput { slot_id: 2 });
    assert_eq!(actions[2], SlotAction::ActivateFocus { slot_id: 1 });
    assert!(mgr.route_input(&key(&a), 0).allowed());
    assert_rejected(
        mgr.route_input(&key(&b), 0),
        2,
        InputRejectReason::NotFocused,
    );
    assert_eq!(mgr.metrics().focus_handoffs, 3);
}

#[test]
fn scenario2_two_hosts_device_revocation_isolation() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    let a = binding(1, "viewer-a", "host-1", "display-1", 1, 1, 100);
    let b = binding(2, "viewer-b", "host-2", "display-2", 1, 1, 100);
    mgr.open_slot(a.clone(), 0).unwrap();
    mgr.open_slot(b.clone(), 0).unwrap();
    mgr.request_focus(2, 0).unwrap();

    // Revoke host-1: only slot 1 closes; slot 2 keeps focus and input works.
    let actions = mgr.revoke_device("host-1");
    assert_eq!(
        actions,
        vec![SlotAction::SlotClosed {
            slot_id: 1,
            device_id: "host-1".to_string(),
            peer_id: "viewer-a".to_string(),
            reason: SlotCloseReason::RevokedByDevice,
        }]
    );
    assert_eq!(mgr.close_reason(1), Some(SlotCloseReason::RevokedByDevice));
    assert_eq!(mgr.active_slots(), vec![2]);
    assert_eq!(mgr.focus_owner(), Some(2));
    assert!(mgr.route_input(&key(&b), 0).allowed());
    assert_rejected(mgr.route_input(&key(&a), 0), 1, InputRejectReason::Revoked);

    // Revoke the focused device host-2: release input before close.
    let actions = mgr.revoke_device("host-2");
    assert_eq!(actions[0], SlotAction::ReleaseInput { slot_id: 2 });
    assert_eq!(
        actions[1],
        SlotAction::FocusChanged {
            from: Some(2),
            to: None
        }
    );
    assert_eq!(mgr.active_count(), 0);
    assert_eq!(mgr.focus_owner(), None);
}

#[test]
fn scenario2_peer_revocation_closes_all_peer_slots() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    mgr.open_slot(binding(1, "peer-x", "host-1", "d1", 1, 1, 100), 0)
        .unwrap();
    mgr.open_slot(binding(2, "peer-x", "host-2", "d2", 1, 1, 100), 0)
        .unwrap();
    mgr.open_slot(binding(3, "peer-y", "host-1", "d3", 1, 1, 100), 0)
        .unwrap();
    mgr.request_focus(1, 0).unwrap();
    let actions = mgr.revoke_peer("peer-x");
    assert!(actions.contains(&SlotAction::ReleaseInput { slot_id: 1 }));
    assert_eq!(mgr.close_reason(1), Some(SlotCloseReason::RevokedByPeer));
    assert_eq!(mgr.close_reason(2), Some(SlotCloseReason::RevokedByPeer));
    assert_eq!(mgr.active_slots(), vec![3]);
    assert_eq!(mgr.focus_owner(), None);
}

#[test]
fn scenario3_two_viewers_compete_for_control() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    let a = binding(1, "viewer-a", "host-1", "display-1", 1, 5, 100);
    let b = binding(2, "viewer-b", "host-1", "display-1", 1, 5, 100);
    mgr.open_slot(a.clone(), 0).unwrap();
    mgr.open_slot(b.clone(), 0).unwrap();

    // A wins focus first.
    mgr.request_focus(1, 0).unwrap();
    assert!(mgr.route_input(&key(&a), 0).allowed());

    // B preempts: release A before activate B.
    let actions = mgr.request_focus(2, 0).unwrap();
    assert_eq!(
        actions,
        vec![
            SlotAction::ReleaseInput { slot_id: 1 },
            SlotAction::FocusChanged {
                from: Some(1),
                to: Some(2)
            },
            SlotAction::ActivateFocus { slot_id: 2 },
        ]
    );

    // Old-epoch and non-focus writes rejected.
    let mut old_epoch = key(&b);
    old_epoch.epoch = 0;
    assert_rejected(
        mgr.route_input(&old_epoch, 0),
        2,
        InputRejectReason::StaleEpoch,
    );
    let mut old_gen = key(&b);
    old_gen.display_generation = 4;
    assert_rejected(
        mgr.route_input(&old_gen, 0),
        2,
        InputRejectReason::StaleGeneration,
    );
    let mut wrong_display = key(&b);
    wrong_display.display_uid = "display-9".to_string();
    assert_rejected(
        mgr.route_input(&wrong_display, 0),
        2,
        InputRejectReason::DisplayMismatch,
    );
    let mut wrong_device = key(&b);
    wrong_device.device_id = "host-9".to_string();
    assert_rejected(
        mgr.route_input(&wrong_device, 0),
        2,
        InputRejectReason::DeviceMismatch,
    );
    assert_rejected(
        mgr.route_input(&key(&a), 0),
        1,
        InputRejectReason::NotFocused,
    );
    assert!(mgr.route_input(&key(&b), 0).allowed());

    // A cannot reopen with a stale epoch after closing.
    mgr.close_slot(1, SlotCloseReason::Disconnected, 0);
    let mut stale_reopen = a;
    stale_reopen.epoch = 1;
    assert_eq!(
        mgr.open_slot(stale_reopen, 0),
        Err(SlotError::StaleEpoch(1, 1))
    );
    let mut fresh = binding(1, "viewer-a", "host-1", "display-1", 2, 6, 100);
    fresh.capabilities = SlotCapabilities::VIEW_WRITE;
    mgr.open_slot(fresh, 0).unwrap();
}

#[test]
fn scenario3_capacity_and_expiry_reclaim() {
    let mut mgr = ViewerSlotManager::new(2).unwrap();
    mgr.open_slot(binding(1, "p1", "d1", "disp1", 1, 1, 10), 0)
        .unwrap();
    mgr.open_slot(binding(2, "p2", "d2", "disp2", 1, 1, 10), 0)
        .unwrap();
    assert_eq!(
        mgr.open_slot(binding(3, "p3", "d3", "disp3", 1, 1, 100), 0),
        Err(SlotError::CapacityReached(2))
    );
    // Expiry reaps both slots and frees capacity.
    let actions = mgr.reap_expired(10);
    assert_eq!(actions.len(), 2);
    assert_eq!(mgr.active_count(), 0);
    mgr.open_slot(binding(3, "p3", "d3", "disp3", 1, 1, 100), 10)
        .unwrap();
    assert_eq!(mgr.active_slots(), vec![3]);
}

#[test]
fn scenario3_capability_reduction_only_affects_target_slot() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    let a = binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 100);
    let b = binding(2, "viewer-b", "host-1", "disp-2", 1, 1, 100);
    let c = binding(3, "viewer-c", "host-2", "disp-3", 1, 1, 100);
    mgr.open_slot(a.clone(), 0).unwrap();
    mgr.open_slot(b.clone(), 0).unwrap();
    mgr.open_slot(c.clone(), 0).unwrap();
    mgr.request_focus(2, 0).unwrap();

    // Reduce slot 2 to view-only: its keys release and focus clears; others still active.
    let actions = mgr.reduce_capabilities(2, SlotCapabilities::VIEW).unwrap();
    assert_eq!(actions[0], SlotAction::ReleaseInput { slot_id: 2 });
    assert_eq!(mgr.focus_owner(), None);
    assert_eq!(mgr.active_count(), 3);
    assert_rejected(
        mgr.route_input(&key(&b), 0),
        2,
        InputRejectReason::NotFocused,
    );
    let actions = mgr.request_focus(1, 0).unwrap();
    assert_eq!(
        actions.last(),
        Some(&SlotAction::ActivateFocus { slot_id: 1 })
    );
    assert!(mgr.route_input(&key(&a), 0).allowed());
    assert!(mgr.binding(3).is_some());
}

#[test]
fn scenario4_hundred_hot_switches_and_twenty_close_restore_cycles() {
    let mut mgr = ViewerSlotManager::new(2).unwrap();
    let initial_a = binding(1, "viewer-a", "host-1", "disp-a", 1, 1, 10_000);
    let initial_b = binding(2, "viewer-b", "host-1", "disp-b", 1, 1, 10_000);
    mgr.open_slot(initial_a.clone(), 0).unwrap();
    mgr.open_slot(initial_b.clone(), 0).unwrap();

    let mut audit = FocusActionAudit::new();
    let mut epoch_a = 1u64;
    let mut epoch_b = 1u64;
    let mut gen_a = 1u64;
    let mut gen_b = 1u64;
    let mut a_binding = initial_a.clone();
    let mut b_binding = initial_b.clone();
    let mut current: SlotId = 1;

    for round in 0..100u64 {
        let next: SlotId = if current == 1 { 2 } else { 1 };
        let target = if next == 1 { &a_binding } else { &b_binding };
        let actions = mgr.request_focus(next, round).unwrap();
        // Release old before activate new using the audit state machine.
        assert!(
            audit.apply_all(&actions),
            "handoff round {round} broke order"
        );
        // Old slot is rejected, new slot accepted.
        assert_rejected(
            mgr.route_input(
                &key(if current == 1 { &a_binding } else { &b_binding }),
                round,
            ),
            current,
            InputRejectReason::NotFocused,
        );
        assert!(mgr.route_input(&key(target), round).allowed());
        // Concurrently a stale epoch on focused slot is rejected.
        let mut stale = key(target);
        stale.epoch = epoch_a.saturating_sub(1).max(1);
        if next == 1 && stale.epoch >= a_binding.epoch {
            stale.epoch = 0;
        }
        if next == 2 && stale.epoch == epoch_b {
            stale.epoch = 0;
        }
        assert!(matches!(
            mgr.route_input(&stale, round),
            InputRouteDecision::Reject { .. }
        ));
        current = next;
        assert_eq!(mgr.focus_owner(), Some(current));
    }

    // 20 independent close/restore cycles on the non-focused slot at each step.
    let mut unrelated_disconnects = 0u64;
    for cycle in 0..20u64 {
        let focused = mgr.focus_owner().expect("focus held");
        let other = if focused == 1 { 2 } else { 1 };
        // Check active non-focused slot can be closed without disturbing focused slot.
        let before_active = mgr.active_count();
        let actions = mgr.close_slot(other, SlotCloseReason::Disconnected, 100 + cycle);
        assert!(actions.contains(&SlotAction::SlotClosed {
            slot_id: other,
            device_id: "host-1".to_string(),
            peer_id: format!("viewer-{}", if other == 1 { "a" } else { "b" }),
            reason: SlotCloseReason::Disconnected,
        }));
        assert_eq!(mgr.active_count(), before_active - 1);
        assert_eq!(mgr.focus_owner(), Some(focused));
        assert!(mgr
            .route_input(
                &key(if focused == 1 { &a_binding } else { &b_binding }),
                100 + cycle
            )
            .allowed());
        if mgr.focus_owner() != Some(focused) {
            unrelated_disconnects += 1;
        }
        // Restore the closed slot with a bumped epoch and generation.
        let restored = if other == 1 {
            epoch_a += 1;
            gen_a += 1;
            a_binding = binding(1, "viewer-a", "host-1", "disp-a", epoch_a, gen_a, 20_000);
            a_binding.clone()
        } else {
            epoch_b += 1;
            gen_b += 1;
            b_binding = binding(2, "viewer-b", "host-1", "disp-b", epoch_b, gen_b, 20_000);
            b_binding.clone()
        };
        mgr.open_slot(restored, 100 + cycle).unwrap();
        // Old generation from the closed slot must remain rejected.
        let mut old_gen_key = InputRouteKey {
            slot_id: other,
            device_id: "host-1".to_string(),
            display_uid: if other == 1 { "disp-a" } else { "disp-b" }.to_string(),
            epoch: if other == 1 { epoch_a - 1 } else { epoch_b - 1 },
            display_generation: if other == 1 { gen_a - 1 } else { gen_b - 1 },
        };
        assert!(!mgr.route_input(&old_gen_key, 100 + cycle).allowed());
        old_gen_key.epoch = if other == 1 { epoch_a } else { epoch_b };
        old_gen_key.display_generation = if other == 1 { gen_a } else { gen_b };
        assert_rejected(
            mgr.route_input(&old_gen_key, 100 + cycle),
            other,
            InputRejectReason::NotFocused,
        );
    }

    let metrics = mgr.metrics();
    assert_eq!(audit.stuck_key_violations, 0, "stuck keys across handoffs");
    assert_eq!(audit.misdeliveries, 0, "focus activated wrong slot");
    assert_eq!(metrics.misdeliveries, 0);
    assert_eq!(metrics.stuck_key_violations, 0);
    assert_eq!(unrelated_disconnects, 0);
    assert_eq!(metrics.focus_handoffs, 100);
    assert_eq!(metrics.rejected_non_focus, 140);
    assert!(metrics.rejected_stale >= 100);
}

#[test]
fn scenario5_n_minus_one_capability_matrix_4_of_4() {
    let n = SlotCapabilityOffer::multi_slot(4);
    let s = SlotCapabilityOffer::LEGACY;

    // N / N -> MultiSlotV2, 4 slots effective.
    let nn = negotiate_slot_capabilities(n, n);
    assert_eq!(nn.mode, SlotCapabilityMode::MultiSlotV2);
    assert_eq!(nn.effective_max_slots, 4);

    // S / N -> legacy single slot.
    let sn = negotiate_slot_capabilities(s, n);
    assert_eq!(sn.mode, SlotCapabilityMode::LegacySingleSlot);
    assert_eq!(sn.effective_max_slots, 1);

    // N / S -> legacy single slot.
    let ns = negotiate_slot_capabilities(n, s);
    assert_eq!(ns.mode, SlotCapabilityMode::LegacySingleSlot);
    assert_eq!(ns.effective_max_slots, 1);

    // S / S -> legacy single slot.
    let ss = negotiate_slot_capabilities(s, s);
    assert_eq!(ss.mode, SlotCapabilityMode::LegacySingleSlot);
    assert_eq!(ss.effective_max_slots, 1);

    // Legacy mode enforces a one-slot cap with zero cross-control.
    let mut legacy = ViewerSlotManager::new(ss.effective_max_slots as usize).unwrap();
    legacy
        .open_slot(
            binding(1, "legacy-viewer", "host-1", "disp-1", 1, 1, 100),
            0,
        )
        .unwrap();
    assert_eq!(
        legacy.open_slot(
            binding(2, "legacy-viewer", "host-1", "disp-2", 1, 1, 100),
            0
        ),
        Err(SlotError::CapacityReached(1))
    );
    legacy.request_focus(1, 0).unwrap();
    assert!(legacy
        .route_input(
            &key(&binding(1, "legacy-viewer", "host-1", "disp-1", 1, 1, 100)),
            0
        )
        .allowed());

    // Min of advertised caps used for N/N with differing maxima.
    let nn_small = negotiate_slot_capabilities(
        SlotCapabilityOffer::multi_slot(2),
        SlotCapabilityOffer::multi_slot(3),
    );
    assert_eq!(nn_small.mode, SlotCapabilityMode::MultiSlotV2);
    assert_eq!(nn_small.effective_max_slots, 2);
}
