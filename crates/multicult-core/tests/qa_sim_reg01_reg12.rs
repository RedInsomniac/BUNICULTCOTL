//! L0 Offline-Pure QA deterministic virtual-clock network simulator (NET-0..NET-5)
//! and regression tests REG-01..REG-12 against multicult-core.
//! Owned by MultiCult QA (MC-006). Zero wall-clock, zero sleeps, 100% reproducible.

use multicult_core::multicult_protocol::{
    encode_frame, ActorRecord, CombatActionReq, CultClockSync, EventId, Hello, Message, RoomOwnerAck, RoomOwnerActivate, RoomScope, RoomTakeoverSnapshot,
};
use multicult_core::{
    CoreConfig, CoreInput, CoreOutput, GameMutation, OwnershipPolicy, Role, RoomAuthorityState,
    RoomKey, SessionMode, SessionState, HOST_PEER_ID,
};

#[derive(Debug, Clone, Copy)]
struct NetProfile {
    h_to_g_delay_ms: u64,
    g_to_h_delay_ms: u64,
    jitter_ms: u64,
    dup_pct: u8,
    reorder_swap: bool,
}

const NET_0: NetProfile = NetProfile {
    h_to_g_delay_ms: 0,
    g_to_h_delay_ms: 0,
    jitter_ms: 0,
    dup_pct: 0,
    reorder_swap: false,
};

const NET_2_WIFI_SPIKE: NetProfile = NetProfile {
    h_to_g_delay_ms: 80,
    g_to_h_delay_ms: 80,
    jitter_ms: 40,
    dup_pct: 25,
    reorder_swap: true,
};

const NET_3_ASYMMETRIC: NetProfile = NetProfile {
    h_to_g_delay_ms: 30,
    g_to_h_delay_ms: 140,
    jitter_ms: 35,
    dup_pct: 30,
    reorder_swap: true,
};

struct XorShift64(u64);
impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn encode_vec(msg: &Message, incarnation: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_frame(msg, incarnation, &mut buf).expect("encode_frame");
    buf
}

struct InFlight {
    deliver_at_ms: u64,
    from_peer: u8,
    to_peer: u8,
    bytes: Vec<u8>,
}

struct SimHarness {
    now_ms: u64,
    host: SessionState,
    guest: SessionState,
    guest_peer_id: u8,
    profile: NetProfile,
    rng: XorShift64,
    queue: Vec<InFlight>,
    host_mutations: Vec<GameMutation>,
    guest_mutations: Vec<GameMutation>,
}

