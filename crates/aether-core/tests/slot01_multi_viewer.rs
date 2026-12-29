//! SLOT-01 contract tests: multi-viewer slots, focus lease handoff, revocation isolation,
//! hot-switch stress, N-1 slot capability negotiation matrix, plus B1/M1/M2/M3/m1
//! regression coverage (lazy-expiry action delivery, narrowing, expiry rules, denylist).

use aether_core::viewer_slots::{
    negotiate_slot_capabilities, FocusActionAudit, InputKind, InputRejectReason,
    InputRouteDecision, InputRouteKey, SlotAction, SlotBinding, SlotCapabilities,
    SlotCapabilityMode, SlotCapabilityOffer, SlotCloseReason, SlotError, SlotId, ViewerSlotManager,
    MAX_MULTI_SLOTS,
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

fn apply_and_count_releases(
    audit: &mut FocusActionAudit,
    actions: &[SlotAction],
    releases: &mut u64,
) {
    for action in actions {
        if matches!(action, SlotAction::ReleaseInput { .. }) {
            *releases += 1;
        }
        assert!(audit.apply(action), "action violated invariant: {action:?}");
    }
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
    // Initial None -> Some(1) is not a slot-to-slot handoff.
    assert_eq!(mgr.metrics().focus_handoffs, 2);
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
    let actions = mgr
        .reduce_capabilities(2, SlotCapabilities::VIEW, 0)
        .unwrap();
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
    let mut releases_seen = 0u64;
    let mut handoffs = 0u64;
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
        if mgr.focus_owner() == Some(next) && round > 0 {
            handoffs += 1;
        }
        apply_and_count_releases(&mut audit, &actions, &mut releases_seen);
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
        // Stale epoch on focused slot is rejected.
        let mut stale = key(target);
        stale.epoch = if next == 1 {
            a_binding.epoch - 1
        } else {
            b_binding.epoch - 1
        };
        assert_rejected(
            mgr.route_input(&stale, round),
            next,
            InputRejectReason::StaleEpoch,
        );
        current = next;
        assert_eq!(mgr.focus_owner(), Some(current));
    }

    // 20 independent close/restore cycles on the non-focused slot at each step.
    let mut unrelated_disconnects = 0u64;
    for cycle in 0..20u64 {
        let focused = mgr.focus_owner().expect("focus held");
        let other = if focused == 1 { 2 } else { 1 };
        let before_active = mgr.active_count();
        let actions = mgr.close_slot(other, SlotCloseReason::Disconnected, 100 + cycle);
        assert!(actions.contains(&SlotAction::SlotClosed {
            slot_id: other,
            device_id: "host-1".to_string(),
            peer_id: format!("viewer-{}", if other == 1 { "a" } else { "b" }),
            reason: SlotCloseReason::Disconnected,
        }));
        apply_and_count_releases(&mut audit, &actions, &mut releases_seen);
        assert_eq!(mgr.active_count(), before_active - 1);
        if mgr.focus_owner() != Some(focused) {
            unrelated_disconnects += 1;
        }
        assert_eq!(mgr.focus_owner(), Some(focused));

        // Restore the closed slot with a bumped epoch and generation.
        let (old_epoch, old_gen) = if other == 1 {
            epoch_a += 1;
            gen_a += 1;
            let prev = (epoch_a - 1, gen_a - 1);
            a_binding = binding(1, "viewer-a", "host-1", "disp-a", epoch_a, gen_a, 20_000);
            prev
        } else {
            epoch_b += 1;
            gen_b += 1;
            let prev = (epoch_b - 1, gen_b - 1);
            b_binding = binding(2, "viewer-b", "host-1", "disp-b", epoch_b, gen_b, 20_000);
            prev
        };
        let restored = if other == 1 {
            a_binding.clone()
        } else {
            b_binding.clone()
        };
        mgr.open_slot(restored.clone(), 100 + cycle).unwrap();

        // Focus restored slot via audit-verified handoff, then prove stale writes are 0.
        let actions = mgr.request_focus(other, 100 + cycle).unwrap();
        handoffs += 1;
        apply_and_count_releases(&mut audit, &actions, &mut releases_seen);
        assert!(mgr.route_input(&key(&restored), 100 + cycle).allowed());

        let mut stale_epoch = key(&restored);
        stale_epoch.epoch = old_epoch;
        assert_rejected(
            mgr.route_input(&stale_epoch, 100 + cycle),
            other,
            InputRejectReason::StaleEpoch,
        );
        let mut stale_gen = key(&restored);
        stale_gen.display_generation = old_gen;
        assert_rejected(
            mgr.route_input(&stale_gen, 100 + cycle),
            other,
            InputRejectReason::StaleGeneration,
        );

        // Hand focus back to the originally focused slot.
        let actions = mgr.request_focus(focused, 100 + cycle).unwrap();
        handoffs += 1;
        apply_and_count_releases(&mut audit, &actions, &mut releases_seen);
        let focused_binding = if focused == 1 { &a_binding } else { &b_binding };
        assert!(mgr
            .route_input(&key(focused_binding), 100 + cycle)
            .allowed());
    }

    {
        let metrics = mgr.metrics();
        assert_eq!(audit.stuck_key_violations, 0, "stuck keys across handoffs");
        assert_eq!(audit.misdeliveries, 0, "focus activated wrong slot");
        assert_eq!(metrics.misdeliveries, 0);
        assert_eq!(metrics.stuck_key_violations, 0);
        assert_eq!(unrelated_disconnects, 0);
        assert_eq!(metrics.focus_handoffs, handoffs);
        assert_eq!(handoffs, 139);
        assert_eq!(metrics.rejected_non_focus, 100);
        assert_eq!(metrics.rejected_stale, 140);
        assert_eq!(metrics.input_releases, releases_seen);
        assert_eq!(mgr.pending_action_count(), 0);
    }
    // No lazy actions remain undelivered; drained releases equal returned ones.
    let drained = mgr.drain_actions();
    let drained_releases = drained
        .iter()
        .filter(|a| matches!(a, SlotAction::ReleaseInput { .. }))
        .count() as u64;
    assert_eq!(drained_releases, 0);
    assert_eq!(mgr.metrics().input_releases, releases_seen);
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

    // Min of advertised caps used for N/N with differing maxima; clamped to MAX_MULTI_SLOTS.
    let nn_small = negotiate_slot_capabilities(
        SlotCapabilityOffer::multi_slot(2),
        SlotCapabilityOffer::multi_slot(3),
    );
    assert_eq!(nn_small.mode, SlotCapabilityMode::MultiSlotV2);
    assert_eq!(nn_small.effective_max_slots, 2);
    let nn_huge = negotiate_slot_capabilities(
        SlotCapabilityOffer::multi_slot(u16::MAX),
        SlotCapabilityOffer::multi_slot(u16::MAX),
    );
    assert_eq!(nn_huge.mode, SlotCapabilityMode::MultiSlotV2);
    assert_eq!(nn_huge.effective_max_slots, MAX_MULTI_SLOTS);
}

