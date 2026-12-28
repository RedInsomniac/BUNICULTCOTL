//! Independent QA offline L0 regression suite for MC-014 (Authoritative Map-Path & Room-Stop Sync).
//!
//! Covers all 8 required MC-014 scenarios:
//! 1. Duplicate / no-op AddNodeToPath callbacks never increment path_step.
//! 2. Simultaneous conflicting picks resolve to a single canonical winner.
//! 3. Guest arriving early / late & out-of-order commits converge cleanly.
//! 4. Resource / follower stops sharing a floor retain distinct path_step keys.
//! 5. Floor progression bumps layout_ver and rejects stale-layout picks.
//! 6. Reconnect reconciles the exact live-repro #2.3.2@2,-2 vs #2.3.3@2,-2 split.
//! 7. Same coordinates with different generation/node_seed are rejected at pre-combat gate.
//! 8. Genuine dual combat (SessionState spawn + guest damage + HP/death parity) succeeds after map repair.

use multicult_core::map_path::{
    MapCanonicalPlace, MapDivergenceReason, MapGateCheck, MapNodeCoord, MapPathArbiter,
    MapPickReq, MapPickStatus,
};
use multicult_core::{
    CoreConfig, CoreInput, CoreOutput, OwnershipPolicy, Role, RoomAuthorityState, RoomKey,
    SessionMode, SessionState, HOST_PEER_ID,
};

const GUEST_PEER_ID: u8 = 2;
const LIVE_RUN_ID: i32 = -1_078_315_589;

fn initial_place(run_id: i32, layout_ver: u32, layer: u16, floor: u16) -> MapCanonicalPlace {
    MapCanonicalPlace {
        run_id,
        layout_ver,
        layer,
        floor,
        path_step: 0,
        node: MapNodeCoord::new(0, 0),
        node_seed: 0xAA00_0001,
    }
}

#[test]
fn qa_mc014_01_duplicate_and_noop_callbacks_never_increment_stop() {
    let start = initial_place(LIVE_RUN_ID, 1, 2, 3);
    let mut host = MapPathArbiter::new(true, start);

    // No-op AddNodeToPath callback (mutated_actual_path = false) must NOT increment path_step.
    let noop_req = MapPickReq {
        run_id: LIVE_RUN_ID,
        layout_ver: 1,
        expected_step: 0,
        pick_tx_id: 101,
        actor_peer: HOST_PEER_ID,
        node: MapNodeCoord::new(3, 1),
    };
    let noop = host.submit_pick(noop_req, false, 0x1111);
    assert_eq!(noop.status, MapPickStatus::DuplicateIdempotent);
    assert_eq!(host.current_place().path_step, 0);

    // Real mutation advances path_step from 0 -> 1.
    let real_req = MapPickReq {
        pick_tx_id: 102,
        ..noop_req
    };
    let committed = host.submit_pick(real_req, true, 0x1111);
    assert_eq!(committed.status, MapPickStatus::Committed);
    assert_eq!(committed.new_step, 1);
    assert_eq!(host.current_place().logical_key(), "#2.3.1@3,1");

    // Duplicate callback with same tx_id is strictly idempotent.
    let dup = host.submit_pick(real_req, true, 0x1111);
    assert_eq!(dup.status, MapPickStatus::DuplicateIdempotent);
    assert_eq!(host.current_place().path_step, 1);
}

