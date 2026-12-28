use std::time::Instant;

use multicult_core::combat_routing::{
    ActorManifestEntry, AdditiveCombatArbiter, ApplyCommitStatus, CombatHandshake, CombatRoomKey,
    EnqueueStatus, HitIntent, HitIntentKey, HitIntentStatus, NativeDealDamageResult,
    PriorityPacketRouter, RoutedPacket, TrafficLane,
};

fn handshake() -> CombatHandshake {
    CombatHandshake {
        protocol_version: 2,
        schema_version: 1,
        local_nonce: 0xAA01,
        remote_nonce: 0xBB02,
    }
}

fn room(x: i32, y: i32) -> CombatRoomKey {
    CombatRoomKey {
        run_id: 777,
        map_node_gen: 4,
        room_x: x,
        room_y: y,
    }
}

fn actor(guid: u64, gen: u32, max_hp: i64, phase: u32) -> ActorManifestEntry {
    ActorManifestEntry {
        actor_guid: guid,
        instance_gen: gen,
        max_hp_milli: max_hp,
        current_hp_milli: max_hp,
        phase_epoch: phase,
        alive: true,
    }
}

fn native_apply(entry: ActorManifestEntry, dmg: i64) -> NativeDealDamageResult {
    let applied = dmg.min(entry.current_hp_milli);
    let new_hp = (entry.current_hp_milli - applied).max(0);
    NativeDealDamageResult::Accepted {
        applied_damage_milli: applied,
        new_hp_milli: new_hp,
        native_died: new_hp == 0,
    }
}

fn percentile_us(sorted_ns: &[u128], num: usize, den: usize) -> f64 {
    if sorted_ns.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_ns.len() - 1) * num) / den;
    sorted_ns[idx] as f64 / 1_000.0
}

#[test]
fn qa_mc018_priority_router_prevents_snapshot_hol_blocking() {
    let mut router = PriorityPacketRouter::new();

    // Flood 200 movement/pose snapshots across 8 actors (25 per actor).
    for seq in 0u64..200 {
        let key = (seq % 8) + 1;
        let status = router.enqueue(RoutedPacket {
            lane: TrafficLane::SnapshotStream,
            coalesce_key: key,
            seq,
            enqueued_ms: seq,
            payload: vec![0x04; 96],
        });
        if seq < 8 {
            assert_eq!(status, EnqueueStatus::Queued);
        } else {
            assert_eq!(status, EnqueueStatus::CoalescedInPlace);
        }
    }

    // Inject enemy spawn manifest (CriticalControl) and guest hit intent (ReliableEvent) after flood.
    assert_eq!(
        router.enqueue(RoutedPacket {
            lane: TrafficLane::ReliableEvent,
            coalesce_key: 0,
            seq: 1,
            enqueued_ms: 201,
            payload: vec![0x02; 48],
        }),
        EnqueueStatus::Queued
    );
    assert_eq!(
        router.enqueue(RoutedPacket {
            lane: TrafficLane::CriticalControl,
            coalesce_key: 0,
            seq: 1,
            enqueued_ms: 202,
            payload: vec![0x01; 64],
        }),
        EnqueueStatus::Queued
    );

    let drained = router.drain_batch(32, 4096);
    assert_eq!(drained.len(), 10, "1 critical + 1 reliable + 8 coalesced snapshots");
    assert_eq!(drained[0].lane, TrafficLane::CriticalControl);
    assert_eq!(drained[1].lane, TrafficLane::ReliableEvent);
    for pkt in &drained[2..] {
        assert_eq!(pkt.lane, TrafficLane::SnapshotStream);
        assert!(pkt.seq >= 192, "must deliver latest coalesced snapshot per actor");
    }

    let st = router.stats();
    assert_eq!(st.coalesced_snapshots, 192);
    assert_eq!(st.dropped_critical, 0);
    assert_eq!(st.dropped_reliable, 0);
    assert!(st.high_water_packets <= 10);
}

