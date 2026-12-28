//! L0 Offline-Pure M2 QA tests: Shadow Mode zero-side-effect invariants,
//! legacy v0.9.4 unsupported/malformed replay checks, and standalone
//! deterministic no-op vs shadow step-cost baseline measurements.
//! Owned by MultiCult QA (MC-006).

use std::time::Instant;

use multicult_core::multicult_protocol::{
    encode_frame,
    legacy::{decode_relay_payload, translate_legacy_relay, LegacyRelayPayload},
    ActorRecord, CombatActionReq, EventId, Hello, Message, RoomScope, HEADER_SIZE,
    MCP2_MAGIC_BYTES, PROTOCOL_MAJOR,
};
use multicult_core::{
    CoreConfig, CoreInput, CoreOutput, OwnershipPolicy, Role, RoomKey, SessionMode, SessionState,
    ShadowObservation, HOST_PEER_ID,
};

struct XorShift64(u64);
impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_u8(&mut self) -> u8 {
        (self.next_u64() & 0xFF) as u8
    }
}

fn encode_vec(msg: &Message, incarnation: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_frame(msg, incarnation, &mut buf).expect("encode_frame");
    buf
}

fn make_shadow_session(role: Role, peer_id: u8) -> SessionState {
    SessionState::new(CoreConfig {
        role,
        mode: SessionMode::Shadow,
        policy: OwnershipPolicy::FirstOccupant,
        session_id: 900,
        local_peer_id: peer_id,
        connection_incarnation: 1,
        ..CoreConfig::default()
    })
}

fn assert_no_active_side_effects(outputs: &[CoreOutput], context: &str) {
    for out in outputs {
        assert!(
            matches!(out, CoreOutput::ShadowDiff { .. }),
            "M2 Shadow invariant violated during {context}: emitted active side-effect {out:?}"
        );
    }
}

fn push_dotnet_str(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let mut len = bytes.len();
    loop {
        let mut byte = (len & 0x7F) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        buf.push(byte);
        if len == 0 {
            break;
        }
    }
    buf.extend_from_slice(bytes);
}