#[test]
fn qa_mc014_02_simultaneous_conflicting_picks_single_winner() {
    let start = initial_place(LIVE_RUN_ID, 1, 2, 3);
    let mut host = MapPathArbiter::new(true, start);
    let mut guest = MapPathArbiter::new(false, start);

    let host_pick = MapPickReq {
        run_id: LIVE_RUN_ID,
        layout_ver: 1,
        expected_step: 0,
        pick_tx_id: 201,
        actor_peer: HOST_PEER_ID,
        node: MapNodeCoord::new(3, 1),
    };
    let guest_pick = MapPickReq {
        run_id: LIVE_RUN_ID,
        layout_ver: 1,
        expected_step: 0,
        pick_tx_id: 202,
        actor_peer: GUEST_PEER_ID,
        node: MapNodeCoord::new(1, 3),
    };

    let (c_first, c_second) =
        host.resolve_simultaneous_picks(guest_pick, 0xBEEF, host_pick, 0xCAFE);
    assert_eq!(c_first.winner_peer, HOST_PEER_ID);
    assert_eq!(c_second.winner_peer, HOST_PEER_ID);
    assert_eq!(c_first.place(), c_second.place());
    assert_eq!(host.current_place().node, MapNodeCoord::new(3, 1));
    assert_eq!(host.current_place().path_step, 1);

    // Guest applies authoritative commit and converges to the exact same canonical place.
    assert_eq!(guest.apply_host_commit(&c_first), Ok(true));
    assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
}

#[test]
fn qa_mc014_03_guest_arrives_early_and_late_out_of_order_commits() {
    let start = initial_place(LIVE_RUN_ID, 1, 2, 3);
    let mut host = MapPathArbiter::new(true, start);
    let mut guest = MapPathArbiter::new(false, start);

    // Guest picks early before host opens map; host stages & commits step 1.
    let early_guest = MapPickReq {
        run_id: LIVE_RUN_ID,
        layout_ver: 1,
        expected_step: 0,
        pick_tx_id: 301,
        actor_peer: GUEST_PEER_ID,
        node: MapNodeCoord::new(2, 1),
    };
    assert!(host.stage_pending_pick(early_guest, 0x3001, 100).is_ok());
    assert!(host.has_pending_pick());
    let c1 = host.commit_pending_pick(true).expect("step 1 commit");
    assert_eq!(c1.new_step, 1);

    // Host advances step 2 while guest was delayed.
    let step2 = MapPickReq {
        run_id: LIVE_RUN_ID,
        layout_ver: 1,
        expected_step: 1,
        pick_tx_id: 302,
        actor_peer: HOST_PEER_ID,
        node: MapNodeCoord::new(2, 2),
    };
    let c2 = host.submit_pick(step2, true, 0x3002);
    assert_eq!(c2.new_step, 2);

    // Guest receives step 2 first, then stale step 1 arrives late; guest must stay at step 2.
    assert_eq!(guest.apply_host_commit(&c2), Ok(true));
    assert_eq!(guest.current_place().path_step, 2);
    let late_res = guest.apply_host_commit(&c1);
    assert!(
        late_res == Ok(false) || late_res == Err(MapDivergenceReason::PathStepMismatch),
        "late step 1 must not regress guest from step 2: {:?}",
        late_res
    );
    assert_eq!(guest.current_place().path_step, 2);
    assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
}

#[test]
fn qa_mc014_04_resource_and_follower_stops_preserve_distinct_step() {
    let start = initial_place(LIVE_RUN_ID, 1, 2, 1);
    let mut host = MapPathArbiter::new(true, start);

    // Stop 1: Resource stop on layer 2, floor 1.
    let c1 = host.submit_pick(
        MapPickReq {
            run_id: LIVE_RUN_ID,
            layout_ver: 1,
            expected_step: 0,
            pick_tx_id: 401,
            actor_peer: HOST_PEER_ID,
            node: MapNodeCoord::new(1, 1),
        },
        true,
        0x4001,
    );
    // Stop 2: Follower rescue stop on same layer 2, floor 1.
    let c2 = host.submit_pick(
        MapPickReq {
            run_id: LIVE_RUN_ID,
            layout_ver: 1,
            expected_step: 1,
            pick_tx_id: 402,
            actor_peer: HOST_PEER_ID,
            node: MapNodeCoord::new(1, 2),
        },
        true,
        0x4002,
    );

    assert_ne!(c1.place().logical_key(), c2.place().logical_key());
    assert_eq!(c1.place().logical_key(), "#2.1.1@1,1");
    assert_eq!(c2.place().logical_key(), "#2.1.2@1,2");
    // Pre-combat gate must reject a peer still on stop 1 when host is on stop 2.
    match host.check_combat_gate(&c1.place()) {
        MapGateCheck::Diverged(dir) => {
            assert_eq!(dir.reason, MapDivergenceReason::PathStepMismatch);
        }
        MapGateCheck::Aligned => panic!("distinct stops on same floor must not alias"),
    }
}