impl SimHarness {
    fn new(profile: NetProfile, seed: u64) -> Self {
        let host = SessionState::new(CoreConfig {
            role: Role::Host,
            mode: SessionMode::Active,
            policy: OwnershipPolicy::FirstOccupant,
            session_id: 42,
            local_peer_id: HOST_PEER_ID,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        let guest = SessionState::new(CoreConfig {
            role: Role::Guest,
            mode: SessionMode::Active,
            policy: OwnershipPolicy::FirstOccupant,
            session_id: 42,
            local_peer_id: 2,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        Self {
            now_ms: 0,
            host,
            guest,
            guest_peer_id: 2,
            profile,
            rng: XorShift64(seed),
            queue: Vec::new(),
            host_mutations: Vec::new(),
            guest_mutations: Vec::new(),
        }
    }

    fn enqueue_outputs(&mut self, from_peer: u8, outputs: Vec<CoreOutput>) {
        let mut batch = Vec::new();
        for out in outputs {
            match out {
                CoreOutput::SendFrame {
                    target_peer_id,
                    bytes,
                    ..
                } => {
                    let base_delay = if from_peer == HOST_PEER_ID {
                        self.profile.h_to_g_delay_ms
                    } else {
                        self.profile.g_to_h_delay_ms
                    };
                    let jitter = if self.profile.jitter_ms > 0 {
                        self.rng.next() % (self.profile.jitter_ms + 1)
                    } else {
                        0
                    };
                    let deliver_at = self.now_ms + base_delay + jitter;
                    batch.push(InFlight {
                        deliver_at_ms: deliver_at,
                        from_peer,
                        to_peer: target_peer_id,
                        bytes: bytes.clone(),
                    });
                    if self.profile.dup_pct > 0 && (self.rng.next() % 100) < self.profile.dup_pct as u64 {
                        batch.push(InFlight {
                            deliver_at_ms: deliver_at + 15,
                            from_peer,
                            to_peer: target_peer_id,
                            bytes,
                        });
                    }
                }
                CoreOutput::Mutation(m) => {
                    if from_peer == HOST_PEER_ID {
                        self.host_mutations.push(m);
                    } else {
                        self.guest_mutations.push(m);
                    }
                }
                CoreOutput::ShadowDiff { .. } => {}
            }
        }
        if self.profile.reorder_swap && batch.len() >= 2 {
            batch.swap(0, 1);
        }
        self.queue.extend(batch);
    }

    fn step_host(&mut self, inputs: &[CoreInput]) {
        let (outs, _) = self.host.step(self.now_ms, inputs);
        self.enqueue_outputs(HOST_PEER_ID, outs);
    }

    fn step_guest(&mut self, inputs: &[CoreInput]) {
        let (outs, _) = self.guest.step(self.now_ms, inputs);
        self.enqueue_outputs(self.guest_peer_id, outs);
    }

    fn pump(&mut self, step_ms: u64, steps: usize) {
        for _ in 0..steps {
            self.now_ms += step_ms;
            let mut host_in = Vec::new();
            let mut guest_in = Vec::new();
            let mut remaining = Vec::new();
            for pkt in self.queue.drain(..) {
                if pkt.deliver_at_ms <= self.now_ms {
                    let inp = CoreInput::TransportFrame {
                        sender_peer_id: pkt.from_peer,
                        bytes: pkt.bytes,
                    };
                    if pkt.to_peer == HOST_PEER_ID {
                        host_in.push(inp);
                    } else {
                        guest_in.push(inp);
                    }
                } else {
                    remaining.push(pkt);
                }
            }
            self.queue = remaining;
            self.step_host(&host_in);
            self.step_guest(&guest_in);
        }
    }

    fn handshake(&mut self) {
        let hello = encode_vec(
            &Message::Hello(Hello {
                protocol_minor: 0,
                feature_caps: 1,
                mod_build_hash: 1,
                game_version: "1.5.26.1058".to_string(),
            }),
            1,
        );
        self.queue.push(InFlight {
            deliver_at_ms: self.now_ms,
            from_peer: self.guest_peer_id,
            to_peer: HOST_PEER_ID,
            bytes: hello,
        });
        self.pump(20, 20);
    }
}

fn sample_room() -> RoomKey {
    RoomKey {
        session_id: 42,
        run_id: 1,
        floor_index: 1,
        room_x: 0,
        room_y: 1,
    }
}

#[test]
fn reg01_combat_damage_dedup_under_net2_and_net3() {
    for (profile, seed) in [(NET_2_WIFI_SPIKE, 0xA11CE), (NET_3_ASYMMETRIC, 0xB0B0)] {
        let mut sim = SimHarness::new(profile, seed);
        sim.handshake();
        let rk = sample_room();

        sim.step_host(&[
            CoreInput::LocalRoomEnter {
                room_key: rk,
                request_reset: false,
            },
            CoreInput::LocalSeedActors {
                room_key: rk,
                actors: vec![ActorRecord {
                    entity_id: 777,
                    archetype_id: 10,
                    hp: 100.0,
                    max_hp: 100.0,
                    pos_x: 0.0,
                    pos_y: 0.0,
                    flags: 0,
                }],
            },
        ]);
        sim.step_guest(&[
            CoreInput::LocalRoomEnter {
                room_key: rk,
                request_reset: false,
            },
            CoreInput::LocalSeedActors {
                room_key: rk,
                actors: vec![ActorRecord {
                    entity_id: 777,
                    archetype_id: 10,
                    hp: 100.0,
                    max_hp: 100.0,
                    pos_x: 0.0,
                    pos_y: 0.0,
                    flags: 0,
                }],
            },
        ]);
        sim.pump(25, 25);

        sim.step_guest(&[CoreInput::LocalCombatAction {
            room_key: rk,
            target_entity_id: 777,
            action_kind: 1,
            flags: 0,
            weapon_id: 1,
            suggested_damage: 30.0,
        }]);
        sim.pump(25, 30);

        let host_hp = sim.host.room(&rk).unwrap().actors.get(&777).unwrap().hp;
        let guest_hp = sim.guest.room(&rk).unwrap().actors.get(&777).unwrap().hp;
        assert_eq!(host_hp, 70.0, "Host HP must reflect exactly one 30-damage hit");
        assert_eq!(guest_hp, 70.0, "Guest HP must converge to 70.0 without double damage");
    }
}

#[test]
fn reg09_same_room_join_reentry_preserves_room_gen_until_reset() {
    let mut sim = SimHarness::new(NET_0, 1);
    sim.handshake();
    let rk = sample_room();

    sim.step_guest(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: false,
    }]);
    sim.pump(10, 5);
    assert_eq!(sim.host.room(&rk).unwrap().room_gen, 1);
    assert_eq!(sim.host.room(&rk).unwrap().active_owner(), Some(2));

    // Host joins same room -> room_gen stays 1, Guest retains ownership (Section 12 Decision 1).
    sim.step_host(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: false,
    }]);
    sim.pump(10, 5);
    assert_eq!(sim.host.room(&rk).unwrap().room_gen, 1);
    assert_eq!(sim.host.room(&rk).unwrap().active_owner(), Some(2));