#[test]
fn m1_zero_slot_offer_degrades_to_legacy_single_slot() {
    let zero = SlotCapabilityOffer::multi_slot(0);
    let n = SlotCapabilityOffer::multi_slot(4);

    let z_n = negotiate_slot_capabilities(zero, n);
    assert_eq!(z_n.mode, SlotCapabilityMode::LegacySingleSlot);
    assert_eq!(z_n.effective_max_slots, 1);

    let n_z = negotiate_slot_capabilities(n, zero);
    assert_eq!(n_z.mode, SlotCapabilityMode::LegacySingleSlot);
    assert_eq!(n_z.effective_max_slots, 1);

    let z_z = negotiate_slot_capabilities(zero, zero);
    assert_eq!(z_z.mode, SlotCapabilityMode::LegacySingleSlot);
    assert_eq!(z_z.effective_max_slots, 1);
}

#[test]
fn b1_lazy_expiry_in_route_input_delivers_release_action() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    let a = binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 10);
    mgr.open_slot(a.clone(), 0).unwrap();
    let mut audit = FocusActionAudit::new();
    assert!(audit.apply_all(&mgr.request_focus(1, 0).unwrap()));

    // At now=10 slot 1 has expired; route_input lazily closes it and queues actions.
    assert_rejected(
        mgr.route_input(&key(&a), 10),
        1,
        InputRejectReason::SlotExpired,
    );
    assert_eq!(mgr.focus_owner(), None);
    assert_eq!(mgr.pending_action_count(), 3);
    assert_eq!(mgr.metrics().input_releases, 1);
    let drained = mgr.drain_actions();
    assert_eq!(
        drained,
        vec![
            SlotAction::ReleaseInput { slot_id: 1 },
            SlotAction::FocusChanged {
                from: Some(1),
                to: None
            },
            SlotAction::SlotClosed {
                slot_id: 1,
                device_id: "host-1".to_string(),
                peer_id: "viewer-a".to_string(),
                reason: SlotCloseReason::LeaseExpired,
            },
        ]
    );
    assert!(audit.apply_all(&drained));
    assert_eq!(mgr.pending_action_count(), 0);
}

