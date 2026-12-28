use multicult_core::session_guards::{
    AdditiveResourceHarvester, CoopLifeArbiter, LifeEventDisposition, PeerLifeState,
    PickupClaimResult, PickupDedupArbiter, PickupKey, RejoinHydrationGate,
    RejoinWriteDisposition, RoomClearBarrier, SeasonWeatherAuthority, MAX_PICKUP_HISTORY,
};
use std::time::Instant;

fn percentile_us(samples_ns: &mut [u128], pct: f64) -> f64 {
    samples_ns.sort_unstable();
    let idx = (((samples_ns.len() - 1) as f64) * pct).round() as usize;
    (samples_ns[idx] as f64) / 1_000.0
}

#[test]
fn qa_p0_rejoin_multi_reconnect_churn_and_reordered_snapshots() {
    let mut host = RejoinHydrationGate::new();
    let mut guest = RejoinHydrationGate::new();

    // Incarnation 1: slow load > 5s, OnYou never arrives -> guest blocked, host rejects
    assert!(host.begin_rejoin_incarnation(1));
    assert!(guest.begin_rejoin_incarnation(1));
    assert!(!guest.can_guest_emit_character(1));
    assert_eq!(
        host.validate_host_accept_character(1, 0),
        RejoinWriteDisposition::RejectedAwaitingOnYouHydration
    );

    // Incarnation 1 hydrates at rev 10, then drops before guest finishes
    assert!(host.mark_on_you_hydrated(1, 10));
    assert!(guest.mark_on_you_hydrated(1, 10));
    assert!(guest.can_guest_emit_character(1));

    // Incarnation 2 starts immediately (reconnect churn) -> hydration resets!
    assert!(host.begin_rejoin_incarnation(2));
    assert!(guest.begin_rejoin_incarnation(2));
    assert!(!guest.can_guest_emit_character(2));
    assert_eq!(
        host.validate_host_accept_character(1, 10),
        RejoinWriteDisposition::RejectedStaleIncarnation
    );
    assert_eq!(
        host.validate_host_accept_character(2, 10),
        RejoinWriteDisposition::RejectedAwaitingOnYouHydration
    );

    // Incarnation 2 hydrates at rev 25; stale rev 24 rejected, rev 25 & 26 accepted
    assert!(host.mark_on_you_hydrated(2, 25));
    assert!(guest.mark_on_you_hydrated(2, 25));
    assert_eq!(
        host.validate_host_accept_character(2, 24),
        RejoinWriteDisposition::RejectedStaleSnapshotRev
    );
    assert_eq!(
        host.validate_host_accept_character(2, 25),
        RejoinWriteDisposition::Accepted
    );
    assert_eq!(
        host.validate_host_accept_character(2, 26),
        RejoinWriteDisposition::Accepted
    );
    // Out-of-order replay of rev 25 after rev 26 must be rejected
    assert_eq!(
        host.validate_host_accept_character(2, 25),
        RejoinWriteDisposition::RejectedStaleSnapshotRev
    );
}

