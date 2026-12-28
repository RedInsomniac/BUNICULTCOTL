//! Bounded read-only legacy COTLMP v0.9.4 (`0x173495`) relay payload reader and shadow translator.
//!
//! Derived from read-only MIT reference checkout (`XDinka/cult_of_the_lamb_co-op_anything` v0.9.4
//! + local Performance patches A–H, Copyright 2025-2026 COTLMP contributors, MIT License).
//!
//! Scope (M2 first slice — `MC-003`):
//! - Read-only observation only; never emits `MCP2` frames or game mutations.
//! - Supports the combat & room lifecycle slice (`RunStart`, `EnemyHealth`, `Place`,
//!   `EnemySnapshot`, `PlayerHit`, `RoomCleared`, `Hello`).
//! - All other `CoopSync.Kind` values return `LegacyRelayPayload::Unsupported` cleanly.
//! - Preserves forwarded sender ID (`uint From`) and marks unrepresentable legacy identity/epoch
//!   fields as `None` (unknown), never invented.

use super::{ProtocolError, HEADER_SIZE, LEGACY_MAGIC, MAX_FRAME_BYTES};

/// Legacy `COTLMPServer.Messages.MessageType.Relay` enum discriminant (`9`).
pub const LEGACY_MSG_RELAY: i32 = 9;

/// Maximum inner relay payload bytes after the 16-byte legacy header and 4-byte forwarded sender ID.
pub const LEGACY_MAX_RELAY_PAYLOAD_BYTES: usize = MAX_FRAME_BYTES - HEADER_SIZE - 4;

/// Hard pre-allocation cap on any single .NET `BinaryReader.ReadString()` field in legacy frames.
pub const LEGACY_MAX_STRING_BYTES: usize = 256;

/// Hard pre-allocation cap on entries in `Kind::EnemyHealth` (wire count is `u8`).
pub const LEGACY_MAX_ENEMY_HEALTH_ENTRIES: usize = 255;

/// Hard pre-allocation cap on entries in `Kind::EnemySnapshot` (wire count is `u8`).
pub const LEGACY_MAX_SNAPSHOT_ENTRIES: usize = 255;

/// Verified `COTLMP.Game.CoopSync.Kind` byte values (v0.9.4 + H).
/// Hard pre-allocation cap on localized dialog strings in `Kind::Dialog`.
pub const LEGACY_MAX_DIALOG_STRING_BYTES: usize = 1024;

/// Hard pre-allocation cap on choice options in `Kind::Dialog (Step::Choice)`.
pub const LEGACY_MAX_DIALOG_OPTIONS: usize = 32;