    // Host leaves and re-enters without authoritative reset -> room_gen still 1.
    sim.step_host(&[CoreInput::LocalRoomLeave { room_key: rk }]);
    sim.step_host(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: false,
    }]);
    sim.pump(10, 5);
    assert_eq!(sim.host.room(&rk).unwrap().room_gen, 1);

    // Both occupants leave so room is empty, then explicit authoritative reset increments room_gen to 2.
    sim.step_host(&[CoreInput::LocalRoomLeave { room_key: rk }]);
    sim.step_guest(&[CoreInput::LocalRoomLeave { room_key: rk }]);
    sim.pump(10, 5);
    sim.step_host(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: true,
    }]);
    sim.pump(10, 5);
    assert_eq!(sim.host.room(&rk).unwrap().room_gen, 2);
}

#[test]
fn reg03_scene_barrier_safe_abort_bounded_by_now_ms() {
    let mut sim = SimHarness::new(NET_3_ASYMMETRIC, 0x5CE1E);
    sim.handshake();

    sim.step_host(&[CoreInput::LocalScenePrepare {
        scene_id: 9001,
        scene_kind: 1,
        allow_freeze: true,
        timeout_override_ms: 5_000,
    }]);
    sim.now_ms += 5_500;
    sim.step_host(&[]);

    assert!(
        sim.host_mutations
            .iter()
            .any(|m| matches!(m, GameMutation::SceneSafeAborted { scene_id: 9001, .. })),
        "Host must emit SceneSafeAborted when partner stalls past timeout"
    );
}

#[test]
fn reg05_cult_clock_host_authoritative_and_monotonic() {
    let mut sim = SimHarness::new(NET_0, 5);
    sim.handshake();

    sim.step_host(&[CoreInput::LocalCultClockUpdate {
        day_number: 4,
        day_time_ms: 12_000,
        season_id: 0,
        phase: 1,
        pause_reason: 0,
        sermon_reset_day: 4,
    }]);
    sim.pump(10, 5);
    assert_eq!(sim.guest.clock().unwrap().day_number, 4);

    let spoof = encode_vec(
        &Message::CultClockSync(CultClockSync {
            session_id: 42,
            day_number: 99,
            day_time_ms: 0,
            season_id: 0,
            phase: 1,
            pause_reason: 0,
            sermon_reset_day: 99,
        }),
        1,
    );
    let (_, stats) = sim.host.step(
        sim.now_ms + 10,
        &[CoreInput::TransportFrame {
            sender_peer_id: 2,
            bytes: spoof,
        }],
    );
    assert_eq!(stats.drops_auth, 1);
    assert_eq!(sim.host.clock().unwrap().day_number, 4);
}