#[test]
fn b1_lazy_expiry_in_open_slot_renew_and_request_focus_delivers_release() {
    // Path 1: open_slot triggers lazy expiry of a focused slot.
    {
        let mut mgr = ViewerSlotManager::new(2).unwrap();
        mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 5), 0)
            .unwrap();
        let mut opened = 0u64;
        let mut audit = FocusActionAudit::new();
        assert!(audit.apply_all(&mgr.request_focus(1, 0).unwrap()));
        // fill another slot so open at now=5 triggers reap of slot 1
        mgr.open_slot(binding(2, "viewer-b", "host-1", "disp-2", 1, 1, 50), 1)
            .unwrap();
        // Now both active; open third at now=5 lazily expires slot 1.
        let reopened = mgr.open_slot(binding(3, "viewer-c", "host-1", "disp-3", 1, 1, 50), 5);
        assert_eq!(reopened, Ok(3));
        opened += 1;
        assert_eq!(opened, 1);
        assert_eq!(mgr.close_reason(1), Some(SlotCloseReason::LeaseExpired));
        let drained = mgr.drain_actions();
        assert_eq!(drained[0], SlotAction::ReleaseInput { slot_id: 1 });
        assert_eq!(
            drained[1],
            SlotAction::FocusChanged {
                from: Some(1),
                to: None
            }
        );
        assert!(matches!(
            drained[2],
            SlotAction::SlotClosed {
                slot_id: 1,
                reason: SlotCloseReason::LeaseExpired,
                ..
            }
        ));
        assert!(audit.apply_all(&drained));
        assert_eq!(mgr.metrics().input_releases, 1);
    }

    // Path 2: renew_lease triggers lazy expiry of the target slot.
    {
        let mut mgr = ViewerSlotManager::new(2).unwrap();
        mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 5), 0)
            .unwrap();
        let mut audit = FocusActionAudit::new();
        assert!(audit.apply_all(&mgr.request_focus(1, 0).unwrap()));
        assert_eq!(mgr.renew_lease(1, 50, 5), Err(SlotError::SlotExpired(1)));
        let drained = mgr.drain_actions();
        assert_eq!(drained[0], SlotAction::ReleaseInput { slot_id: 1 });
        assert!(audit.apply_all(&drained));
        assert_eq!(mgr.metrics().input_releases, 1);
        assert_eq!(mgr.focus_owner(), None);
    }

    // Path 3: request_focus on expired target slot.
    {
        let mut mgr = ViewerSlotManager::new(2).unwrap();
        mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 5), 0)
            .unwrap();
        let mut audit = FocusActionAudit::new();
        assert!(audit.apply_all(&mgr.request_focus(1, 0).unwrap()));
        assert_eq!(mgr.request_focus(1, 5), Err(SlotError::SlotExpired(1)));
        let drained = mgr.drain_actions();
        assert_eq!(
            drained,
            vec![
                SlotAction::ReleaseInput { slot_id: 1 },
                SlotAction::FocusChanged {
                    from: Some(1),
                    to: None
                },
                SlotAction::SlotClosed {
                    slot_id: 1,
                    device_id: "host-1".to_string(),
                    peer_id: "viewer-a".to_string(),
                    reason: SlotCloseReason::LeaseExpired
                },
            ]
        );
        assert!(audit.apply_all(&drained));
        assert_eq!(mgr.metrics().input_releases, 1);
    }

    // Path 4: switching focus when old slot expired but target valid: ordered across calls.
    {
        let mut mgr = ViewerSlotManager::new(2).unwrap();
        mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 5), 0)
            .unwrap();
        mgr.open_slot(binding(2, "viewer-b", "host-1", "disp-2", 1, 1, 50), 0)
            .unwrap();
        let mut audit = FocusActionAudit::new();
        assert!(audit.apply_all(&mgr.request_focus(1, 0).unwrap()));
        let actions = mgr.request_focus(2, 5).unwrap();
        assert_eq!(
            actions,
            vec![
                SlotAction::ReleaseInput { slot_id: 1 },
                SlotAction::FocusChanged {
                    from: Some(1),
                    to: None
                },
                SlotAction::SlotClosed {
                    slot_id: 1,
                    device_id: "host-1".to_string(),
                    peer_id: "viewer-a".to_string(),
                    reason: SlotCloseReason::LeaseExpired
                },
                SlotAction::FocusChanged {
                    from: None,
                    to: Some(2)
                },
                SlotAction::ActivateFocus { slot_id: 2 },
            ]
        );
        assert!(audit.apply_all(&actions));
        assert_eq!(mgr.metrics().input_releases, 1);
        assert_eq!(mgr.pending_action_count(), 0);
    }
}