#[test]
fn qa_p0_coop_life_double_knockout_stale_death_epoch_and_downed_reviver() {
    let mut life = CoopLifeArbiter::new(100, 1);

    // Peer 2 knocked out -> arm 1.2s DieForReal (epoch 1) -> revived before 1.2s
    assert_eq!(
        life.apply_life_update(100, 1, 2, PeerLifeState::Downed),
        LifeEventDisposition::Applied
    );
    let ep1 = life.schedule_pending_final_death(100, 1, 2).unwrap();
    assert_eq!(
        life.commit_revive(100, 1, 1, 2, 1),
        LifeEventDisposition::Applied
    );

    // Peer 2 knocked out a SECOND time -> arm new timer (epoch 2)
    assert_eq!(
        life.apply_life_update(100, 1, 2, PeerLifeState::Downed),
        LifeEventDisposition::Applied
    );
    let ep2 = life.schedule_pending_final_death(100, 1, 2).unwrap();
    assert_ne!(ep1, ep2);

    // Delayed callback for epoch 1 fires late -> MUST NOT kill peer 2!
    assert_eq!(
        life.confirm_final_death(100, 1, 2, ep1),
        LifeEventDisposition::RejectedCanceledByReviveOrStateChange
    );
    assert_eq!(life.state_of(2), PeerLifeState::Downed);

    // Downed reviver (peer 1 also downed) cannot commit revive
    assert_eq!(
        life.apply_life_update(100, 1, 1, PeerLifeState::Downed),
        LifeEventDisposition::Applied
    );
    assert_eq!(
        life.commit_revive(100, 1, 2, 2, 1),
        LifeEventDisposition::RejectedInvalidTransition
    );

    // Authentic epoch 2 fires -> peer 2 transitions cleanly to Dead
    assert_eq!(
        life.confirm_final_death(100, 1, 2, ep2),
        LifeEventDisposition::Applied
    );
    assert_eq!(life.state_of(2), PeerLifeState::Dead);

    // New run starts -> old run death / revive packets completely fenced
    life.start_run(101, 2);
    assert_eq!(life.state_of(2), PeerLifeState::Alive);
    assert_eq!(
        life.apply_life_update(100, 1, 2, PeerLifeState::Dead),
        LifeEventDisposition::RejectedStaleRunOrIncarnation
    );
    assert_eq!(
        life.confirm_final_death(100, 1, 2, ep2),
        LifeEventDisposition::RejectedStaleRunOrIncarnation
    );
}

#[test]
fn qa_p0_room_clear_barrier_multi_spawner_and_grace_boundary() {
    let mut barrier = RoomClearBarrier::new(1, 0);
    barrier.set_wave_spawner_active(10, true, 100);
    barrier.set_wave_spawner_active(20, true, 100);
    barrier.register_enemy(1001, 200);
    barrier.register_enemy(1002, 200); // e.g., non-UnitObject turret/eye

    // Both wave-1 enemies die, spawner 10 finishes, spawner 20 still active across 15s gap
    barrier.mark_enemy_dead(1001, 1_000);
    barrier.mark_enemy_dead(1002, 1_500);
    barrier.set_wave_spawner_active(10, false, 2_000);
    assert!(!barrier.can_unlock_doors());
    assert!(!barrier.can_unstick(17_000, 8_000));

    // Spawner 20 finishes at t=17_500 with no enemies left -> doors can unlock, unstick obeys grace
    barrier.set_wave_spawner_active(20, false, 17_500);
    assert!(barrier.can_unlock_doors());
    assert!(!barrier.can_unstick(25_499, 8_000)); // 7999ms < 8000ms
    assert!(barrier.can_unstick(25_500, 8_000));  // exact boundary

    // Room reset clears state cleanly
    barrier.reset_room(2, 30_000);
    assert!(barrier.can_unlock_doors());
    assert!(!barrier.can_unstick(37_999, 8_000));
    assert!(barrier.can_unstick(38_000, 8_000));
}

#[test]
fn qa_p1_pickup_dedup_room_isolation_and_ring_buffer_bound() {
    let mut arbiter = PickupDedupArbiter::new();

    // Same pickup_id in two different rooms are independent
    let r1 = PickupKey { room_gen: 1, pickup_id: 42 };
    let r2 = PickupKey { room_gen: 2, pickup_id: 42 };
    assert_eq!(arbiter.claim(r1, 1), PickupClaimResult::Granted { winner_peer: 1 });
    assert_eq!(arbiter.claim(r1, 2), PickupClaimResult::DuplicateAlreadyClaimed { winner_peer: 1 });
    assert_eq!(arbiter.claim(r2, 2), PickupClaimResult::Granted { winner_peer: 2 });
    assert_eq!(arbiter.claim(r2, 1), PickupClaimResult::DuplicateAlreadyClaimed { winner_peer: 2 });

    // Stress > MAX_PICKUP_HISTORY (512) unique claims without panics or unbounded growth
    for i in 0..(MAX_PICKUP_HISTORY as u64 + 100) {
        let key = PickupKey { room_gen: 3, pickup_id: 10_000 + i };
        assert_eq!(arbiter.claim(key, 1), PickupClaimResult::Granted { winner_peer: 1 });
        assert_eq!(
            arbiter.claim(key, 2),
            PickupClaimResult::DuplicateAlreadyClaimed { winner_peer: 1 }
        );
    }
}