#[test]
fn m2_shadow_emits_zero_frames_or_mutations_under_normal_reordered_and_hostile_inputs() {
    let mut host = make_shadow_session(Role::Host, HOST_PEER_ID);
    let mut guest = make_shadow_session(Role::Guest, 2);
    let rk = RoomKey {
        session_id: 900,
        run_id: 1,
        floor_index: 1,
        room_x: 0,
        room_y: 0,
    };

    // 1. Handshake + RoomEnter + SeedActors + CombatAction + ScenePrepare + CultClockUpdate
    let hello_bytes = encode_vec(
        &Message::Hello(Hello {
            protocol_minor: 0,
            feature_caps: 1,
            mod_build_hash: 1,
            game_version: "1.5.26.1058".to_string(),
        }),
        1,
    );
    let (outs_h1, _) = host.step(
        10,
        &[
            CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: hello_bytes,
            },
            CoreInput::LocalRoomEnter {
                room_key: rk,
                request_reset: false,
            },
            CoreInput::LocalSeedActors {
                room_key: rk,
                actors: vec![ActorRecord {
                    entity_id: 101,
                    archetype_id: 1,
                    hp: 100.0,
                    max_hp: 100.0,
                    pos_x: 0.0,
                    pos_y: 0.0,
                    flags: 0,
                }],
            },
            CoreInput::LocalCombatAction {
                room_key: rk,
                target_entity_id: 101,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 25.0,
            },
            CoreInput::LocalScenePrepare {
                scene_id: 55,
                scene_kind: 1,
                allow_freeze: true,
                timeout_override_ms: 1_000,
            },
            CoreInput::LocalCultClockUpdate {
                day_number: 2,
                day_time_ms: 500,
                season_id: 0,
                phase: 1,
                pause_reason: 0,
                sermon_reset_day: 2,
            },
        ],
    );
    assert_no_active_side_effects(&outs_h1, "host normal shadow flow");

    // 2. Scene timeout in shadow mode must emit ShadowDiff only, never SceneSafeAborted mutation or SendFrame.
    let (outs_h2, _) = host.step(5_000, &[]);
    assert_no_active_side_effects(&outs_h2, "host shadow scene timeout");

    // 3. Duplicate / stale / future combat packets in shadow mode.
    let bad_combat = encode_vec(
        &Message::CombatActionReq(CombatActionReq {
            event_id: EventId {
                peer_id: 2,
                incarnation: 1,
                event_seq: 1,
            },
            room_scope: RoomScope {
                session_id: 900,
                run_id: 1,
                floor_index: 1,
                room_x: 0,
                room_y: 0,
                room_gen: 1,
                owner_epoch: 99, // future epoch
            },
            target_entity_id: 101,
            action_kind: 1,
            flags: 0,
            weapon_id: 1,
            suggested_damage: 50.0,
        }),
        1,
    );
    let (outs_h3, stats_h3) = host.step(
        5_010,
        &[
            CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: bad_combat.clone(),
            },
            CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: bad_combat,
            },
        ],
    );
    assert_no_active_side_effects(&outs_h3, "host shadow future/duplicate frames");
    assert!(stats_h3.drops_future_epoch + stats_h3.drops_duplicate >= 1);

    // 4. 500 hostile NET-5 fuzz frames against both Host and Guest in Shadow mode -> zero active outputs, zero panics.
    let mut rng = XorShift64(0x5AD0_0002_CAFE_BABE);
    for i in 0..500u64 {
        let len = (rng.next_u64() as usize) % 256;
        let mut buf = vec![0u8; len];
        for b in &mut buf {
            *b = rng.next_u8();
        }
        if i % 2 == 0 && len >= HEADER_SIZE {
            buf[0..4].copy_from_slice(&MCP2_MAGIC_BYTES);
            buf[4] = PROTOCOL_MAJOR;
            buf[5] = rng.next_u8() % 3;
            buf[6..8].copy_from_slice(&0u16.to_le_bytes());
            let pay_len = (len - HEADER_SIZE) as u16;
            buf[10..12].copy_from_slice(&pay_len.to_le_bytes());
            buf[12..16].copy_from_slice(&1u32.to_le_bytes());
        }
        let inp = [CoreInput::TransportFrame {
            sender_peer_id: if i % 2 == 0 { 2 } else { HOST_PEER_ID },
            bytes: buf,
        }];
        let (oh, _) = host.step(6_000 + i, &inp);
        let (og, _) = guest.step(6_000 + i, &inp);
        assert_no_active_side_effects(&oh, "host NET-5 hostile shadow fuzz");
        assert_no_active_side_effects(&og, "guest NET-5 hostile shadow fuzz");
    }
}