#[test]
fn qa_mc018_router_respects_byte_and_packet_budgets_without_starving_critical() {
    let mut router = PriorityPacketRouter::new();
    for i in 0u64..4 {
        router.enqueue(RoutedPacket {
            lane: TrafficLane::SnapshotStream,
            coalesce_key: i + 1,
            seq: i,
            enqueued_ms: i,
            payload: vec![0x04; 200],
        });
    }
    router.enqueue(RoutedPacket {
        lane: TrafficLane::ReliableEvent,
        coalesce_key: 0,
        seq: 10,
        enqueued_ms: 10,
        payload: vec![0x02; 100],
    });
    router.enqueue(RoutedPacket {
        lane: TrafficLane::CriticalControl,
        coalesce_key: 0,
        seq: 20,
        enqueued_ms: 11,
        payload: vec![0x01; 100],
    });

    // Budget only allows 2 packets / 220 bytes: critical + reliable must win over snapshots.
    let first = router.drain_batch(2, 220);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].lane, TrafficLane::CriticalControl);
    assert_eq!(first[1].lane, TrafficLane::ReliableEvent);
    assert_eq!(router.len(), 4);
}

#[test]
fn qa_mc018_simultaneous_equal_hits_stack_additively() {
    let r = room(2, -2);
    let mut host = AdditiveCombatArbiter::new();
    let mut guest = AdditiveCombatArbiter::new();
    assert!(host.activate_room(handshake(), r, 1, 1));
    assert!(guest.activate_room(handshake(), r, 1, 1));
    assert!(host.register_actor(actor(101, 1, 100_000, 1)));
    assert!(guest.register_actor(actor(101, 1, 100_000, 1)));

    // Host and Guest both hit the same 100 HP enemy for 10 HP on the same tick.
    let host_ack = host.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().local_nonce,
                owner_term: 1,
                actor_guid: 101,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 1,
            damage_milli: 10_000,
        },
        native_apply,
    );
    let guest_ack = host.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 101,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 10_000,
        },
        native_apply,
    );

    assert_eq!(host_ack.status, HitIntentStatus::Committed);
    assert_eq!(guest_ack.status, HitIntentStatus::Committed);
    let c1 = host_ack.commit.unwrap();
    let c2 = guest_ack.commit.unwrap();
    assert_eq!(c1.authoritative_hp_milli, 90_000);
    assert_eq!(c2.authoritative_hp_milli, 80_000, "both simultaneous hits must stack");

    // Out-of-order commit delivery to follower: newer commit wins, older commit is ignored.
    assert_eq!(guest.apply_authoritative_commit(c2), ApplyCommitStatus::Applied);
    assert_eq!(
        guest.apply_authoritative_commit(c1),
        ApplyCommitStatus::DroppedStaleCommitSeq
    );
    assert_eq!(guest.actor(101).unwrap().current_hp_milli, 80_000);
}

#[test]
fn qa_mc018_pooled_enemy_reuse_resets_hp_replay_and_death_reward() {
    let r = room(1, 0);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 1, 1));
    assert!(arbiter.register_actor(actor(55, 1, 30_000, 1)));

    let kill = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 55,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 30_000,
        },
        native_apply,
    );
    assert_eq!(kill.status, HitIntentStatus::Committed);
    assert!(kill.commit.unwrap().grant_death_reward);

    // Second hit on dead gen-1 enemy rejected cleanly.
    let dead_hit = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 55,
                phase_epoch: 1,
                sender_seq: 2,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 10_000,
        },
        native_apply,
    );
    assert_eq!(dead_hit.status, HitIntentStatus::RejectedAlreadyDead);

    // ObjectPool.Spawn recycles actor 55 with instance_gen = 2.
    assert!(arbiter.register_actor(actor(55, 2, 30_000, 1)));
    let gen2_hit = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 55,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 30_000,
        },
        native_apply,
    );
    assert_eq!(gen2_hit.status, HitIntentStatus::Committed);
    assert_eq!(gen2_hit.commit.unwrap().instance_gen, 2);
    assert!(gen2_hit.commit.unwrap().grant_death_reward);
}