#[test]
fn qa_p1_additive_harvester_concurrent_swings_and_invalid_inputs() {
    let mut harvester = AdditiveResourceHarvester::new();
    assert!(harvester.register_node(500, 120_000));
    assert!(harvester.register_node(501, 60_000));

    // Invalid inputs rejected
    assert!(harvester.apply_harvest_hit(500, 0, 1, 10_000).is_none());
    assert!(harvester.apply_harvest_hit(500, 1, 0, 10_000).is_none());
    assert!(harvester.apply_harvest_hit(500, 1, 1, 0).is_none());
    assert!(harvester.apply_harvest_hit(500, 1, 1, -5_000).is_none());
    assert!(harvester.apply_harvest_hit(999, 1, 1, 10_000).is_none());

    // Interleaved swings from peer 1 & peer 2 stack cleanly with duplicates dropped
    let c1 = harvester.apply_harvest_hit(500, 1, 1, 35_000).unwrap();
    let c2 = harvester.apply_harvest_hit(500, 2, 1, 35_000).unwrap();
    assert!(harvester.apply_harvest_hit(500, 1, 1, 35_000).is_none()); // dup
    let c3 = harvester.apply_harvest_hit(500, 2, 2, 35_000).unwrap();
    assert_eq!(c1.progress_milli, 35_000);
    assert_eq!(c2.progress_milli, 70_000);
    assert_eq!(c3.progress_milli, 105_000);
    assert!(!c3.depleted);

    // Final hit depletes node 500 and emits drop strictly once; node 501 unaffected
    let c4 = harvester.apply_harvest_hit(500, 1, 2, 35_000).unwrap();
    assert_eq!(c4.progress_milli, 120_000);
    assert!(c4.depleted);
    assert!(c4.grant_depletion_drop);
    assert!(harvester.apply_harvest_hit(500, 2, 3, 35_000).is_none());

    let n2 = harvester.apply_harvest_hit(501, 2, 1, 60_000).unwrap();
    assert!(n2.depleted && n2.grant_depletion_drop);
}

#[test]
fn qa_p1_woolhaven_season_weather_reordered_packet_convergence() {
    let mut host = SeasonWeatherAuthority::new();
    let mut guest = SeasonWeatherAuthority::new();

    let s1 = host.host_publish(1, 0, 0, 10_000);        // Spring clear
    let s2 = host.host_publish(2, 3, 0, 20_000);        // Summer heatwave
    let s3 = host.host_publish(3, 1, 2_000, 30_000);    // Winter blizzard
    let s4 = host.host_publish(3, 2, 4_500, 40_000);    // Winter severe blizzard
    let s5 = host.host_publish(0, 0, 0, 50_000);        // Reset / thaw

    // Reordered delivery + guest spoof attempts
    assert!(!guest.apply_host_snapshot(false, s3));
    assert!(guest.apply_host_snapshot(true, s3));
    assert!(!guest.apply_host_snapshot(true, s1));
    assert!(!guest.apply_host_snapshot(true, s2));
    assert!(guest.apply_host_snapshot(true, s5));
    assert!(!guest.apply_host_snapshot(true, s4));
    assert!(!guest.apply_host_snapshot(false, s5));
    assert_eq!(guest.current(), s5);
}