pub mod legacy_kind {
    pub const RUN_START: u8 = 1;
    pub const ENEMY_HEALTH: u8 = 2;
    pub const PLACE: u8 = 3;
    pub const ENEMY_SNAPSHOT: u8 = 4;
    pub const PLAYER_HIT: u8 = 5;
    pub const ROOM_CLEARED: u8 = 9;
    pub const DIALOG: u8 = 10;
    pub const HELLO: u8 = 17;
    pub const CULT_TIME: u8 = 28;
    pub const SCENE_STEP: u8 = 42;
    pub const RECRUIT: u8 = 43;
    pub const SCENE_PULL: u8 = 44;
    pub const SCENE_STATE: u8 = 45;
    pub const SCENE_HOLD: u8 = 51;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyHeader {
    pub message_type: i32,
    pub sequence: u32,
    pub data_len: i32,
}

/// Decodes the 16-byte legacy `COTLMPServer.Messages.Message` header (`0x173495`).
pub fn decode_legacy_header(frame: &[u8]) -> Result<(LegacyHeader, &[u8]), ProtocolError> {
    if frame.len() < HEADER_SIZE {
        return Err(ProtocolError::TruncatedHeader);
    }
    if frame.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::BoundsExceeded);
    }
    let magic = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    if magic != LEGACY_MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    let message_type = i32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let sequence = u32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]);
    let data_len = i32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]);
    let expected_payload = if data_len < 0 {
        if data_len != -1 {
            return Err(ProtocolError::BoundsExceeded);
        }
        0usize
    } else {
        data_len as usize
    };
    if HEADER_SIZE + expected_payload != frame.len() {
        return Err(ProtocolError::LengthMismatch);
    }
    Ok((
        LegacyHeader {
            message_type,
            sequence,
            data_len,
        },
        &frame[HEADER_SIZE..],
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyRelayEnvelope {
    pub header: LegacyHeader,
    pub message: LegacyRelayMessage,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyRelayMessage {
    /// Forwarded sender ID (`uint From` from server-to-client Relay prefix). `None` if local/outbound.
    pub forwarded_sender_id: Option<u32>,
    pub kind: u8,
    pub payload: LegacyRelayPayload,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyRunStart {
    pub location: i32,
    pub run_id: i32,
    pub grass_dungeon_run: i32,
    pub grass_sozo_progress: i32,
    pub grass_factors: [f32; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyEnemyHealthEntry {
    pub enemy_id: String,
    pub health_fraction: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyEnemyHealth {
    pub run_id: i32,
    pub entries: Vec<LegacyEnemyHealthEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyPlace {
    pub place: String,
    pub owns: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyEnemySnapshotEntry {
    pub enemy_hash_id: i32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub spine_z: f32,
    pub scale_x: f32,
    pub animation: String,
    pub loop_anim: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyEnemySnapshot {
    pub place: String,
    pub entries: Vec<LegacyEnemySnapshotEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyPlayerHit {
    pub place: String,
    pub damage: f32,
    pub loc_x: f32,
    pub loc_y: f32,
    pub attack_type: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyRoomCleared {
    pub run_id: i32,
    pub place: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyHello {
    pub version: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LegacyRelayPayload {
    RunStart(LegacyRunStart),
    EnemyHealth(LegacyEnemyHealth),
    Place(LegacyPlace),
    EnemySnapshot(LegacyEnemySnapshot),
    PlayerHit(LegacyPlayerHit),
    RoomCleared(LegacyRoomCleared),
    Hello(LegacyHello),
    /// Valid legacy frame whose `CoopSync.Kind` is outside the M2 first combat/room lifecycle slice.
    Unsupported { kind: u8, body_len: usize },
}

/// Parsed components of a legacy `CoopSync.CurrentPlace()` string:
/// `<scene>#<layer>.<floor>.<stop>@<x>,<y>`.
/// Fields that cannot be parsed from non-dungeon places remain `None` (never invented).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLegacyPlace {
    pub raw: String,
    pub scene: Option<String>,
    pub dungeon_layer: Option<i32>,
    pub dungeon_floor: Option<i32>,
    pub map_stop: Option<i32>,
    pub room_x: Option<i16>,
    pub room_y: Option<i16>,
}

/// Parses a legacy `CurrentPlace()` string without inventing missing coordinates.
pub fn parse_legacy_place(raw: &str) -> ParsedLegacyPlace {
    let mut out = ParsedLegacyPlace {
        raw: raw.to_string(),
        scene: if raw.is_empty() {
            None
        } else {
            Some(raw.to_string())
        },
        dungeon_layer: None,
        dungeon_floor: None,
        map_stop: None,
        room_x: None,
        room_y: None,
    };
    let Some((scene_part, rest)) = raw.split_once('#') else {
        return out;
    };
    let Some((floor_part, coord_part)) = rest.split_once('@') else {
        return out;
    };
    let mut floor_parts = floor_part.split('.');
    let (Some(layer_s), Some(floor_s), Some(stop_s), None) = (
        floor_parts.next(),
        floor_parts.next(),
        floor_parts.next(),
        floor_parts.next(),
    ) else {
        return out;
    };
    let Some((x_s, y_s)) = coord_part.split_once(',') else {
        return out;
    };
    let (Ok(layer), Ok(floor), Ok(stop), Ok(rx), Ok(ry)) = (
        layer_s.parse::<i32>(),
        floor_s.parse::<i32>(),
        stop_s.parse::<i32>(),
        x_s.parse::<i16>(),
        y_s.parse::<i16>(),
    ) else {
        return out;
    };
    out.scene = if scene_part.is_empty() {
        None
    } else {
        Some(scene_part.to_string())
    };
    out.dungeon_layer = Some(layer);
    out.dungeon_floor = Some(floor);
    out.map_stop = Some(stop);
    out.room_x = Some(rx);
    out.room_y = Some(ry);
    out
}

/// Neutral read-only shadow observation produced from a decoded legacy relay message.
///
/// All unrepresentable MCP2 authority/identity fields (`owner_epoch`, `room_gen`,
/// `event_id`, `entity_id`, `incarnation`) are explicitly `None` (unknown), never fabricated.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyShadowObservation {
    pub forwarded_sender_id: Option<u32>,
    pub legacy_kind: u8,
    pub run_id: Option<i32>,
    pub place: Option<ParsedLegacyPlace>,
    /// Legacy v0.9.4 carries no transfer epoch -> always `None`.
    pub owner_epoch: Option<u32>,
    /// Legacy v0.9.4 carries no room generation counter -> always `None`.
    pub room_gen: Option<u32>,
    /// Legacy v0.9.4 carries no canonical `EventId` -> always `None`.
    pub event_id: Option<(u8, u32, u64)>,
    /// Legacy v0.9.4 carries no canonical `u64` `EntityId` -> always `None`.
    pub entity_id: Option<u64>,
    /// Legacy v0.9.4 carries no connection incarnation -> always `None`.
    pub incarnation: Option<u32>,
    pub detail: LegacyShadowDetail,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LegacyShadowDetail {
    RunAnnounced {
        location: i32,
        grass_dungeon_run: i32,
    },
    EnemyHealthBatch {
        entries: Vec<(String, f32)>,
    },
    RoomPlaceClaim {
        claims_owner: bool,
    },
    EnemySnapshotBatch {
        entry_count: usize,
        enemy_hash_ids: Vec<i32>,
    },
    PlayerHitReported {
        damage: f32,
        loc_x: f32,
        loc_y: f32,
        attack_type: i32,
    },
    RoomClearedReported,
    PeerHello {
        version: u8,
    },
    UnsupportedKind {
        kind: u8,
        body_len: usize,
    },
}

/// Translates a decoded legacy relay message into a read-only shadow observation.
/// Preserves `forwarded_sender_id` and marks all unrepresentable MCP2 identity/epoch fields as `None`.
pub fn translate_legacy_relay(msg: &LegacyRelayMessage) -> LegacyShadowObservation {
    let mut obs = LegacyShadowObservation {
        forwarded_sender_id: msg.forwarded_sender_id,
        legacy_kind: msg.kind,
        run_id: None,
        place: None,
        owner_epoch: None,
        room_gen: None,
        event_id: None,
        entity_id: None,
        incarnation: None,
        detail: LegacyShadowDetail::UnsupportedKind {
            kind: msg.kind,
            body_len: 0,
        },
    };
    match &msg.payload {
        LegacyRelayPayload::RunStart(r) => {
            obs.run_id = Some(r.run_id);
            obs.detail = LegacyShadowDetail::RunAnnounced {
                location: r.location,
                grass_dungeon_run: r.grass_dungeon_run,
            };
        }
        LegacyRelayPayload::EnemyHealth(h) => {
            obs.run_id = Some(h.run_id);
            obs.detail = LegacyShadowDetail::EnemyHealthBatch {
                entries: h
                    .entries
                    .iter()
                    .map(|e| (e.enemy_id.clone(), e.health_fraction))
                    .collect(),
            };
        }
        LegacyRelayPayload::Place(p) => {
            obs.place = Some(parse_legacy_place(&p.place));
            obs.detail = LegacyShadowDetail::RoomPlaceClaim {
                claims_owner: p.owns,
            };
        }
        LegacyRelayPayload::EnemySnapshot(s) => {
            obs.place = Some(parse_legacy_place(&s.place));
            obs.detail = LegacyShadowDetail::EnemySnapshotBatch {
                entry_count: s.entries.len(),
                enemy_hash_ids: s.entries.iter().map(|e| e.enemy_hash_id).collect(),
            };
        }
        LegacyRelayPayload::PlayerHit(hit) => {
            obs.place = Some(parse_legacy_place(&hit.place));
            obs.detail = LegacyShadowDetail::PlayerHitReported {
                damage: hit.damage,
                loc_x: hit.loc_x,
                loc_y: hit.loc_y,
                attack_type: hit.attack_type,
            };
        }
        LegacyRelayPayload::RoomCleared(rc) => {
            obs.run_id = Some(rc.run_id);
            obs.place = Some(parse_legacy_place(&rc.place));
            obs.detail = LegacyShadowDetail::RoomClearedReported;
        }
        LegacyRelayPayload::Hello(h) => {
            obs.detail = LegacyShadowDetail::PeerHello { version: h.version };
        }
        LegacyRelayPayload::Unsupported { kind, body_len } => {
            obs.detail = LegacyShadowDetail::UnsupportedKind {
                kind: *kind,
                body_len: *body_len,
            };
        }
    }
    obs
}

/// Decodes a full server-to-client forwarded legacy `MessageType.Relay` frame (`0x173495`),
/// preserving the 4-byte LE `forwarded_sender_id` prefix (`COTLMP/Network/Network.cs:377-391`).
pub fn decode_forwarded_relay_frame(frame: &[u8]) -> Result<LegacyRelayEnvelope, ProtocolError> {
    let (header, data) = decode_legacy_header(frame)?;
    if header.message_type != LEGACY_MSG_RELAY {
        return Err(ProtocolError::UnknownOpcode);
    }
    if data.len() <= 4 {
        return Err(ProtocolError::UnexpectedEof);
    }
    let sender_id = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let message = decode_relay_payload(Some(sender_id), &data[4..])?;
    Ok(LegacyRelayEnvelope { header, message })
}

/// Decodes a raw `CoopSync.OnRelay(uint From, byte[] Data)` payload with strict bounds checks.
pub fn decode_relay_payload(
    forwarded_sender_id: Option<u32>,
    payload: &[u8],
) -> Result<LegacyRelayMessage, ProtocolError> {
    if payload.is_empty() {
        return Err(ProtocolError::UnexpectedEof);
    }
    if payload.len() > LEGACY_MAX_RELAY_PAYLOAD_BYTES {
        return Err(ProtocolError::BoundsExceeded);
    }
    let mut r = LegacyReader::new(payload);
    let kind = r.read_u8()?;
    let decoded = match kind {
        legacy_kind::RUN_START => {
            let location = r.read_i32()?;
            let run_id = r.read_i32()?;
            let grass_dungeon_run = r.read_i32()?;
            let grass_sozo_progress = r.read_i32()?;
            let grass_factors = [
                r.read_finite_f32()?,
                r.read_finite_f32()?,
                r.read_finite_f32()?,
                r.read_finite_f32()?,
            ];
            r.ensure_eof()?;
            LegacyRelayPayload::RunStart(LegacyRunStart {
                location,
                run_id,
                grass_dungeon_run,
                grass_sozo_progress,
                grass_factors,
            })
        }
        legacy_kind::ENEMY_HEALTH => {
            let run_id = r.read_i32()?;
            let count = r.read_u8()? as usize;
            if count > LEGACY_MAX_ENEMY_HEALTH_ENTRIES {
                return Err(ProtocolError::BoundsExceeded);
            }
            // Pre-allocation bound: each entry needs at least 1 byte (empty string len) + 4 bytes (f32).
            if r.remaining() < count.saturating_mul(5) {
                return Err(ProtocolError::UnexpectedEof);
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let enemy_id = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
                let health_fraction = r.read_finite_f32()?;
                entries.push(LegacyEnemyHealthEntry {
                    enemy_id,
                    health_fraction,
                });
            }
            r.ensure_eof()?;
            LegacyRelayPayload::EnemyHealth(LegacyEnemyHealth { run_id, entries })
        }
        legacy_kind::PLACE => {
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let owns = r.read_bool()?;
            r.ensure_eof()?;
            LegacyRelayPayload::Place(LegacyPlace { place, owns })
        }
        legacy_kind::ENEMY_SNAPSHOT => {
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let count = r.read_u8()? as usize;
            if count > LEGACY_MAX_SNAPSHOT_ENTRIES {
                return Err(ProtocolError::BoundsExceeded);
            }
            // Pre-allocation bound: each entry needs at least 4 (i32) + 20 (5*f32) + 1 (empty anim) + 1 (bool) = 26 B.
            if r.remaining() < count.saturating_mul(26) {
                return Err(ProtocolError::UnexpectedEof);
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let enemy_hash_id = r.read_i32()?;
                let x = r.read_finite_f32()?;
                let y = r.read_finite_f32()?;
                let z = r.read_finite_f32()?;
                let spine_z = r.read_finite_f32()?;
                let scale_x = r.read_finite_f32()?;
                let animation = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
                let loop_anim = r.read_bool()?;
                entries.push(LegacyEnemySnapshotEntry {
                    enemy_hash_id,
                    x,
                    y,
                    z,
                    spine_z,
                    scale_x,
                    animation,
                    loop_anim,
                });
            }
            r.ensure_eof()?;
            LegacyRelayPayload::EnemySnapshot(LegacyEnemySnapshot { place, entries })
        }
        legacy_kind::PLAYER_HIT => {
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let damage = r.read_finite_f32()?;
            let loc_x = r.read_finite_f32()?;
            let loc_y = r.read_finite_f32()?;
            let attack_type = r.read_i32()?;
            r.ensure_eof()?;
            LegacyRelayPayload::PlayerHit(LegacyPlayerHit {
                place,
                damage,
                loc_x,
                loc_y,
                attack_type,
            })
        }
        legacy_kind::ROOM_CLEARED => {
            let run_id = r.read_i32()?;
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            r.ensure_eof()?;
            LegacyRelayPayload::RoomCleared(LegacyRoomCleared { run_id, place })
        }
        legacy_kind::HELLO => {
            let version = r.read_u8()?;
            r.ensure_eof()?;
            LegacyRelayPayload::Hello(LegacyHello { version })
        }
        other => LegacyRelayPayload::Unsupported {
            kind: other,
            body_len: r.remaining(),
        },
    };
    Ok(LegacyRelayMessage {
        forwarded_sender_id,
        kind,
        payload: decoded,
    })
}

struct LegacyReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> LegacyReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.remaining() < n {
            return Err(ProtocolError::UnexpectedEof);
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_i8(&mut self) -> Result<i8, ProtocolError> {
        Ok(self.read_u8()? as i8)
    }

    fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProtocolError::InvalidEnumValue),
        }
    }

    fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_finite_f32(&mut self) -> Result<f32, ProtocolError> {
        let b = self.read_bytes(4)?;
        let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if !v.is_finite() {
            return Err(ProtocolError::InvalidFloat);
        }
        Ok(v)
    }

    /// Decodes a .NET `BinaryWriter.Write(string)` (7-bit LEB128 byte length + UTF-8).
    fn read_dotnet_string(&mut self, max_bytes: usize) -> Result<String, ProtocolError> {
        let mut len: u32 = 0;
        let mut shift: u32 = 0;
        loop {
            if shift >= 35 {
                return Err(ProtocolError::BoundsExceeded);
            }
            let b = self.read_u8()?;
            len |= ((b & 0x7F) as u32) << shift;
            if (b & 0x80) == 0 {
                break;
            }
            shift += 7;
        }
        let len_usize = len as usize;
        if len_usize > max_bytes {
            return Err(ProtocolError::BoundsExceeded);
        }
        let raw = self.read_bytes(len_usize)?;
        let s = core::str::from_utf8(raw).map_err(|_| ProtocolError::InvalidUtf8)?;
        Ok(s.to_string())
    }

    fn ensure_eof(&self) -> Result<(), ProtocolError> {
        if self.pos != self.buf.len() {
            return Err(ProtocolError::TrailingBytes);
        }
        Ok(())
    }
}


/// Additive M2 Sub-slice 2: Verified read-only decoders for legacy Scene lifecycle
/// (`Dialog=10`, `SceneStep=42`, `ScenePull=44`, `SceneState=45`, `SceneHold=51`) and
/// Cult Clock (`CultTime=28`). Kept additive so M2 Slice 1 callers matching on
/// `LegacyRelayPayload` / `LegacyShadowDetail` remain 100% source-compatible.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyDialogStep {
    Line {
        name_term: String,
        name: String,
        term: String,
        line: String,
    },
    End,
    Choice {
        options: Vec<(String, String)>,
    },
    Highlight {
        partner_pick: i8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyDialog {
    pub place: String,
    pub step: LegacyDialogStep,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyCultTime {
    pub day: i32,
    pub phase: i32,
    pub minutes: f32,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacySceneStepEvent {
    Line = 1,
    Answer = 2,
    End = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySceneStep {
    pub event: LegacySceneStepEvent,
    pub place: String,
    pub key: i32,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyScenePull {
    pub place: String,
    pub x: f32,
    pub y: f32,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacySceneStateEvent {
    SceneOn = 1,
    SceneOff = 2,
    Talk = 3,
    FilmOn = 4,
    FilmOff = 5,
    Ready = 6,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySceneState {
    pub event: LegacySceneStateEvent,
    pub text: String,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySceneHold {
    pub place: String,
    pub holding: bool,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyRecruitStep {
    Start = 1,
    Done = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyRecruit {
    pub step: LegacyRecruitStep,
    pub follower_id: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LegacySceneClockPayload {
    Dialog(LegacyDialog),
    CultTime(LegacyCultTime),
    SceneStep(LegacySceneStep),
    ScenePull(LegacyScenePull),
    SceneState(LegacySceneState),
    SceneHold(LegacySceneHold),
    Recruit(LegacyRecruit),
    NotInSceneClockSlice { kind: u8, body_len: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacySceneClockMessage {
    pub forwarded_sender_id: Option<u32>,
    pub kind: u8,
    pub payload: LegacySceneClockPayload,
}

/// Decodes verified MIT v0.9.4 + H Scene & CultClock relay payloads (`Kind` 10, 28, 42, 44, 45, 51)
/// with strict pre-allocation bounds, finite-float validation, and trailing-byte rejection.
pub fn decode_scene_clock_payload(
    forwarded_sender_id: Option<u32>,
    payload: &[u8],
) -> Result<LegacySceneClockMessage, ProtocolError> {
    if payload.is_empty() {
        return Err(ProtocolError::UnexpectedEof);
    }
    if payload.len() > LEGACY_MAX_RELAY_PAYLOAD_BYTES {
        return Err(ProtocolError::BoundsExceeded);
    }
    let mut r = LegacyReader::new(payload);
    let kind = r.read_u8()?;
    let decoded = match kind {
        legacy_kind::DIALOG => {
            let step_raw = r.read_u8()?;
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let step = match step_raw {
                1 => {
                    let name_term = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
                    let name = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
                    let term = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
                    let line = r.read_dotnet_string(LEGACY_MAX_DIALOG_STRING_BYTES)?;
                    LegacyDialogStep::Line {
                        name_term,
                        name,
                        term,
                        line,
                    }
                }
                2 => LegacyDialogStep::End,
                3 => {
                    let count = r.read_u8()? as usize;
                    if count > LEGACY_MAX_DIALOG_OPTIONS {
                        return Err(ProtocolError::BoundsExceeded);
                    }
                    if r.remaining() < count.saturating_mul(2) {
                        return Err(ProtocolError::UnexpectedEof);
                    }
                    let mut options = Vec::with_capacity(count);
                    for _ in 0..count {
                        let opt_term = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
                        let opt_text = r.read_dotnet_string(LEGACY_MAX_DIALOG_STRING_BYTES)?;
                        options.push((opt_term, opt_text));
                    }
                    LegacyDialogStep::Choice { options }
                }
                4 => {
                    let partner_pick = r.read_i8()?;
                    LegacyDialogStep::Highlight { partner_pick }
                }
                _ => return Err(ProtocolError::InvalidEnumValue),
            };
            r.ensure_eof()?;
            LegacySceneClockPayload::Dialog(LegacyDialog { place, step })
        }
        legacy_kind::CULT_TIME => {
            let day = r.read_i32()?;
            let phase = r.read_i32()?;
            let minutes = r.read_finite_f32()?;
            r.ensure_eof()?;
            LegacySceneClockPayload::CultTime(LegacyCultTime {
                day,
                phase,
                minutes,
            })
        }
        legacy_kind::SCENE_STEP => {
            let event = match r.read_u8()? {
                1 => LegacySceneStepEvent::Line,
                2 => LegacySceneStepEvent::Answer,
                3 => LegacySceneStepEvent::End,
                _ => return Err(ProtocolError::InvalidEnumValue),
            };
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let key = r.read_i32()?;
            let value = r.read_i32()?;
            r.ensure_eof()?;
            LegacySceneClockPayload::SceneStep(LegacySceneStep {
                event,
                place,
                key,
                value,
            })
        }
        legacy_kind::SCENE_PULL => {
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let x = r.read_finite_f32()?;
            let y = r.read_finite_f32()?;
            r.ensure_eof()?;
            LegacySceneClockPayload::ScenePull(LegacyScenePull { place, x, y })
        }
        legacy_kind::SCENE_STATE => {
            let event = match r.read_u8()? {
                1 => LegacySceneStateEvent::SceneOn,
                2 => LegacySceneStateEvent::SceneOff,
                3 => LegacySceneStateEvent::Talk,
                4 => LegacySceneStateEvent::FilmOn,
                5 => LegacySceneStateEvent::FilmOff,
                6 => LegacySceneStateEvent::Ready,
                _ => return Err(ProtocolError::InvalidEnumValue),
            };
            let text = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let value = r.read_i32()?;
            r.ensure_eof()?;
            LegacySceneClockPayload::SceneState(LegacySceneState { event, text, value })
        }
        legacy_kind::SCENE_HOLD => {
            let place = r.read_dotnet_string(LEGACY_MAX_STRING_BYTES)?;
            let holding = r.read_bool()?;
            r.ensure_eof()?;
            LegacySceneClockPayload::SceneHold(LegacySceneHold { place, holding })
        }
        legacy_kind::RECRUIT => {
            let step = match r.read_u8()? {
                1 => LegacyRecruitStep::Start,
                2 => LegacyRecruitStep::Done,
                _ => return Err(ProtocolError::InvalidEnumValue),
            };
            let follower_id = r.read_i32()?;
            r.ensure_eof()?;
            LegacySceneClockPayload::Recruit(LegacyRecruit { step, follower_id })
        }
        other => LegacySceneClockPayload::NotInSceneClockSlice {
            kind: other,
            body_len: r.remaining(),
        },
    };
    Ok(LegacySceneClockMessage {
        forwarded_sender_id,
        kind,
        payload: decoded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap_forwarded_relay(seq: u32, sender_id: u32, payload: &[u8]) -> Vec<u8> {
        let data_len = (4 + payload.len()) as i32;
        let mut out = Vec::with_capacity(HEADER_SIZE + 4 + payload.len());
        out.extend_from_slice(&LEGACY_MAGIC.to_le_bytes());
        out.extend_from_slice(&LEGACY_MSG_RELAY.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&sender_id.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn lgv1_run_start_golden_and_translation() {
        // Kind::RunStart(1): location=7, run_id=1001, grass_dungeon_run=5, sozo=2, factors=[1.0, 1.5, 1.25, 2.0]
        let mut payload = vec![legacy_kind::RUN_START];
        payload.extend_from_slice(&7i32.to_le_bytes());
        payload.extend_from_slice(&1001i32.to_le_bytes());
        payload.extend_from_slice(&5i32.to_le_bytes());
        payload.extend_from_slice(&2i32.to_le_bytes());
        for f in [1.0f32, 1.5f32, 1.25f32, 2.0f32] {
            payload.extend_from_slice(&f.to_le_bytes());
        }
        let frame = wrap_forwarded_relay(42, 77, &payload);
        let env = decode_forwarded_relay_frame(&frame).expect("valid RunStart");
        assert_eq!(env.header.sequence, 42);
        assert_eq!(env.message.forwarded_sender_id, Some(77));
        assert_eq!(
            env.message.payload,
            LegacyRelayPayload::RunStart(LegacyRunStart {
                location: 7,
                run_id: 1001,
                grass_dungeon_run: 5,
                grass_sozo_progress: 2,
                grass_factors: [1.0, 1.5, 1.25, 2.0],
            })
        );
        let obs = translate_legacy_relay(&env.message);
        assert_eq!(obs.forwarded_sender_id, Some(77));
        assert_eq!(obs.run_id, Some(1001));
        assert!(obs.owner_epoch.is_none());
        assert!(obs.room_gen.is_none());
        assert!(obs.event_id.is_none());
        assert!(obs.entity_id.is_none());
        assert!(obs.incarnation.is_none());
    }

    #[test]
    fn lgv2_enemy_health_golden_and_translation() {
        // Kind::EnemyHealth(2): run_id=1001, count=1, id="Dungeon1_1#1.2.3@4,-2|Scamp|0", fraction=0.5
        let enemy_id = "Dungeon1_1#1.2.3@4,-2|Scamp|0";
        let mut payload = vec![legacy_kind::ENEMY_HEALTH];
        payload.extend_from_slice(&1001i32.to_le_bytes());
        payload.push(1u8);
        payload.push(enemy_id.len() as u8);
        payload.extend_from_slice(enemy_id.as_bytes());
        payload.extend_from_slice(&0.5f32.to_le_bytes());

        let msg = decode_relay_payload(Some(2), &payload).expect("valid EnemyHealth");
        let obs = translate_legacy_relay(&msg);
        assert_eq!(obs.forwarded_sender_id, Some(2));
        assert_eq!(obs.run_id, Some(1001));
        assert!(obs.entity_id.is_none(), "fuzzy legacy enemy string must not fabricate EntityId");
        assert!(obs.event_id.is_none());
        assert_eq!(
            obs.detail,
            LegacyShadowDetail::EnemyHealthBatch {
                entries: vec![(enemy_id.to_string(), 0.5)],
            }
        );
    }

    #[test]
    fn lgv3_place_golden_dungeon_and_non_dungeon() {
        let place = "Dungeon1_1#1.2.3@4,-2";
        let mut payload = vec![legacy_kind::PLACE, place.len() as u8];
        payload.extend_from_slice(place.as_bytes());
        payload.push(1u8); // owns = true

        let msg = decode_relay_payload(Some(9), &payload).expect("valid Place");
        let obs = translate_legacy_relay(&msg);
        let parsed = obs.place.expect("place parsed");
        assert_eq!(parsed.scene.as_deref(), Some("Dungeon1_1"));
        assert_eq!(parsed.dungeon_layer, Some(1));
        assert_eq!(parsed.dungeon_floor, Some(2));
        assert_eq!(parsed.map_stop, Some(3));
        assert_eq!(parsed.room_x, Some(4));
        assert_eq!(parsed.room_y, Some(-2));
        assert!(obs.owner_epoch.is_none());
        assert!(obs.room_gen.is_none());

        // Non-dungeon scene must leave dungeon coords as None (never invented).
        let base_place = "Base Biome 1";
        let mut p2 = vec![legacy_kind::PLACE, base_place.len() as u8];
        p2.extend_from_slice(base_place.as_bytes());
        p2.push(0u8);
        let obs2 = translate_legacy_relay(&decode_relay_payload(Some(9), &p2).unwrap());
        let parsed2 = obs2.place.unwrap();
        assert_eq!(parsed2.scene.as_deref(), Some("Base Biome 1"));
        assert!(parsed2.room_x.is_none());
        assert!(parsed2.room_y.is_none());
    }

    #[test]
    fn lgv4_enemy_snapshot_golden() {
        let place = "Dungeon1_1#1.1.0@0,0";
        let anim = "run";
        let mut payload = vec![legacy_kind::ENEMY_SNAPSHOT, place.len() as u8];
        payload.extend_from_slice(place.as_bytes());
        payload.push(1u8); // count = 1
        payload.extend_from_slice(&(-12345i32).to_le_bytes());
        for f in [1.0f32, 2.0, 0.0, -0.5, -1.0] {
            payload.extend_from_slice(&f.to_le_bytes());
        }
        payload.push(anim.len() as u8);
        payload.extend_from_slice(anim.as_bytes());
        payload.push(1u8); // loop = true

        let msg = decode_relay_payload(Some(3), &payload).expect("valid EnemySnapshot");
        if let LegacyRelayPayload::EnemySnapshot(snap) = &msg.payload {
            assert_eq!(snap.entries.len(), 1);
            assert_eq!(snap.entries[0].enemy_hash_id, -12345);
            assert_eq!(snap.entries[0].animation, "run");
            assert!(snap.entries[0].loop_anim);
        } else {
            panic!("expected EnemySnapshot");
        }
        let obs = translate_legacy_relay(&msg);
        assert!(obs.entity_id.is_none());
        assert!(obs.owner_epoch.is_none());
    }

    #[test]
    fn lgv5_player_hit_room_cleared_and_hello_golden() {
        let place = "Dungeon1_1#1.1.0@1,2";
        let mut hit = vec![legacy_kind::PLAYER_HIT, place.len() as u8];
        hit.extend_from_slice(place.as_bytes());
        hit.extend_from_slice(&1.0f32.to_le_bytes());
        hit.extend_from_slice(&3.5f32.to_le_bytes());
        hit.extend_from_slice(&(-4.5f32).to_le_bytes());
        hit.extend_from_slice(&0i32.to_le_bytes());
        let hit_msg = decode_relay_payload(Some(5), &hit).expect("valid PlayerHit");
        assert!(matches!(hit_msg.payload, LegacyRelayPayload::PlayerHit(_)));

        let mut cleared = vec![legacy_kind::ROOM_CLEARED];
        cleared.extend_from_slice(&1001i32.to_le_bytes());
        cleared.push(place.len() as u8);
        cleared.extend_from_slice(place.as_bytes());
        let clr_msg = decode_relay_payload(Some(5), &cleared).expect("valid RoomCleared");
        let clr_obs = translate_legacy_relay(&clr_msg);
        assert_eq!(clr_obs.run_id, Some(1001));
        assert_eq!(clr_obs.detail, LegacyShadowDetail::RoomClearedReported);

        let hello_msg = decode_relay_payload(Some(5), &[legacy_kind::HELLO, 1]).expect("valid Hello");
        assert_eq!(hello_msg.payload, LegacyRelayPayload::Hello(LegacyHello { version: 1 }));
    }

    #[test]
    fn legacy_unsupported_truncated_oversized_and_malformed_cases() {
        // Unsupported valid kinds (Dialog=10, CultTime=28, SceneState=45, unknown=250)
        for kind in [10u8, 28u8, 45u8, 250u8] {
            let msg = decode_relay_payload(Some(1), &[kind, 0xAA, 0xBB]).expect("unsupported is non-fatal");
            assert_eq!(
                msg.payload,
                LegacyRelayPayload::Unsupported { kind, body_len: 2 }
            );
        }

        // Truncated payloads
        assert_eq!(decode_relay_payload(Some(1), &[]), Err(ProtocolError::UnexpectedEof));
        assert_eq!(
            decode_relay_payload(Some(1), &[legacy_kind::RUN_START, 1, 2, 3]),
            Err(ProtocolError::UnexpectedEof)
        );
        assert_eq!(
            decode_relay_payload(Some(1), &[legacy_kind::HELLO]),
            Err(ProtocolError::UnexpectedEof)
        );
        // Trailing bytes rejected on supported kinds
        assert_eq!(
            decode_relay_payload(Some(1), &[legacy_kind::HELLO, 1, 0xFF]),
            Err(ProtocolError::TrailingBytes)
        );
        // Invalid bool byte rejected
        assert_eq!(
            decode_relay_payload(Some(1), &[legacy_kind::PLACE, 0, 2]),
            Err(ProtocolError::InvalidEnumValue)
        );
        // NaN float rejected
        let mut nan_hit = vec![legacy_kind::PLAYER_HIT, 0];
        nan_hit.extend_from_slice(&f32::NAN.to_le_bytes());
        nan_hit.extend_from_slice(&0.0f32.to_le_bytes());
        nan_hit.extend_from_slice(&0.0f32.to_le_bytes());
        nan_hit.extend_from_slice(&0i32.to_le_bytes());
        assert_eq!(decode_relay_payload(Some(1), &nan_hit), Err(ProtocolError::InvalidFloat));

        // Oversized payload (> LEGACY_MAX_RELAY_PAYLOAD_BYTES)
        let big = vec![legacy_kind::HELLO; LEGACY_MAX_RELAY_PAYLOAD_BYTES + 1];
        assert_eq!(decode_relay_payload(Some(1), &big), Err(ProtocolError::BoundsExceeded));

        // Oversized .NET 7-bit string length (> LEGACY_MAX_STRING_BYTES = 256 -> 0x81 0x02 = 257)
        let over_str = vec![legacy_kind::PLACE, 0x81, 0x02];
        assert_eq!(decode_relay_payload(Some(1), &over_str), Err(ProtocolError::BoundsExceeded));

        // Truncated forwarded sender ID in outer Relay frame
        let short_relay = wrap_forwarded_relay(1, 99, &[]);
        assert_eq!(
            decode_forwarded_relay_frame(&short_relay),
            Err(ProtocolError::UnexpectedEof)
        );
    }

    fn push_dotnet_str(out: &mut Vec<u8>, s: &str) {
        let mut len = s.len();
        loop {
            let mut byte = (len & 0x7F) as u8;
            len >>= 7;
            if len != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if len == 0 {
                break;
            }
        }
        out.extend_from_slice(s.as_bytes());
    }

    #[test]
    fn lgv6_dialog_all_four_steps_golden() {
        let place = "Base Biome 1";
        // Step::Line (1)
        let mut line = vec![legacy_kind::DIALOG, 1];
        push_dotnet_str(&mut line, place);
        push_dotnet_str(&mut line, "NAMES/Ratau");
        push_dotnet_str(&mut line, "Ratau");
        push_dotnet_str(&mut line, "DIALOG/Intro/0");
        push_dotnet_str(&mut line, "Welcome back, Lamb.");
        let msg = decode_scene_clock_payload(Some(1), &line).expect("valid Dialog::Line");
        assert_eq!(msg.forwarded_sender_id, Some(1));
        assert!(matches!(
            msg.payload,
            LegacySceneClockPayload::Dialog(LegacyDialog {
                step: LegacyDialogStep::Line { .. },
                ..
            })
        ));

        // Step::End (2)
        let mut end = vec![legacy_kind::DIALOG, 2];
        push_dotnet_str(&mut end, place);
        let end_msg = decode_scene_clock_payload(Some(1), &end).expect("valid Dialog::End");
        assert_eq!(
            end_msg.payload,
            LegacySceneClockPayload::Dialog(LegacyDialog {
                place: place.to_string(),
                step: LegacyDialogStep::End,
            })
        );

        // Step::Choice (3)
        let mut choice = vec![legacy_kind::DIALOG, 3];
        push_dotnet_str(&mut choice, place);
        choice.push(2);
        push_dotnet_str(&mut choice, "OPT/Yes");
        push_dotnet_str(&mut choice, "Accept");
        push_dotnet_str(&mut choice, "OPT/No");
        push_dotnet_str(&mut choice, "Decline");
        let ch_msg = decode_scene_clock_payload(Some(2), &choice).expect("valid Dialog::Choice");
        assert_eq!(
            ch_msg.payload,
            LegacySceneClockPayload::Dialog(LegacyDialog {
                place: place.to_string(),
                step: LegacyDialogStep::Choice {
                    options: vec![
                        ("OPT/Yes".to_string(), "Accept".to_string()),
                        ("OPT/No".to_string(), "Decline".to_string()),
                    ],
                },
            })
        );

        // Step::Highlight (4) with negative sbyte (-1 = None)
        let mut hl = vec![legacy_kind::DIALOG, 4];
        push_dotnet_str(&mut hl, place);
        hl.push((-1i8) as u8);
        let hl_msg = decode_scene_clock_payload(Some(2), &hl).expect("valid Dialog::Highlight");
        assert_eq!(
            hl_msg.payload,
            LegacySceneClockPayload::Dialog(LegacyDialog {
                place: place.to_string(),
                step: LegacyDialogStep::Highlight { partner_pick: -1 },
            })
        );
    }

    #[test]
    fn lgv7_cult_time_golden() {
        let mut p = vec![legacy_kind::CULT_TIME];
        p.extend_from_slice(&14i32.to_le_bytes()); // day = 14
        p.extend_from_slice(&2i32.to_le_bytes()); // phase = Afternoon (2)
        p.extend_from_slice(&123.5f32.to_le_bytes()); // minutes
        let msg = decode_scene_clock_payload(Some(1), &p).expect("valid CultTime");
        assert_eq!(
            msg.payload,
            LegacySceneClockPayload::CultTime(LegacyCultTime {
                day: 14,
                phase: 2,
                minutes: 123.5,
            })
        );
    }

    #[test]
    fn lgv8_scene_step_pull_state_hold_golden() {
        let place = "Dungeon1_1#1.2.1@0,1";

        let mut step = vec![legacy_kind::SCENE_STEP, 2]; // Answer
        push_dotnet_str(&mut step, place);
        step.extend_from_slice(&777i32.to_le_bytes());
        step.extend_from_slice(&1i32.to_le_bytes());
        assert_eq!(
            decode_scene_clock_payload(Some(1), &step).unwrap().payload,
            LegacySceneClockPayload::SceneStep(LegacySceneStep {
                event: LegacySceneStepEvent::Answer,
                place: place.to_string(),
                key: 777,
                value: 1,
            })
        );

        let mut pull = vec![legacy_kind::SCENE_PULL];
        push_dotnet_str(&mut pull, place);
        pull.extend_from_slice(&1.5f32.to_le_bytes());
        pull.extend_from_slice(&(-2.25f32).to_le_bytes());
        assert_eq!(
            decode_scene_clock_payload(Some(1), &pull).unwrap().payload,
            LegacySceneClockPayload::ScenePull(LegacyScenePull {
                place: place.to_string(),
                x: 1.5,
                y: -2.25,
            })
        );

        let mut state = vec![legacy_kind::SCENE_STATE, 4]; // FilmOn
        push_dotnet_str(&mut state, "IntroCutscene");
        state.extend_from_slice(&0i32.to_le_bytes());
        assert_eq!(
            decode_scene_clock_payload(Some(1), &state).unwrap().payload,
            LegacySceneClockPayload::SceneState(LegacySceneState {
                event: LegacySceneStateEvent::FilmOn,
                text: "IntroCutscene".to_string(),
                value: 0,
            })
        );

        let mut hold = vec![legacy_kind::SCENE_HOLD];
        push_dotnet_str(&mut hold, place);
        hold.push(1u8);
        assert_eq!(
            decode_scene_clock_payload(Some(1), &hold).unwrap().payload,
            LegacySceneClockPayload::SceneHold(LegacySceneHold {
                place: place.to_string(),
                holding: true,
            })
        );
    }

    #[test]
    fn lgv9_scene_clock_negative_bounds_and_non_slice() {
        // Invalid Dialog step enum (99)
        assert_eq!(
            decode_scene_clock_payload(Some(1), &[legacy_kind::DIALOG, 99, 0]),
            Err(ProtocolError::InvalidEnumValue)
        );
        // Oversized Dialog choice count (33 > LEGACY_MAX_DIALOG_OPTIONS = 32)
        assert_eq!(
            decode_scene_clock_payload(Some(1), &[legacy_kind::DIALOG, 3, 0, 33]),
            Err(ProtocolError::BoundsExceeded)
        );
        // Non-finite CultTime minutes
        let mut bad_time = vec![legacy_kind::CULT_TIME];
        bad_time.extend_from_slice(&1i32.to_le_bytes());
        bad_time.extend_from_slice(&0i32.to_le_bytes());
        bad_time.extend_from_slice(&f32::INFINITY.to_le_bytes());
        assert_eq!(
            decode_scene_clock_payload(Some(1), &bad_time),
            Err(ProtocolError::InvalidFloat)
        );
        // Invalid SceneState event (0 / 7)
        assert_eq!(
            decode_scene_clock_payload(Some(1), &[legacy_kind::SCENE_STATE, 7, 0, 0, 0, 0, 0]),
            Err(ProtocolError::InvalidEnumValue)
        );
        // Non-slice kind returns NotInSceneClockSlice cleanly
        assert_eq!(
            decode_scene_clock_payload(Some(1), &[legacy_kind::HELLO, 1]).unwrap().payload,
            LegacySceneClockPayload::NotInSceneClockSlice {
                kind: legacy_kind::HELLO,
                body_len: 1,
            }
        );
    }


    #[test]
    fn lgv10_recruit_golden_and_invalid() {
        let mut start = vec![legacy_kind::RECRUIT, 1];
        start.extend_from_slice(&42i32.to_le_bytes());
        assert_eq!(
            decode_scene_clock_payload(Some(2), &start).unwrap().payload,
            LegacySceneClockPayload::Recruit(LegacyRecruit {
                step: LegacyRecruitStep::Start,
                follower_id: 42,
            })
        );

        let mut done = vec![legacy_kind::RECRUIT, 2];
        done.extend_from_slice(&42i32.to_le_bytes());
        assert_eq!(
            decode_scene_clock_payload(Some(2), &done).unwrap().payload,
            LegacySceneClockPayload::Recruit(LegacyRecruit {
                step: LegacyRecruitStep::Done,
                follower_id: 42,
            })
        );

        // Invalid step enum (3), truncated, and trailing byte rejected
        assert_eq!(
            decode_scene_clock_payload(Some(2), &[legacy_kind::RECRUIT, 3, 0, 0, 0, 0]),
            Err(ProtocolError::InvalidEnumValue)
        );
        assert_eq!(
            decode_scene_clock_payload(Some(2), &[legacy_kind::RECRUIT, 1, 0, 0]),
            Err(ProtocolError::UnexpectedEof)
        );
        assert_eq!(
            decode_scene_clock_payload(Some(2), &[legacy_kind::RECRUIT, 1, 0, 0, 0, 0, 0xFF]),
            Err(ProtocolError::TrailingBytes)
        );
    }

}