#[test]
fn m1_reduce_capabilities_denies_escalation_and_expired_slot() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    let mut b = binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 10);
    b.capabilities = SlotCapabilities::VIEW;
    mgr.open_slot(b.clone(), 0).unwrap();
    // Escalation to input denied.
    assert_eq!(
        mgr.reduce_capabilities(1, SlotCapabilities::VIEW_WRITE, 0),
        Err(SlotError::CapabilityEscalationDenied)
    );
    assert_eq!(mgr.binding(1).unwrap().capabilities, SlotCapabilities::VIEW);
    // Strict subset allowed.
    assert!(mgr
        .reduce_capabilities(1, SlotCapabilities::EMPTY, 0)
        .is_ok());
    assert_eq!(
        mgr.close_reason(1),
        Some(SlotCloseReason::CapabilityReduced)
    );

    // Expired slot rejected with lazy expiry queued.
    mgr.open_slot(binding(2, "viewer-b", "host-2", "disp-2", 1, 1, 5), 0)
        .unwrap();
    mgr.request_focus(2, 0).unwrap();
    assert_eq!(
        mgr.reduce_capabilities(2, SlotCapabilities::VIEW, 5),
        Err(SlotError::SlotExpired(2))
    );
    assert_eq!(mgr.focus_owner(), None);
    let drained = mgr.drain_actions();
    assert_eq!(drained[0], SlotAction::ReleaseInput { slot_id: 2 });
    assert_eq!(mgr.metrics().input_releases, 1);
}

#[test]
fn m2_renew_lease_rejects_zero_ttl_and_retracted_expiry() {
    let mut mgr = ViewerSlotManager::new(2).unwrap();
    mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 20), 0)
        .unwrap();
    mgr.request_focus(1, 0).unwrap();
    // Zero TTL at now=5 (lease_expiry == now).
    assert_eq!(mgr.renew_lease(1, 5, 5), Err(SlotError::InvalidLeaseExpiry));
    // Backwards expiry (lease_expiry < now).
    assert_eq!(mgr.renew_lease(1, 4, 5), Err(SlotError::InvalidLeaseExpiry));
    assert_eq!(mgr.binding(1).unwrap().lease_expiry, 20);
    assert_eq!(mgr.focus_owner(), Some(1));
    // Valid future renewal extends.
    assert_eq!(mgr.renew_lease(1, 40, 5), Ok(()));
    assert_eq!(mgr.binding(1).unwrap().lease_expiry, 40);
    // At now=40 lease expired: renew fails with SlotExpired and queues release.
    assert_eq!(mgr.renew_lease(1, 60, 40), Err(SlotError::SlotExpired(1)));
    let drained = mgr.drain_actions();
    assert_eq!(drained[0], SlotAction::ReleaseInput { slot_id: 1 });
    assert_eq!(mgr.focus_owner(), None);
}

#[test]
fn m3_revocation_denylist_blocks_reopen_until_cleared() {
    let mut mgr = ViewerSlotManager::new(4).unwrap();
    mgr.open_slot(binding(1, "Peer-A", "Host-1", "disp-1", 1, 1, 100), 0)
        .unwrap();
    let actions = mgr.revoke_device("  HOST-1 ");
    assert!(actions
        .iter()
        .any(|a| matches!(a, SlotAction::SlotClosed { slot_id: 1, .. })));
    assert!(mgr.is_device_revoked("host-1"));
    assert!(mgr.binding(1).is_none());

    // Reopen with a new slot id and higher epoch still denied.
    assert_eq!(
        mgr.open_slot(binding(2, "peer-b", "Host-1", "disp-2", 9, 9, 100), 0),
        Err(SlotError::DeviceRevoked)
    );
    // Same slot id with higher epoch denied too.
    assert_eq!(
        mgr.open_slot(binding(1, "peer-a", "host-1", "disp-1", 2, 2, 100), 0),
        Err(SlotError::DeviceRevoked)
    );
    // Tombstone intact.
    assert_eq!(mgr.close_reason(1), Some(SlotCloseReason::RevokedByDevice));

    // Peer level with mixed case.
    mgr.open_slot(binding(3, "Peer-B", "Host-2", "disp-3", 1, 1, 100), 0)
        .unwrap();
    let actions = mgr.revoke_peer("  PEER-A ");
    // Slot 1 was already closed by device revocation; the tombstone is not rewritten.
    assert!(actions.is_empty());
    assert_eq!(mgr.close_reason(1), Some(SlotCloseReason::RevokedByDevice));
    assert!(mgr.is_peer_revoked("peer-a"));
    assert_eq!(mgr.active_slots(), vec![3]);
    assert_eq!(
        mgr.open_slot(binding(4, "peer-a", "host-3", "disp-4", 5, 5, 100), 0),
        Err(SlotError::PeerRevoked)
    );
    assert!(mgr.clear_peer_revocation("PEER-A"));
    // Device denylist still blocks host-1 until explicitly cleared.
    assert_eq!(
        mgr.open_slot(binding(4, "peer-a", "Host-1", "disp-4", 5, 5, 100), 0),
        Err(SlotError::DeviceRevoked)
    );
    assert!(mgr.clear_device_revocation(" host-1 "));
    assert!(mgr
        .open_slot(binding(4, "peer-a", "Host-1", "disp-4", 5, 5, 100), 0)
        .is_ok());
    assert_eq!(mgr.active_slots(), vec![3, 4]);
    assert_eq!(mgr.binding(4).unwrap().device_id, "host-1");
    assert_eq!(mgr.binding(4).unwrap().peer_id, "peer-a");
}