#[test]
fn qa_mc018_bench_session_guards_hot_path_latency() {
    const N: usize = 1_000;
    let mut samples_ns = Vec::with_capacity(N);
    let mut host_rejoin = RejoinHydrationGate::new();
    host_rejoin.begin_rejoin_incarnation(1);
    host_rejoin.mark_on_you_hydrated(1, 1);

    let mut pickups = PickupDedupArbiter::new();
    let mut harvester = AdditiveResourceHarvester::new();
    let mut barrier = RoomClearBarrier::new(1, 0);
    let mut host_weather = SeasonWeatherAuthority::new();
    let mut guest_weather = SeasonWeatherAuthority::new();

    for i in 1..=(N as u64) {
        harvester.register_node(i, 100_000);
        let t0 = Instant::now();
        let _ = host_rejoin.validate_host_accept_character(1, i);
        let _ = pickups.claim(PickupKey { room_gen: 1, pickup_id: i }, 1);
        let _ = harvester.apply_harvest_hit(i, 1, i, 50_000);
        barrier.register_enemy(i, i * 10);
        barrier.mark_enemy_dead(i, i * 10 + 5);
        let _ = barrier.can_unlock_doors();
        let snap = host_weather.host_publish(3, 1, 2_500, i * 100);
        let _ = guest_weather.apply_host_snapshot(true, snap);
        samples_ns.push(t0.elapsed().as_nanos());
    }

    let p50 = percentile_us(&mut samples_ns, 0.50);
    let p95 = percentile_us(&mut samples_ns, 0.95);
    let p99 = percentile_us(&mut samples_ns, 0.99);
    println!(
        "[BENCH][MC-018] session_guards_combined_5ops (N={N}): p50={p50:.2}us p95={p95:.2}us p99={p99:.2}us"
    );
    assert!(p99 < 500.0, "session_guards p99 regression: {p99:.2}us");
}