#[test]
fn m2_shadow_legacy_v094_unsupported_and_malformed_replay() {
    let mut host = make_shadow_session(Role::Host, HOST_PEER_ID);
    let rk = RoomKey {
        session_id: 900,
        run_id: 7,
        floor_index: 2,
        room_x: 4,
        room_y: -2,
    };

    // Supported legacy Place(3) -> verifies unrepresentable fields remain None (never fabricated).
    let mut place_payload = vec![3u8];
    push_dotnet_str(&mut place_payload, "Dungeon1_1#1.2.3@4,-2");
    place_payload.push(1u8); // owns = true
    let place_msg = decode_relay_payload(Some(2), &place_payload).expect("decode Place(3)");
    let place_obs = translate_legacy_relay(&place_msg);
    assert_eq!(place_obs.owner_epoch, None);
    assert_eq!(place_obs.room_gen, None);
    assert_eq!(place_obs.event_id, None);
    assert_eq!(place_obs.entity_id, None);
    assert_eq!(place_obs.incarnation, None);

    // Explicitly unsupported legacy kinds: Dialog(10), CultTime(28), SceneStep(42), Recruit(43),
    // SceneState(45), SceneHold(51), and unknown future kind(250).
    let unsupported_kinds: [u8; 7] = [10, 28, 42, 43, 45, 51, 250];
    let mut inputs = Vec::new();
    inputs.push(CoreInput::ShadowObservation(ShadowObservation::RoomObserved {
        room_key: rk,
        observed_owner_peer_id: 2,
        room_gen_known: None,
        causality_id: 1,
    }));

    for (idx, kind) in unsupported_kinds.iter().enumerate() {
        let raw = [*kind, 0x01, 0x02, 0x03];
        let msg = decode_relay_payload(Some(2), &raw).expect("unsupported kind decodes non-fatally");
        assert!(
            matches!(msg.payload, LegacyRelayPayload::Unsupported { kind: k, body_len: 3 } if k == *kind),
            "expected Unsupported for legacy kind {kind}"
        );
        let tr = translate_legacy_relay(&msg);
        assert_eq!(tr.entity_id, None);
        assert_eq!(tr.owner_epoch, None);
        inputs.push(CoreInput::ShadowObservation(
            ShadowObservation::UnknownLegacyEvent {
                legacy_kind: *kind as u16,
                causality_id: 10 + idx as u64,
            },
        ));
    }

    // Malformed legacy payloads must error cleanly at decoder boundary without panicking.
    assert!(decode_relay_payload(Some(2), &[]).is_err());
    assert!(decode_relay_payload(Some(2), &[3u8, 0x05, b'A']).is_err()); // truncated string
    assert!(decode_relay_payload(Some(2), &[17u8, 1u8, 0xFF]).is_err()); // trailing byte on Hello

    // Feed missing-actor damage observation + unsupported legacy events into Shadow session.
    inputs.push(CoreInput::ShadowObservation(ShadowObservation::DamageObserved {
        room_key: rk,
        entity_id: 9999,
        delta_hp: 15.0,
        post_hp: 0.0,
        source_peer_id: 2,
        causality_id: 99,
    }));

    let (outs, _stats) = host.step(100, &inputs);
    assert_no_active_side_effects(&outs, "legacy v0.9.4 unsupported/malformed shadow replay");
    let counters = host.shadow_counters();
    assert!(counters.observations_total >= 9);
    assert!(counters.unknowns_total >= unsupported_kinds.len() as u64);
    assert!(counters.diffs_emitted >= unsupported_kinds.len() as u64);
}