#[test]
fn qa_mc018_boss_multi_phase_equal_max_hp_and_invulnerable_transition() {
    let r = room(0, 5);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 1, 1));
    assert!(arbiter.register_actor(actor(900, 1, 500_000, 1)));

    // Hit during invulnerable boss transition returns RejectedNativeIneligible without mutating HP.
    let invuln = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 900,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 50_000,
        },
        |_, _| NativeDealDamageResult::RejectedIneligible,
    );
    assert_eq!(invuln.status, HitIntentStatus::RejectedNativeIneligible);
    assert!(invuln.commit.is_none());
    assert_eq!(arbiter.actor(900).unwrap().current_hp_milli, 500_000);

    // Boss enters Phase 2 with equal max HP (500.0 HP reset, like DeathCat Phase 2).
    assert!(arbiter.advance_actor_phase(900, 2, 500_000, 500_000));

    // Late phase-1 hit is fenced by phase_epoch.
    let stale_phase = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 900,
                phase_epoch: 1,
                sender_seq: 2,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 50_000,
        },
        native_apply,
    );
    assert_eq!(stale_phase.status, HitIntentStatus::RejectedPhaseMismatch);

    // Phase-2 guest hit commits cleanly.
    let p2_hit = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 900,
                phase_epoch: 2,
                sender_seq: 3,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 75_000,
        },
        native_apply,
    );
    assert_eq!(p2_hit.status, HitIntentStatus::Committed);
    assert_eq!(p2_hit.commit.unwrap().authoritative_hp_milli, 425_000);
}

#[test]
fn qa_mc018_guest_owned_room_and_owner_handoff_fencing() {
    let r = room(-1, 3);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 2, 1));
    assert!(arbiter.register_actor(actor(42, 1, 100_000, 1)));

    arbiter.begin_owner_handoff();
    let paused = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().local_nonce,
                owner_term: 1,
                actor_guid: 42,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 1,
            damage_milli: 15_000,
        },
        native_apply,
    );
    assert_eq!(paused.status, HitIntentStatus::RejectedNotActiveOrPaused);

    // Non-monotonic term rejected; higher term succeeds and fences term 1.
    assert!(!arbiter.accept_owner_term(1, 1));
    assert!(arbiter.accept_owner_term(1, 2));

    let stale_term = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 42,
                phase_epoch: 1,
                sender_seq: 2,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 15_000,
        },
        native_apply,
    );
    assert_eq!(stale_term.status, HitIntentStatus::RejectedTermMismatch);

    let term2_hit = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 2,
                actor_guid: 42,
                phase_epoch: 1,
                sender_seq: 3,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 15_000,
        },
        native_apply,
    );
    assert_eq!(term2_hit.status, HitIntentStatus::Committed);
    assert_eq!(term2_hit.commit.unwrap().authoritative_hp_milli, 85_000);
}

#[test]
fn qa_mc018_out_of_order_and_duplicate_hits_in_64_seq_window() {
    let r = room(3, 1);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 1, 1));
    assert!(arbiter.register_actor(actor(77, 1, 100_000, 1)));

    let send = |arb: &mut AdditiveCombatArbiter, seq: u64| {
        arb.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: handshake().remote_nonce,
                    owner_term: 1,
                    actor_guid: 77,
                    phase_epoch: 1,
                    sender_seq: seq,
                },
                room: r,
                attacker_peer: 2,
                damage_milli: 10_000,
            },
            native_apply,
        )
        .status
    };

    assert_eq!(send(&mut arbiter, 1), HitIntentStatus::Committed);
    assert_eq!(send(&mut arbiter, 3), HitIntentStatus::Committed);
    assert_eq!(send(&mut arbiter, 2), HitIntentStatus::Committed);
    assert_eq!(send(&mut arbiter, 3), HitIntentStatus::DuplicateInWindow);
    assert_eq!(send(&mut arbiter, 1), HitIntentStatus::DuplicateInWindow);
    assert_eq!(send(&mut arbiter, 100), HitIntentStatus::Committed);
    assert_eq!(send(&mut arbiter, 2), HitIntentStatus::StaleBelowWindow);
    assert_eq!(arbiter.actor(77).unwrap().current_hp_milli, 60_000);
}

#[test]
fn qa_mc018_unknown_actor_requests_manifest_reconcile() {
    let r = room(0, 0);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 1, 1));

    let ack = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 9999,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 10_000,
        },
        native_apply,
    );
    assert_eq!(ack.status, HitIntentStatus::NeedManifestReconcile);
}