#[test]
fn qa_mc018_wire_protocol_session_guards_round_trip_and_faults() {
    use multicult_protocol::{
        decode_frame, encode_frame, CoopLifeEvt, CoopLifeKind, Message, PickupClaimIntent,
        PickupClaimStatus, PickupSourceKind, RejoinCharacterAck, RoomScope, SeasonWeatherSync,
        WoolhavenSeason, WoolhavenWeatherEvent,
    };

    let scope = RoomScope {
        session_id: 7,
        run_id: 42,
        floor_index: 2,
        room_x: 1,
        room_y: -1,
        room_gen: 5,
        owner_epoch: 1,
    };

    // 1. 0x010E RejoinCharacterAck wire round-trip -> RejoinHydrationGate
    let ack = RejoinCharacterAck {
        session_id: 7,
        guest_peer_id: 2,
        rejoin_incarnation: 3,
        character_rev: 19,
        has_existing_character: true,
    };
    let mut buf = Vec::new();
    encode_frame(&Message::RejoinCharacterAck(ack), 3, &mut buf).unwrap();
    let (hdr, msg) = decode_frame(&buf).unwrap();
    assert_eq!(hdr.incarnation, 3);
    let mut gate = RejoinHydrationGate::new();
    assert!(gate.begin_rejoin_incarnation(3));
    if let Message::RejoinCharacterAck(decoded) = msg {
        assert!(gate.apply_wire_ack(&decoded));
        assert!(gate.can_guest_emit_character(3));
    } else {
        panic!("expected RejoinCharacterAck");
    }

    // 2. 0x0309 CoopLifeEvt wire round-trip -> CoopLifeArbiter (Down -> ReviveCommit -> duplicate)
    let mut life = CoopLifeArbiter::new(42, 3);
    let down_evt = CoopLifeEvt {
        run_id: 42,
        rejoin_incarnation: 3,
        actor_peer_id: 2,
        reviver_peer_id: 0,
        revive_tx_id: 0,
        life_kind: CoopLifeKind::Down,
        hearts_paid: 0,
    };
    buf.clear();
    encode_frame(&Message::CoopLifeEvt(down_evt), 3, &mut buf).unwrap();
    let (_, msg) = decode_frame(&buf).unwrap();
    if let Message::CoopLifeEvt(decoded) = msg {
        assert_eq!(life.apply_wire_event(&decoded), LifeEventDisposition::Applied);
    } else {
        panic!("expected CoopLifeEvt");
    }
    let revive_evt = CoopLifeEvt {
        run_id: 42,
        rejoin_incarnation: 3,
        actor_peer_id: 2,
        reviver_peer_id: 1,
        revive_tx_id: 888,
        life_kind: CoopLifeKind::ReviveCommit,
        hearts_paid: 2,
    };
    buf.clear();
    encode_frame(&Message::CoopLifeEvt(revive_evt), 3, &mut buf).unwrap();
    let (_, msg) = decode_frame(&buf).unwrap();
    if let Message::CoopLifeEvt(decoded) = msg {
        assert_eq!(life.apply_wire_event(&decoded), LifeEventDisposition::Applied);
        assert_eq!(
            life.apply_wire_event(&decoded),
            LifeEventDisposition::RejectedDuplicateReviveTx
        );
    } else {
        panic!("expected CoopLifeEvt");
    }

    // 3. 0x030A RoomClearBarrier wire invariant round-trip
    let mut barrier = RoomClearBarrier::new(5, 100);
    barrier.set_wave_spawner_active(1, true, 100);
    let locked_wire = barrier.to_wire_barrier(scope.clone(), 4, 1, 2);
    assert!(!locked_wire.doors_unlocked);
    buf.clear();
    encode_frame(&Message::RoomClearBarrier(locked_wire), 3, &mut buf).unwrap();
    let (_, msg) = decode_frame(&buf).unwrap();
    assert!(matches!(msg, Message::RoomClearBarrier(b) if !b.doors_unlocked));

    // 4. 0x060C / 0x060D PickupClaimIntent -> PickupClaimCommit (Granted, AlreadyClaimed, Duplicate, StaleRoom)
    let mut arbiter = PickupDedupArbiter::new();
    let intent_p1 = PickupClaimIntent {
        room_scope: scope.clone(),
        claim_tx_id: 5001,
        claimant_peer_id: 1,
        source_kind: PickupSourceKind::TarotCustomTarget,
        item_type: 17,
        quantity: 1,
        pos_x: 3.5,
        pos_y: -1.25,
    };
    let c_grant = arbiter.process_wire_intent(5, &intent_p1);
    assert_eq!(c_grant.status, PickupClaimStatus::Granted);
    let c_dup = arbiter.process_wire_intent(5, &intent_p1);
    assert_eq!(c_dup.status, PickupClaimStatus::DuplicateRejected);
    let mut intent_p2 = intent_p1.clone();
    intent_p2.claimant_peer_id = 2;
    let c_other = arbiter.process_wire_intent(5, &intent_p2);
    assert_eq!(c_other.status, PickupClaimStatus::AlreadyClaimed);
    assert_eq!(c_other.winner_peer_id, 1);
    let c_stale = arbiter.process_wire_intent(6, &intent_p2);
    assert_eq!(c_stale.status, PickupClaimStatus::StaleRoomRejected);
    buf.clear();
    encode_frame(&Message::PickupClaimCommit(c_grant), 3, &mut buf).unwrap();
    let (_, msg) = decode_frame(&buf).unwrap();
    assert!(matches!(msg, Message::PickupClaimCommit(c) if c.status == PickupClaimStatus::Granted));

    // 5. 0x060B SeasonWeatherSync wire round-trip + NaN fault rejection
    let mut weather = SeasonWeatherAuthority::new();
    let sync = SeasonWeatherSync {
        session_id: 7,
        cult_epoch: 12,
        season: WoolhavenSeason::Winter,
        weather_event: WoolhavenWeatherEvent::Blizzard,
        winter_severity: 3,
        season_timestamp: 45.5,
        weather_end_timestamp: 90.0,
    };
    buf.clear();
    encode_frame(&Message::SeasonWeatherSync(sync), 3, &mut buf).unwrap();
    let (_, msg) = decode_frame(&buf).unwrap();
    if let Message::SeasonWeatherSync(decoded) = msg {
        assert!(!weather.apply_wire_sync(false, &decoded));
        assert!(weather.apply_wire_sync(true, &decoded));
        assert!(!weather.apply_wire_sync(true, &decoded)); // replay dropped
    } else {
        panic!("expected SeasonWeatherSync");
    }
    let bad_nan = SeasonWeatherSync {
        session_id: 7,
        cult_epoch: 13,
        season: WoolhavenSeason::Winter,
        weather_event: WoolhavenWeatherEvent::Blizzard,
        winter_severity: 4,
        season_timestamp: f32::NAN,
        weather_end_timestamp: 100.0,
    };
    assert!(!weather.apply_wire_sync(true, &bad_nan));
}