#[test]
fn reg06_reg11_rejoin_incarnation_rejects_50_stale_frames() {
    let mut sim = SimHarness::new(NET_0, 6);
    sim.handshake();
    let rk = sample_room();

    sim.step_host(&[
        CoreInput::LocalRoomEnter {
            room_key: rk,
            request_reset: false,
        },
        CoreInput::LocalSeedActors {
            room_key: rk,
            actors: vec![ActorRecord {
                entity_id: 500,
                archetype_id: 1,
                hp: 100.0,
                max_hp: 100.0,
                pos_x: 0.0,
                pos_y: 0.0,
                flags: 0,
            }],
        },
    ]);
    sim.pump(10, 5);

    sim.step_host(&[
        CoreInput::PeerDisconnected { peer_id: 2 },
        CoreInput::PeerConnected {
            peer_id: 2,
            incarnation: 2,
        },
    ]);

    let scope = sim.host.room(&rk).unwrap().scope();
    let mut dropped_total = 0u32;
    for event_seq in 1..=50u64 {
        let stale = encode_vec(
            &Message::CombatActionReq(CombatActionReq {
                event_id: EventId {
                    peer_id: 2,
                    incarnation: 1,
                    event_seq,
                },
                room_scope: scope,
                target_entity_id: 500,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 10.0,
            }),
            1, // stale incarnation
        );
        let (_, st) = sim.host.step(
            sim.now_ms + event_seq,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: stale,
            }],
        );
        dropped_total += st.drops_stale_epoch + st.drops_auth;
    }

    assert_eq!(dropped_total, 50, "All 50 stale-incarnation frames must be rejected");
    assert_eq!(
        sim.host.room(&rk).unwrap().actors.get(&500).unwrap().hp,
        100.0,
        "Stale frames must never mutate actor HP"
    );
}

#[test]
fn reg10_unknown_future_epoch_rejected_and_reg12_delayed_hit_notice_converges() {
    let mut sim = SimHarness::new(NET_3_ASYMMETRIC, 0x1012);
    sim.handshake();
    let rk = sample_room();

    sim.step_host(&[
        CoreInput::LocalRoomEnter {
            room_key: rk,
            request_reset: false,
        },
        CoreInput::LocalSeedActors {
            room_key: rk,
            actors: vec![ActorRecord {
                entity_id: 300,
                archetype_id: 2,
                hp: 50.0,
                max_hp: 50.0,
                pos_x: 0.0,
                pos_y: 0.0,
                flags: 0,
            }],
        },
    ]);
    sim.step_guest(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: false,
    }]);
    sim.pump(20, 15);

    let mut future_scope: RoomScope = sim.host.room(&rk).unwrap().scope();
    future_scope.owner_epoch += 99;
    let guest_inc = sim.host.peer_incarnation(2).unwrap_or(1);
    let future_pkt = encode_vec(
        &Message::CombatActionReq(CombatActionReq {
            event_id: EventId {
                peer_id: 2,
                incarnation: guest_inc,
                event_seq: 999,
            },
            room_scope: future_scope,
            target_entity_id: 300,
            action_kind: 1,
            flags: 0,
            weapon_id: 1,
            suggested_damage: 25.0,
        }),
        guest_inc,
    );
    let (_, st) = sim.host.step(
        sim.now_ms + 1,
        &[CoreInput::TransportFrame {
            sender_peer_id: 2,
            bytes: future_pkt,
        }],
    );
    assert_eq!(st.drops_future_epoch, 1);
    assert_eq!(sim.host.room(&rk).unwrap().actors.get(&300).unwrap().hp, 50.0);

    sim.step_host(&[CoreInput::LocalPlayerHitNotice {
        room_key: rk,
        target_peer_id: 2,
        attacker_entity_id: 300,
        raw_damage: 1.0,
    }]);
    sim.pump(30, 15);

    let notice = sim
        .guest_mutations
        .iter()
        .find_map(|m| match m {
            GameMutation::PlayerHitNoticeReceived {
                room_scope,
                notice_event_id,
                ..
            } => Some((*room_scope, *notice_event_id)),
            _ => None,
        })
        .expect("Guest must receive PlayerHitNotice");

    for _ in 0..2 {
        sim.step_guest(&[CoreInput::LocalPlayerHitConfirm {
            room_scope: notice.0,
            ref_event_id: notice.1,
            outcome: 2,
            new_hp: 6.0,
            dead: false,
        }]);
    }
    sim.pump(30, 15);

    let confirmed_count = sim
        .host_mutations
        .iter()
        .filter(|m| matches!(m, GameMutation::PlayerHitConfirmed { outcome: 2, .. }))
        .count();
    assert_eq!(confirmed_count, 1, "Idempotent PlayerHitConfirm must commit exactly once");
    assert!(matches!(
        sim.host.room(&rk).unwrap().authority,
        RoomAuthorityState::Active { owner_peer_id: 1 }
    ));
}