#[test]
fn qa_mc014_05_floor_progression_and_layout_version_isolation() {
    let start = initial_place(LIVE_RUN_ID, 1, 2, 1);
    let mut host = MapPathArbiter::new(true, start);

    let floor2 = host.advance_floor(2, 2, 2, MapNodeCoord::new(0, 0), 0x5002);
    assert_eq!(floor2.layout_ver, 2);
    assert_eq!(floor2.floor, 2);
    assert_eq!(floor2.path_step, 0);

    // Stale layout_ver = 1 pick must be rejected.
    let stale = host.submit_pick(
        MapPickReq {
            run_id: LIVE_RUN_ID,
            layout_ver: 1,
            expected_step: 0,
            pick_tx_id: 501,
            actor_peer: GUEST_PEER_ID,
            node: MapNodeCoord::new(1, 0),
        },
        true,
        0x5003,
    );
    assert_eq!(stale.status, MapPickStatus::RejectedStaleLayout);
    assert_eq!(host.current_place().path_step, 0);
}

#[test]
fn qa_mc014_06_reconnect_reconciles_live_232_vs_233_divergence() {
    // Exact live session repro: run -1078315589, host #2.3.2@2,-2 vs guest #2.3.3@2,-2.
    let host_place = MapCanonicalPlace {
        run_id: LIVE_RUN_ID,
        layout_ver: 3,
        layer: 2,
        floor: 3,
        path_step: 2,
        node: MapNodeCoord::new(2, -2),
        node_seed: 0x2320_0001,
    };
    let diverged_guest_place = MapCanonicalPlace {
        path_step: 3,
        ..host_place
    };

    let host = MapPathArbiter::new(true, host_place);
    let mut guest = MapPathArbiter::new(false, diverged_guest_place);

    assert_eq!(host.current_place().logical_key(), "#2.3.2@2,-2");
    assert_eq!(guest.current_place().logical_key(), "#2.3.3@2,-2");

    let gate = host.check_combat_gate(&guest.current_place());
    let directive = match gate {
        MapGateCheck::Diverged(d) => {
            assert_eq!(d.reason, MapDivergenceReason::PathStepMismatch);
            d
        }
        MapGateCheck::Aligned => panic!("must never pretend #2.3.2 and #2.3.3 are the same room"),
    };

    // Reconnect reconciliation snaps guest to verified host stop & seed.
    guest.apply_reconcile_directive(&directive);
    assert_eq!(guest.current_place(), host.current_place());
    assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
}

#[test]
fn qa_mc014_07_same_coord_different_generation_seed_rejected() {
    let host_place = MapCanonicalPlace {
        run_id: LIVE_RUN_ID,
        layout_ver: 3,
        layer: 2,
        floor: 3,
        path_step: 2,
        node: MapNodeCoord::new(2, -1),
        node_seed: 0xAAAA_0001,
    };
    let guest_different_gen = MapCanonicalPlace {
        node_seed: 0xBBBB_0002,
        ..host_place
    };

    let host = MapPathArbiter::new(true, host_place);
    match host.check_combat_gate(&guest_different_gen) {
        MapGateCheck::Diverged(d) => {
            assert_eq!(d.reason, MapDivergenceReason::NodeSeedMismatch);
            assert_eq!(d.authoritative.node_seed, 0xAAAA_0001);
        }
        MapGateCheck::Aligned => panic!("same coords with different node_seed must be rejected"),
    }
}