#[test]
fn m2_shadow_standalone_l0_step_latency_baseline() {
    // Offline L0 measurement of empty no-op step vs shadow combat step vs shadow observation batch
    // over 1,000 steps each. Reports exact p50/p95/p99/max in microseconds (no in-game FPS claims).
    let mut session = make_shadow_session(Role::Host, HOST_PEER_ID);
    let rk = RoomKey {
        session_id: 900,
        run_id: 1,
        floor_index: 1,
        room_x: 0,
        room_y: 0,
    };
    let _ = session.step(
        1,
        &[
            CoreInput::LocalRoomEnter {
                room_key: rk,
                request_reset: false,
            },
            CoreInput::LocalSeedActors {
                room_key: rk,
                actors: vec![ActorRecord {
                    entity_id: 42,
                    archetype_id: 1,
                    hp: 1000.0,
                    max_hp: 1000.0,
                    pos_x: 0.0,
                    pos_y: 0.0,
                    flags: 0,
                }],
            },
        ],
    );

    const N: usize = 1_000;
    let mut noop_ns = Vec::with_capacity(N);
    let mut shadow_combat_ns = Vec::with_capacity(N);
    let mut shadow_obs_ns = Vec::with_capacity(N);

    for i in 0..N {
        let t0 = Instant::now();
        let (outs, _) = session.step(100 + i as u64, &[]);
        noop_ns.push(t0.elapsed().as_nanos() as u64);
        assert_no_active_side_effects(&outs, "baseline noop step");
    }

    for i in 0..N {
        let inp = [CoreInput::LocalCombatAction {
            room_key: rk,
            target_entity_id: 42,
            action_kind: 1,
            flags: 0,
            weapon_id: 1,
            suggested_damage: 1.0,
        }];
        let t0 = Instant::now();
        let (outs, _) = session.step(2_000 + i as u64, &inp);
        shadow_combat_ns.push(t0.elapsed().as_nanos() as u64);
        assert_no_active_side_effects(&outs, "shadow combat step");
    }

    let mut last_stats = None;
    for i in 0..N {
        let cid = 10_000 + i as u64;
        let inp = [
            CoreInput::ShadowObservation(ShadowObservation::ActorObserved {
                room_key: rk,
                entity_id: 42,
                observed_hp: 950.0,
                observed_alive: true,
                identity_known: true,
                causality_id: cid,
            }),
            CoreInput::ShadowObservation(ShadowObservation::DamageObserved {
                room_key: rk,
                entity_id: 42,
                delta_hp: 5.0,
                post_hp: 945.0,
                source_peer_id: 2,
                causality_id: cid + 1,
            }),
            CoreInput::ShadowObservation(ShadowObservation::UnknownLegacyEvent {
                legacy_kind: 28,
                causality_id: cid + 2,
            }),
        ];
        let t0 = Instant::now();
        let (outs, stats) = session.step(4_000 + i as u64, &inp);
        shadow_obs_ns.push(t0.elapsed().as_nanos() as u64);
        last_stats = Some(stats);
        assert_no_active_side_effects(&outs, "shadow observation batch step");
    }

    noop_ns.sort_unstable();
    shadow_combat_ns.sort_unstable();
    shadow_obs_ns.sort_unstable();
    let pct = |v: &[u64], p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
    let us = |ns: u64| (ns as f64) / 1_000.0;

    let st = last_stats.expect("stats");
    let sc = session.shadow_counters();
    eprintln!(
        "[L0-BENCH N={N} profile=debug] baseline_noop_us: p50={:.3} p95={:.3} p99={:.3} max={:.3}",
        us(pct(&noop_ns, 50)),
        us(pct(&noop_ns, 95)),
        us(pct(&noop_ns, 99)),
        us(*noop_ns.last().unwrap()),
    );
    eprintln!(
        "[L0-BENCH N={N} profile=debug] shadow_combat_us: p50={:.3} p95={:.3} p99={:.3} max={:.3}",
        us(pct(&shadow_combat_ns, 50)),
        us(pct(&shadow_combat_ns, 95)),
        us(pct(&shadow_combat_ns, 99)),
        us(*shadow_combat_ns.last().unwrap()),
    );
    eprintln!(
        "[L0-BENCH N={N} profile=debug] shadow_obs_3x_us: p50={:.3} p95={:.3} p99={:.3} max={:.3} | obs={} diffs={} unknowns={} | q_peak_B(rel/snap)={}/{} last_cid={}",
        us(pct(&shadow_obs_ns, 50)),
        us(pct(&shadow_obs_ns, 95)),
        us(pct(&shadow_obs_ns, 99)),
        us(*shadow_obs_ns.last().unwrap()),
        sc.observations_total,
        sc.diffs_emitted,
        sc.unknowns_total,
        st.reliable_queue_peak_bytes,
        st.snapshot_queue_peak_bytes,
        st.last_causality_id,
    );

    // Sanity upper bound for debug build on desktop CPU (< 5 ms p99 even unoptimized).
    assert!(
        pct(&shadow_combat_ns, 99) < 5_000_000,
        "Shadow combat step p99 exceeded 5 ms sanity ceiling: {} ns",
        pct(&shadow_combat_ns, 99)
    );
    assert!(
        pct(&shadow_obs_ns, 99) < 5_000_000,
        "Shadow obs batch step p99 exceeded 5 ms sanity ceiling: {} ns",
        pct(&shadow_obs_ns, 99)
    );
    assert!(pct(&noop_ns, 50) <= pct(&noop_ns, 99));
}