#[test]
fn qa_mc018_invalid_damage_nonce_and_room_mismatch_rejected() {
    let r = room(1, 2);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 1, 1));
    assert!(arbiter.register_actor(actor(12, 1, 100_000, 1)));

    let zero_dmg = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 12,
                phase_epoch: 1,
                sender_seq: 1,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 0,
        },
        native_apply,
    );
    assert_eq!(zero_dmg.status, HitIntentStatus::RejectedInvalidDamage);

    let bad_nonce = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: 0xDEAD,
                owner_term: 1,
                actor_guid: 12,
                phase_epoch: 1,
                sender_seq: 2,
            },
            room: r,
            attacker_peer: 2,
            damage_milli: 10_000,
        },
        native_apply,
    );
    assert_eq!(bad_nonce.status, HitIntentStatus::RejectedNonceMismatch);

    let bad_room = arbiter.process_hit_intent(
        HitIntent {
            key: HitIntentKey {
                sender_nonce: handshake().remote_nonce,
                owner_term: 1,
                actor_guid: 12,
                phase_epoch: 1,
                sender_seq: 3,
            },
            room: room(9, 9),
            attacker_peer: 2,
            damage_milli: 10_000,
        },
        native_apply,
    );
    assert_eq!(bad_room.status, HitIntentStatus::RejectedRoomMismatch);
}

#[test]
fn qa_mc018_bench_routing_coalescing_and_additive_combat_latency() {
    const ITERS: usize = 1000;
    let mut route_ns = Vec::with_capacity(ITERS);
    let mut combat_ns = Vec::with_capacity(ITERS);
    let mut total_coalesced = 0u64;
    let mut max_hwm_pkts = 0usize;

    for iter in 0..ITERS {
        let t0 = Instant::now();
        let mut router = PriorityPacketRouter::new();
        for s in 0u64..40 {
            router.enqueue(RoutedPacket {
                lane: TrafficLane::SnapshotStream,
                coalesce_key: (s % 8) + 1,
                seq: s,
                enqueued_ms: s,
                payload: vec![0x04; 64],
            });
        }
        router.enqueue(RoutedPacket {
            lane: TrafficLane::CriticalControl,
            coalesce_key: 0,
            seq: iter as u64,
            enqueued_ms: 41,
            payload: vec![0x01; 48],
        });
        router.enqueue(RoutedPacket {
            lane: TrafficLane::ReliableEvent,
            coalesce_key: 0,
            seq: iter as u64,
            enqueued_ms: 42,
            payload: vec![0x02; 32],
        });
        let batch = router.drain_batch(16, 2048);
        route_ns.push(t0.elapsed().as_nanos());
        assert_eq!(batch[0].lane, TrafficLane::CriticalControl);
        assert_eq!(batch[1].lane, TrafficLane::ReliableEvent);
        let st = router.stats();
        total_coalesced += st.coalesced_snapshots;
        max_hwm_pkts = max_hwm_pkts.max(st.high_water_packets);
        assert_eq!(st.dropped_critical, 0);
        assert_eq!(st.dropped_reliable, 0);
    }

    let r = room(2, 2);
    let mut arbiter = AdditiveCombatArbiter::new();
    assert!(arbiter.activate_room(handshake(), r, 1, 1));
    assert!(arbiter.register_actor(actor(500, 1, 10_000_000, 1)));
    for seq in 1..=(ITERS as u64) {
        let t0 = Instant::now();
        let ack = arbiter.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: handshake().remote_nonce,
                    owner_term: 1,
                    actor_guid: 500,
                    phase_epoch: 1,
                    sender_seq: seq,
                },
                room: r,
                attacker_peer: 2,
                damage_milli: 1_000,
            },
            native_apply,
        );
        combat_ns.push(t0.elapsed().as_nanos());
        assert_eq!(ack.status, HitIntentStatus::Committed);
    }

    route_ns.sort_unstable();
    combat_ns.sort_unstable();
    println!(
        "[BENCH][MC-018] priority_router_40snap+2crit (N={}): p50={:.2}us p95={:.2}us p99={:.2}us | coalesced={} (80.0%) hwm_pkts={}",
        ITERS,
        percentile_us(&route_ns, 50, 100),
        percentile_us(&route_ns, 95, 100),
        percentile_us(&route_ns, 99, 100),
        total_coalesced,
        max_hwm_pkts,
    );
    println!(
        "[BENCH][MC-018] additive_combat_intent (N={}): p50={:.2}us p95={:.2}us p99={:.2}us",
        ITERS,
        percentile_us(&combat_ns, 50, 100),
        percentile_us(&combat_ns, 95, 100),
        percentile_us(&combat_ns, 99, 100),
    );
    assert_eq!(total_coalesced, (ITERS as u64) * 32);
    assert!(max_hwm_pkts <= 10);
}