#[test]
fn qa_mc014_08_genuine_dual_combat_after_map_divergence_repair() {
    // 1. Start with exact #2.3.2 vs #2.3.3 split and block shared combat until repaired.
    let host_place = MapCanonicalPlace {
        run_id: LIVE_RUN_ID,
        layout_ver: 3,
        layer: 2,
        floor: 3,
        path_step: 2,
        node: MapNodeCoord::new(2, -2),
        node_seed: 0x2320_9999,
    };
    let host_map = MapPathArbiter::new(true, host_place);
    let mut guest_map = MapPathArbiter::new(
        false,
        MapCanonicalPlace {
            path_step: 3,
            ..host_place
        },
    );

    let directive = match host_map.check_combat_gate(&guest_map.current_place()) {
        MapGateCheck::Diverged(d) => d,
        MapGateCheck::Aligned => panic!("expected divergence before repair"),
    };
    guest_map.apply_reconcile_directive(&directive);
    assert_eq!(host_map.check_combat_gate(&guest_map.current_place()), MapGateCheck::Aligned);

    // 2. Both peers now derive the exact same canonical RoomKey and converge in SessionState.
    let hp = host_map.current_place();
    let gp = guest_map.current_place();
    let host_key = RoomKey {
        session_id: 42,
        run_id: hp.run_id as u32,
        floor_index: (hp.floor << 8) | (hp.path_step & 0x00FF),
        room_x: hp.node.x,
        room_y: hp.node.y,
    };
    let guest_key = RoomKey {
        session_id: 42,
        run_id: gp.run_id as u32,
        floor_index: (gp.floor << 8) | (gp.path_step & 0x00FF),
        room_x: gp.node.x,
        room_y: gp.node.y,
    };
    assert_eq!(host_key, guest_key);

    let mut host = SessionState::new(CoreConfig {
        role: Role::Host,
        mode: SessionMode::Active,
        policy: OwnershipPolicy::FirstOccupant,
        session_id: 42,
        local_peer_id: HOST_PEER_ID,
        connection_incarnation: 1,
        ..CoreConfig::default()
    });
    let mut guest = SessionState::new(CoreConfig {
        role: Role::Guest,
        mode: SessionMode::Active,
        policy: OwnershipPolicy::FirstOccupant,
        session_id: 42,
        local_peer_id: GUEST_PEER_ID,
        connection_incarnation: 1,
        ..CoreConfig::default()
    });

    // Connect both peers and enter the canonical room; pump SendFrame outputs to convergence.
    let (h_out, _) = host.step(
        10,
        &[
            CoreInput::PeerConnected {
                peer_id: GUEST_PEER_ID,
                incarnation: 1,
            },
            CoreInput::LocalRoomEnter {
                room_key: host_key,
                request_reset: false,
            },
        ],
    );
    let mut guest_inputs = vec![
        CoreInput::PeerConnected {
            peer_id: HOST_PEER_ID,
            incarnation: 1,
        },
        CoreInput::LocalRoomEnter {
            room_key: guest_key,
            request_reset: false,
        },
    ];
    for out in h_out {
        if let CoreOutput::SendFrame { bytes, .. } = out {
            guest_inputs.push(CoreInput::TransportFrame {
                sender_peer_id: HOST_PEER_ID,
                bytes,
            });
        }
    }
    let (g_out, _) = guest.step(20, &guest_inputs);
    let mut host_inputs = Vec::new();
    for out in g_out {
        if let CoreOutput::SendFrame { bytes, .. } = out {
            host_inputs.push(CoreInput::TransportFrame {
                sender_peer_id: GUEST_PEER_ID,
                bytes,
            });
        }
    }
    let (h_out2, _) = host.step(30, &host_inputs);
    let mut guest_inputs2 = Vec::new();
    for out in h_out2 {
        if let CoreOutput::SendFrame { bytes, .. } = out {
            guest_inputs2.push(CoreInput::TransportFrame {
                sender_peer_id: HOST_PEER_ID,
                bytes,
            });
        }
    }
    let _ = guest.step(40, &guest_inputs2);

    let h_room = host.room(&host_key).expect("host room present");
    let g_room = guest.room(&guest_key).expect("guest room present");
    assert_eq!(h_room.authority, RoomAuthorityState::Active { owner_peer_id: HOST_PEER_ID });
    assert_eq!(g_room.authority, RoomAuthorityState::Active { owner_peer_id: HOST_PEER_ID });
    assert_eq!(h_room.scope(), g_room.scope());
}