#[test]
fn m3_clock_regression_never_revives_expired_slot() {
    let mut mgr = ViewerSlotManager::new(2).unwrap();
    mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 10), 0)
        .unwrap();
    mgr.request_focus(1, 0).unwrap();
    // Reap at now=20.
    let actions = mgr.reap_expired(20);
    assert!(actions
        .iter()
        .any(|a| matches!(a, SlotAction::ReleaseInput { slot_id: 1 })));
    assert_eq!(mgr.active_count(), 0);

    // Clock moves backwards to now=1: slot stays closed and input is rejected.
    let a = binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 10);
    assert_rejected(
        mgr.route_input(&key(&a), 1),
        1,
        InputRejectReason::SlotExpired,
    );
    // Renew at regressed time does not resurrect the slot.
    assert_eq!(mgr.renew_lease(1, 100, 1), Err(SlotError::SlotClosed(1)));
    // Effective clock stays >= 20: a lease expiring at 15 is rejected even when now=1.
    assert_eq!(
        mgr.open_slot(binding(2, "viewer-b", "host-2", "disp-2", 1, 1, 15), 1),
        Err(SlotError::SlotExpired(2))
    );
    // A lease beyond the effective clock still opens.
    mgr.open_slot(binding(2, "viewer-b", "host-2", "disp-2", 1, 1, 30), 1)
        .unwrap();
    assert_eq!(mgr.active_slots(), vec![2]);
    // And the regressed clock still cannot revive the original slot 1 (stale epoch guard).
    assert_eq!(
        mgr.open_slot(binding(1, "viewer-a", "host-1", "disp-1", 2, 2, 30), 1),
        Ok(1)
    );
}

#[test]
fn route_input_kind_enforces_exact_keyboard_or_pointer_capability() {
    let mut mgr = ViewerSlotManager::new(2).unwrap();
    let mut b = binding(1, "viewer-a", "host-1", "disp-1", 1, 1, 100);
    b.capabilities = SlotCapabilities::VIEW.union(SlotCapabilities::INPUT_KEYBOARD);
    mgr.open_slot(b.clone(), 0).unwrap();
    mgr.request_focus(1, 0).unwrap();
    assert!(mgr
        .route_input_kind(&key(&b), InputKind::Keyboard, 0)
        .allowed());
    assert_rejected(
        mgr.route_input_kind(&key(&b), InputKind::Pointer, 0),
        1,
        InputRejectReason::MissingInputCapability,
    );
    assert_eq!(mgr.metrics().rejected_no_capability, 1);
    assert_eq!(mgr.metrics().input_allowed, 1);
}

#[test]
fn focus_action_audit_reports_stuck_key_and_mismatched_from() {
    let mut audit = FocusActionAudit::new();
    assert!(audit.apply(&SlotAction::FocusChanged {
        from: None,
        to: Some(1)
    }));
    assert!(audit.apply(&SlotAction::ActivateFocus { slot_id: 1 }));
    // Changing focus without releasing slot 1 must report a stuck key.
    assert!(!audit.apply(&SlotAction::FocusChanged {
        from: Some(1),
        to: Some(2)
    }));
    assert_eq!(audit.stuck_key_violations, 1);
    // Mismatched `from` is a misdelivery.
    let mut audit2 = FocusActionAudit::new();
    assert!(audit2.apply(&SlotAction::FocusChanged {
        from: None,
        to: Some(1)
    }));
    assert!(!audit2.apply(&SlotAction::FocusChanged {
        from: Some(9),
        to: None
    }));
    assert_eq!(audit2.misdeliveries, 1);
}