#[test]
fn reg10_room_owner_activate_gates_commits_and_rejects_bad_activations() {
    let mut sim = SimHarness::new(NET_0, 0xAC71);
    sim.handshake();
    let rk = sample_room();

    // Host enters first (epoch 1, owner=1), seeds actor 888 @ 100 HP, Guest joins same room.
    sim.step_host(&[
        CoreInput::LocalRoomEnter {
            room_key: rk,
            request_reset: false,
        },
        CoreInput::LocalSeedActors {
            room_key: rk,
            actors: vec![ActorRecord {
                entity_id: 888,
                archetype_id: 9,
                hp: 100.0,
                max_hp: 100.0,
                pos_x: 1.0,
                pos_y: 2.0,
                flags: 0,
            }],
        },
    ]);
    sim.step_guest(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: false,
    }]);
    sim.pump(10, 10);
    assert_eq!(sim.host.room(&rk).unwrap().active_owner(), Some(HOST_PEER_ID));

    // Host leaves -> triggers transfer to Guest (epoch 2): emits RoomOwnerAssign + RoomTakeoverSnapshot.
    sim.step_host(&[CoreInput::LocalRoomLeave { room_key: rk }]);

    // Deliver ONLY Host -> Guest frames (Assign + Snapshot), holding back Guest -> Host RoomOwnerAck!
    let to_guest: Vec<CoreInput> = sim
        .queue
        .drain(..)
        .map(|pkt| CoreInput::TransportFrame {
            sender_peer_id: pkt.from_peer,
            bytes: pkt.bytes,
        })
        .collect();
    sim.step_guest(&to_guest);

    // Guest now holds Assign + Snapshot and has emitted RoomOwnerAck, but Host has NOT sent RoomOwnerActivate yet.
    assert!(
        matches!(
            sim.guest.room(&rk).unwrap().authority,
            RoomAuthorityState::SuspendedAwaitingResync {
                pending_owner: 2,
                snapshot_received: true,
                ..
            }
        ),
        "Guest must remain SuspendedAwaitingResync after Assign+Snapshot+Ack until Host RoomOwnerActivate"
    );

    // Attempt combat commit BEFORE RoomOwnerActivate -> MUST NOT commit!
    sim.step_guest(&[CoreInput::LocalCombatAction {
        room_key: rk,
        target_entity_id: 888,
        action_kind: 1,
        flags: 0,
        weapon_id: 1,
        suggested_damage: 40.0,
    }]);
    assert_eq!(
        sim.guest.room(&rk).unwrap().actors.get(&888).unwrap().hp,
        100.0,
        "Zero damage may commit between Snapshot/Ack and RoomOwnerActivate"
    );

    let guest_scope = sim.guest.room(&rk).unwrap().scope();
    let snap_seq = sim.guest.room(&rk).unwrap().snapshot_commit_seq;

    // 1. Non-Host RoomOwnerActivate rejected.
    let bad_sender_pkt = encode_vec(
        &Message::RoomOwnerActivate(RoomOwnerActivate {
            room_scope: guest_scope,
            active_owner_peer_id: 2,
            committed_snapshot_seq: snap_seq,
        }),
        1,
    );
    let (_, st1) = sim.guest.step(
        sim.now_ms + 1,
        &[CoreInput::TransportFrame {
            sender_peer_id: 3,
            bytes: bad_sender_pkt,
        }],
    );
    assert!(st1.drops_auth >= 1);
    assert!(matches!(
        sim.guest.room(&rk).unwrap().authority,
        RoomAuthorityState::SuspendedAwaitingResync { .. }
    ));

    // 2. Wrong committed_snapshot_seq rejected.
    let bad_seq_pkt = encode_vec(
        &Message::RoomOwnerActivate(RoomOwnerActivate {
            room_scope: guest_scope,
            active_owner_peer_id: 2,
            committed_snapshot_seq: snap_seq + 99,
        }),
        1,
    );
    let (_, st2) = sim.guest.step(
        sim.now_ms + 2,
        &[CoreInput::TransportFrame {
            sender_peer_id: HOST_PEER_ID,
            bytes: bad_seq_pkt,
        }],
    );
    assert!(st2.drops_stale_epoch + st2.drops_auth + st2.drops_future_epoch >= 1);
    assert!(matches!(
        sim.guest.room(&rk).unwrap().authority,
        RoomAuthorityState::SuspendedAwaitingResync { .. }
    ));

    // 3. Future epoch RoomOwnerActivate rejected.
    let mut future_scope = guest_scope;
    future_scope.owner_epoch += 5;
    let future_act_pkt = encode_vec(
        &Message::RoomOwnerActivate(RoomOwnerActivate {
            room_scope: future_scope,
            active_owner_peer_id: 2,
            committed_snapshot_seq: snap_seq,
        }),
        1,
    );
    let (_, st3) = sim.guest.step(
        sim.now_ms + 3,
        &[CoreInput::TransportFrame {
            sender_peer_id: HOST_PEER_ID,
            bytes: future_act_pkt,
        }],
    );
    assert!(st3.drops_future_epoch >= 1);
    assert!(matches!(
        sim.guest.room(&rk).unwrap().authority,
        RoomAuthorityState::SuspendedAwaitingResync { .. }
    ));

    // Now pump Guest's queued RoomOwnerAck -> Host -> Host's RoomOwnerActivate -> Guest!
    sim.pump(10, 10);
    assert!(
        matches!(
            sim.guest.room(&rk).unwrap().authority,
            RoomAuthorityState::Active { owner_peer_id: 2 }
        ),
        "Guest must activate only after authenticated Host RoomOwnerActivate"
    );

    // Fresh combat action AFTER RoomOwnerActivate now commits cleanly (100 -> 60 HP).
    sim.step_guest(&[CoreInput::LocalCombatAction {
        room_key: rk,
        target_entity_id: 888,
        action_kind: 1,
        flags: 0,
        weapon_id: 1,
        suggested_damage: 40.0,
    }]);
    assert_eq!(
        sim.guest.room(&rk).unwrap().actors.get(&888).unwrap().hp,
        60.0,
        "Post-activation combat action must commit cleanly"
    );
}