#[test]
fn m2_shadow_scene_freeze_and_cult_clock_divergence_replay() {
    use multicult_core::multicult_protocol::legacy::{
        decode_scene_clock_payload, LegacySceneClockPayload,
    };

    let mut host = make_shadow_session(Role::Host, HOST_PEER_ID);

    // 1. Seed canonical Host cult clock at Day 12, 60_000 ms (still in Shadow mode -> zero active outputs).
    let (outs_seed, _) = host.step(
        10,
        &[CoreInput::LocalCultClockUpdate {
            day_number: 12,
            day_time_ms: 60_000,
            season_id: 0,
            phase: 1,
            pause_reason: 0,
            sermon_reset_day: 12,
        }],
    );
    assert_no_active_side_effects(&outs_seed, "shadow seed cult clock");

    // 2. Decode valid legacy SceneStep(42) Line + Dialog(10) End via MC-003 Sub-slice 2.
    let mut scene_step = vec![42u8, 1u8]; // Kind=SceneStep(42), Event=Line(1)
    push_dotnet_str(&mut scene_step, "Dungeon1_1#1.2.3@4,-2");
    scene_step.extend_from_slice(&77i32.to_le_bytes()); // key
    scene_step.extend_from_slice(&1i32.to_le_bytes());  // value
    let ss_msg = decode_scene_clock_payload(Some(2), &scene_step).expect("decode SceneStep(42)");
    assert!(matches!(ss_msg.payload, LegacySceneClockPayload::SceneStep(_)));

    let mut dialog_end = vec![10u8, 2u8]; // Kind=Dialog(10), Step=End(2)
    push_dotnet_str(&mut dialog_end, "Dungeon1_1#1.2.3@4,-2");
    let dlg_msg = decode_scene_clock_payload(Some(2), &dialog_end).expect("decode Dialog(10)");
    assert!(matches!(dlg_msg.payload, LegacySceneClockPayload::Dialog(_)));

    // 3. Decode valid legacy CultTime(28) showing Day 13 drift vs Host Day 12.
    let mut cult_time = vec![28u8];
    cult_time.extend_from_slice(&13i32.to_le_bytes());
    cult_time.extend_from_slice(&2i32.to_le_bytes());
    cult_time.extend_from_slice(&45.0f32.to_le_bytes());
    let ct_msg = decode_scene_clock_payload(Some(2), &cult_time).expect("decode CultTime(28)");
    let (obs_day, obs_ms) = match ct_msg.payload {
        LegacySceneClockPayload::CultTime(ct) => (ct.day as u32, (ct.minutes * 1_000.0) as u32),
        other => panic!("expected CultTime, got {other:?}"),
    };

    // Negative checks: invalid Dialog enum (99) and NaN CultTime minutes must reject cleanly.
    let mut bad_dlg = vec![10u8, 99u8];
    push_dotnet_str(&mut bad_dlg, "Base Biome 1");
    assert!(decode_scene_clock_payload(Some(2), &bad_dlg).is_err());

    let mut nan_ct = vec![28u8];
    nan_ct.extend_from_slice(&13i32.to_le_bytes());
    nan_ct.extend_from_slice(&1i32.to_le_bytes());
    nan_ct.extend_from_slice(&f32::NAN.to_le_bytes());
    assert!(decode_scene_clock_payload(Some(2), &nan_ct).is_err());

    // 4. Feed prolonged scene stall (REG-03) + day rollover drift (REG-05) into Shadow Host.
    let (outs_div, _) = host.step(
        500,
        &[
            CoreInput::ShadowObservation(ShadowObservation::SceneObserved {
                scene_id: 77,
                observed_active: true,
                elapsed_ms: 16_000,
                causality_id: 501,
            }),
            CoreInput::ShadowObservation(ShadowObservation::ClockObserved {
                day_number: obs_day,
                day_time_ms: obs_ms,
                source_peer_id: 2,
                causality_id: 502,
            }),
        ],
    );
    assert_no_active_side_effects(&outs_div, "shadow scene stall + cult clock divergence");

    let counters = host.shadow_counters();
    assert!(counters.scene_diffs >= 1, "expected >= 1 scene stall diff, got {}", counters.scene_diffs);
    assert!(counters.clock_diffs >= 1, "expected >= 1 cult clock divergence diff, got {}", counters.clock_diffs);
    assert!(counters.diffs_emitted >= 2);
}
