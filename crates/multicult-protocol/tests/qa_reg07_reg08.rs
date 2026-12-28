//! L0 Offline-Pure QA integration tests for REG-07, REG-08, and NET-5 hostile codec fuzzing.
//! Owned by MultiCult QA (MC-006).

use multicult_protocol::{
    decode_frame, encode_frame, opcodes, CombatActionReq, EventId, Hello, Message,
    ProtocolError, RoomOwnerActivate, RoomScope, HEADER_SIZE, MAX_CTRL_QUEUE_BYTES,
    MAX_CTRL_QUEUE_MSGS, MAX_FFI_BATCH_BYTES, MAX_FFI_BATCH_RECORDS, MAX_FRAME_BYTES,
    MAX_RELIABLE_QUEUE_BYTES, MAX_RELIABLE_QUEUE_MSGS, MAX_SNAPSHOT_BATCH_BYTES,
    MAX_SNAPSHOT_QUEUE_BYTES, MAX_SNAPSHOT_QUEUE_MSGS, MCP2_MAGIC_BYTES, PROTOCOL_MAJOR,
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

fn encode_vec(msg: &Message, incarnation: u32) -> Result<Vec<u8>, ProtocolError> {
    let mut buf = Vec::new();
    encode_frame(msg, incarnation, &mut buf)?;
    Ok(buf)
}

#[test]
fn reg08_single_source_bounds_match_section_13() {
    assert_eq!(MCP2_MAGIC_BYTES, [0x4D, 0x43, 0x50, 0x32]);
    assert_eq!(u32::from_le_bytes(MCP2_MAGIC_BYTES), 0x3250_434D);
    assert_eq!(HEADER_SIZE, 16);
    assert_eq!(MAX_FRAME_BYTES, 60_000);
    assert_eq!(MAX_SNAPSHOT_BATCH_BYTES, 1_000);
    assert_eq!(MAX_CTRL_QUEUE_MSGS, 128);
    assert_eq!(MAX_CTRL_QUEUE_BYTES, 524_288);
    assert_eq!(MAX_RELIABLE_QUEUE_MSGS, 512);
    assert_eq!(MAX_RELIABLE_QUEUE_BYTES, 2_097_152);
    assert_eq!(MAX_SNAPSHOT_QUEUE_MSGS, 64);
    assert_eq!(MAX_SNAPSHOT_QUEUE_BYTES, 65_536);
    assert_eq!(MAX_FFI_BATCH_BYTES, 262_144);
    assert_eq!(MAX_FFI_BATCH_RECORDS, 512);
}

#[test]
fn reg07_version_and_flags_fail_closed() {
    let hello = Message::Hello(Hello {
        protocol_minor: 0,
        feature_caps: 1,
        mod_build_hash: 0xDEAD_BEEF_CAFE_BABE,
        game_version: "1.5.26.1058".to_string(),
    });
    let mut raw = encode_vec(&hello, 1).expect("encode hello");
    assert_eq!(&raw[0..4], b"MCP2");

    // Wrong major version fails closed.
    let mut bad_major = raw.clone();
    bad_major[4] = PROTOCOL_MAJOR + 1;
    assert_eq!(decode_frame(&bad_major), Err(ProtocolError::ProtocolMismatch));

    // Unimplemented compression/fragmentation flags fail closed.
    let mut bad_flags = raw.clone();
    bad_flags[6] = 0x01;
    assert_eq!(decode_frame(&bad_flags), Err(ProtocolError::UnsupportedFlags));

    // Pre-Welcome Hello is allowed to carry incarnation 0, while post-handshake frames fail closed.
    raw[12..16].copy_from_slice(&0u32.to_le_bytes());
    assert!(decode_frame(&raw).is_ok());

    let act = Message::RoomOwnerActivate(RoomOwnerActivate {
        room_scope: RoomScope {
            session_id: 1,
            run_id: 1,
            floor_index: 1,
            room_x: 0,
            room_y: 0,
            room_gen: 1,
            owner_epoch: 1,
        },
        active_owner_peer_id: 1,
        committed_snapshot_seq: 1,
    });
    let mut act_raw = encode_vec(&act, 1).expect("encode activate");
    act_raw[12..16].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(decode_frame(&act_raw), Err(ProtocolError::ZeroIncarnation));
}

#[test]
fn reg08_room_owner_activate_0x0106_roundtrip_and_truncation() {
    let msg = Message::RoomOwnerActivate(RoomOwnerActivate {
        room_scope: RoomScope {
            session_id: 0x0102_0304_0506_0708,
            run_id: 7,
            floor_index: 2,
            room_x: -1,
            room_y: 3,
            room_gen: 1,
            owner_epoch: 2,
        },
        active_owner_peer_id: 2,
        committed_snapshot_seq: 42,
    });
    let raw = encode_vec(&msg, 3).expect("encode RoomOwnerActivate");
    assert_eq!(u16::from_le_bytes([raw[8], raw[9]]), opcodes::ROOM_OWNER_ACTIVATE);

    let (hdr, decoded) = decode_frame(&raw).expect("decode RoomOwnerActivate");
    assert_eq!(hdr.incarnation, 3);
    assert_eq!(decoded, msg);

    // Truncated payload must reject cleanly.
    assert!(decode_frame(&raw[..raw.len() - 1]).is_err());
}

#[test]
fn reg08_non_finite_and_excessive_damage_rejected() {
    let make_req = |dmg: f32| {
        Message::CombatActionReq(CombatActionReq {
            event_id: EventId {
                peer_id: 2,
                incarnation: 1,
                event_seq: 1,
            },
            room_scope: RoomScope {
                session_id: 1,
                run_id: 1,
                floor_index: 1,
                room_x: 0,
                room_y: 0,
                room_gen: 1,
                owner_epoch: 1,
            },
            target_entity_id: 100,
            action_kind: 1,
            flags: 0,
            weapon_id: 1,
            suggested_damage: dmg,
        })
    };

    assert_eq!(encode_vec(&make_req(f32::NAN), 1), Err(ProtocolError::InvalidFloat));
    assert_eq!(encode_vec(&make_req(f32::INFINITY), 1), Err(ProtocolError::InvalidFloat));
    assert_eq!(encode_vec(&make_req(-5.0), 1), Err(ProtocolError::BoundsExceeded));
    assert_eq!(encode_vec(&make_req(99_999.0), 1), Err(ProtocolError::BoundsExceeded));
}

#[test]
fn net5_hostile_fuzz_never_panics_and_enforces_frame_cap() {
    // Oversized frame > MAX_FRAME_BYTES rejected before allocation.
    let mut huge = vec![0u8; MAX_FRAME_BYTES + 1];
    huge[0..4].copy_from_slice(&MCP2_MAGIC_BYTES);
    assert_eq!(decode_frame(&huge), Err(ProtocolError::BoundsExceeded));

    // 500 deterministic pseudo-random hostile frames must never panic.
    let mut rng = XorShift64(0x5EED_C0DE_0005_CAFE);
    for i in 0..500usize {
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
        let _ = decode_frame(&buf);
    }
}