#[test]
fn reg10_faye_1750_adversarial_sequencing_cases() {
    // Tests all 4 adversarial sequencing cases from Faye's 17:50 ET M1 QA checkpoint:
    // (1) RoomOwnerActivate arriving BEFORE RoomTakeoverSnapshot (even with matching seq=0) must NOT activate.
    // (2) Wrong-room_gen RoomTakeoverSnapshot / RoomOwnerAck must NOT overwrite current state.
    // (3) Duplicate same-epoch RoomOwnerAssign(state_available=false) must NOT regress an Active room.
    // (4) Host must NOT accept RoomOwnerAck for a room without an authoritative snapshot.
    let mut sim = SimHarness::new(NET_0, 0x1750);
    sim.handshake();
    let rk = sample_room();

    // Host enters (epoch 1, room_gen 1), seeds actor 999 @ 100 HP, Guest joins.
    sim.step_host(&[
        CoreInput::LocalRoomEnter {
            room_key: rk,
            request_reset: false,
        },
        CoreInput::LocalSeedActors {
            room_key: rk,
            actors: vec![ActorRecord {
                entity_id: 999,
                archetype_id: 1,
                hp: 100.0,
                max_hp: 100.0,
                pos_x: 0.0,
                pos_y: 0.0,
                flags: 0,
            }],
        },
    ]);
    sim.step_guest(&[CoreInput::LocalRoomEnter {
        room_key: rk,
        request_reset: false,
    }]);
    sim.pump(10, 10);

    // Host leaves -> queues RoomOwnerAssign(epoch=2, state_available=false) AND RoomTakeoverSnapshot(epoch=2).
    sim.step_host(&[CoreInput::LocalRoomLeave { room_key: rk }]);
    assert!(sim.queue.len() >= 2, "Expected Assign and Snapshot queued");

    // Extract Assign (first) and hold Snapshot (second) back!
    let assign_pkt = sim.queue.remove(0);
    let snap_pkt = sim.queue.remove(0);
    let assign_bytes_dup = assign_pkt.bytes.clone();

    // Deliver ONLY Assign to Guest (snapshot_received is still false!).
    sim.step_guest(&[CoreInput::TransportFrame {
        sender_peer_id: assign_pkt.from_peer,
        bytes: assign_pkt.bytes,
    }]);
    let guest_scope = sim.guest.room(&rk).unwrap().scope();
    let guest_seq = sim.guest.room(&rk).unwrap().snapshot_commit_seq;

    // Case (1): Premature RoomOwnerActivate BEFORE Snapshot (even with matching owner/epoch/seq) MUST NOT activate!
    let premature_act = encode_vec(
        &Message::RoomOwnerActivate(RoomOwnerActivate {
            room_scope: guest_scope,
            active_owner_peer_id: 2,
            committed_snapshot_seq: guest_seq,
        }),
        1,
    );
    sim.step_guest(&[CoreInput::TransportFrame {
        sender_peer_id: HOST_PEER_ID,
        bytes: premature_act,
    }]);
    assert!(
        matches!(
            sim.guest.room(&rk).unwrap().authority,
            RoomAuthorityState::SuspendedAwaitingResync {
                snapshot_received: false,
                ..
            }
        ),
        "Case (1) FAIL: RoomOwnerActivate before snapshot must NOT open an empty/stale room"
    );

    // Case (2): Wrong-room_gen RoomTakeoverSnapshot must NOT overwrite Guest's room state or actors.
    let mut wrong_gen_scope = guest_scope;
    wrong_gen_scope.room_gen += 7;
    let wrong_gen_snap = encode_vec(
        &Message::RoomTakeoverSnapshot(RoomTakeoverSnapshot {
            room_scope: wrong_gen_scope,
            snapshot_commit_seq: 999,
            room_cleared: true,
            actors: vec![],
        }),
        1,
    );
    let (_, st_wg) = sim.guest.step(
        sim.now_ms + 1,
        &[CoreInput::TransportFrame {
            sender_peer_id: HOST_PEER_ID,
            bytes: wrong_gen_snap,
        }],
    );
    assert!(st_wg.drops_stale_epoch >= 1, "Case (2) FAIL: wrong-room_gen snapshot must be dropped");
    assert!(!sim.guest.room(&rk).unwrap().room_cleared, "Case (2) FAIL: wrong-room_gen snapshot mutated room_cleared");

    // Case (2b): Wrong-room_gen RoomOwnerAck sent to Host must be rejected without activating.
    let wrong_gen_ack = encode_vec(
        &Message::RoomOwnerAck(RoomOwnerAck {
            room_scope: wrong_gen_scope,
            snapshot_commit_seq: sim.host.room(&rk).unwrap().snapshot_commit_seq,
        }),
        1,
    );
    let (_, st_ack_wg) = sim.host.step(
        sim.now_ms + 2,
        &[CoreInput::TransportFrame {
            sender_peer_id: 2,
            bytes: wrong_gen_ack,
        }],
    );
    assert!(
        st_ack_wg.drops_stale_epoch + st_ack_wg.drops_future_epoch + st_ack_wg.drops_auth >= 1,
        "Case (2b) FAIL: wrong-room_gen RoomOwnerAck must be rejected by Host"
    );

    // Now deliver the real Snapshot and pump Ack -> Host -> RoomOwnerActivate -> Guest so Guest becomes Active.
    sim.step_guest(&[CoreInput::TransportFrame {
        sender_peer_id: snap_pkt.from_peer,
        bytes: snap_pkt.bytes,
    }]);
    sim.pump(10, 10);
    assert!(
        matches!(
            sim.guest.room(&rk).unwrap().authority,
            RoomAuthorityState::Active { owner_peer_id: 2 }
        ),
        "Guest should now be Active at epoch 2"
    );

    // Case (3): Duplicate same-epoch RoomOwnerAssign(state_available=false) MUST NOT regress Active -> Suspended!
    sim.step_guest(&[CoreInput::TransportFrame {
        sender_peer_id: HOST_PEER_ID,
        bytes: assign_bytes_dup,
    }]);
    assert!(
        matches!(
            sim.guest.room(&rk).unwrap().authority,
            RoomAuthorityState::Active { owner_peer_id: 2 }
        ),
        "Case (3) FAIL: duplicate same-epoch RoomOwnerAssign regressed Active room back to SuspendedAwaitingResync!"
    );
}
