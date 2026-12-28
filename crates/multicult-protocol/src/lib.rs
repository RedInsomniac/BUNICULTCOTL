//! MultiCult wire protocol (`MCP2` + read-only legacy `0x173495` header decoder).
//!
//! Normative schema owned by `MC-003` (`docs/protocol-v0.md` v0.2, Section 12 frozen).
//! Zero external dependencies; explicit checked little-endian binary encoding with
//! pre-allocation bounds enforcement.

/// Literal ASCII wire magic bytes for MCP2: `4D 43 50 32`.
/// Note: if interpreted as a little-endian `u32`, this is `0x3250434D` (not `0x4D435032`).
pub const MCP2_MAGIC_BYTES: [u8; 4] = *b"MCP2";

/// Legacy COTLMP v0.9.4 UDP magic (`0x173495`).
pub const LEGACY_MAGIC: u32 = 0x0017_3495;

/// Normative protocol major version (`MCP2`).
pub const PROTOCOL_MAJOR: u8 = 2;

/// Fixed `MCP2` envelope header size in bytes.
pub const HEADER_SIZE: usize = 16;

/// Maximum wire frame size (bytes), reconciled across protocol and FFI.
pub const MAX_FRAME_BYTES: usize = 60_000;

/// Maximum payload bytes for Control and ReliableEvent frames.
pub const MAX_PAYLOAD_BYTES: usize = MAX_FRAME_BYTES - HEADER_SIZE;

/// Maximum unreliable snapshot frame size (bytes).
pub const MAX_SNAPSHOT_BATCH_BYTES: usize = 1_000;

/// Maximum payload bytes for SnapshotStream frames.
pub const MAX_SNAPSHOT_PAYLOAD_BYTES: usize = MAX_SNAPSHOT_BATCH_BYTES - HEADER_SIZE;

/// Supported header flags bitmask for v2.0 (compression/fragmentation unimplemented).
pub const SUPPORTED_FLAGS: u16 = 0x0000;

/// Maximum finite advisory damage per `CombatActionReq`.
pub const MAX_DAMAGE_PER_EVENT: f32 = 10_000.0;

/// Hard pre-allocation cap on actors per room snapshot/manifest.
pub const MAX_ACTORS_PER_ROOM: usize = 256;

/// Hard pre-allocation cap on UTF-8 game version string bytes in `Hello`.
pub const MAX_GAME_VER_BYTES: usize = 64;

/// Hard pre-allocation cap on entries in unreliable snapshot packets.
pub const MAX_SNAP_ENTRIES: usize = 40;

/// Hard pre-allocation cap on distinct item stacks per cult structure snapshot (MC-012).
pub const MAX_STOCK_ITEMS_PER_STRUCTURE: usize = 64;

/// Hard pre-allocation cap on structures in a bounded manual resync commit (MC-012).
pub const MAX_RESYNC_STRUCTURES: usize = 256;

/// Single-source-of-truth queue and FFI batch hard limits (Section 13 Amendment 3).
/// Bridge-local caps may be stricter, never larger than these ceilings.
pub const MAX_CTRL_QUEUE_MSGS: usize = 128;
pub const MAX_CTRL_QUEUE_BYTES: usize = 512 * 1024;
pub const MAX_RELIABLE_QUEUE_MSGS: usize = 512;
pub const MAX_RELIABLE_QUEUE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_SNAPSHOT_QUEUE_MSGS: usize = 64;
pub const MAX_SNAPSHOT_QUEUE_BYTES: usize = 64 * 1024;
pub const MAX_FFI_BATCH_BYTES: usize = 256 * 1024;
pub const MAX_FFI_BATCH_RECORDS: usize = 512;

pub mod opcodes {
    pub const HELLO: u16 = 0x0001;
    pub const WELCOME: u16 = 0x0002;
    pub const PING: u16 = 0x0003;
    pub const PONG: u16 = 0x0004;
    pub const GOODBYE: u16 = 0x0005;

    pub const ROOM_ENTER_REQ: u16 = 0x0101;
    pub const ROOM_OWNER_ASSIGN: u16 = 0x0102;
    pub const ROOM_TAKEOVER_SNAPSHOT: u16 = 0x0103;
    pub const ROOM_OWNER_ACK: u16 = 0x0104;
    pub const ROOM_LEAVE: u16 = 0x0105;
    pub const ROOM_OWNER_ACTIVATE: u16 = 0x0106;
    pub const MAP_PICK_REQ: u16 = 0x0107;
    pub const MAP_PICK_COMMIT: u16 = 0x0108;
    pub const MAP_STATE_SYNC: u16 = 0x0109;
    pub const MAP_DIVERGENCE_RECONCILE: u16 = 0x010A;

    pub const ENTITY_MANIFEST: u16 = 0x0201;
    pub const ENTITY_SPAWN: u16 = 0x0202;
    pub const ENTITY_DESPAWN: u16 = 0x0203;

    pub const COMBAT_ACTION_REQ: u16 = 0x0301;
    pub const COMBAT_OUTCOME_EVT: u16 = 0x0302;
    pub const PLAYER_HIT_NOTICE: u16 = 0x0303;
    pub const PLAYER_HIT_CONFIRM: u16 = 0x0304;
    pub const ROOM_CLEARED_EVT: u16 = 0x0305;

    pub const SNAP_PLAYERS: u16 = 0x0401;
    pub const SNAP_ENEMIES: u16 = 0x0402;
    pub const SNAP_HAZARDS: u16 = 0x0403;

    pub const SCENE_PREPARE: u16 = 0x0501;
    pub const SCENE_READY: u16 = 0x0502;
    pub const SCENE_START: u16 = 0x0503;
    pub const SCENE_STEP: u16 = 0x0504;
    pub const SCENE_END: u16 = 0x0505;
    pub const SCENE_COMMIT: u16 = 0x0506;
    pub const SCENE_SAFE_ABORT: u16 = 0x0507;

    pub const CULT_CLOCK_SYNC: u16 = 0x0601;
    pub const RECRUIT_EVT: u16 = 0x0602;
    pub const REJOIN_REQUEST: u16 = 0x0603;
    pub const REJOIN_SNAPSHOT: u16 = 0x0604;
    pub const CULT_COLLECT_REQ: u16 = 0x0605;
    pub const CULT_STRUCTURE_SNAPSHOT: u16 = 0x0606;
    pub const RESYNC_REQUEST: u16 = 0x0607;
    pub const RESYNC_COMMIT: u16 = 0x0608;
}

/// Deterministic decode/encode validation errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolError {
    TruncatedHeader,
    BoundsExceeded,
    BadMagic,
    ProtocolMismatch,
    InvalidChannel,
    UnsupportedFlags,
    LengthMismatch,
    SnapshotTooLarge,
    ZeroIncarnation,
    UnknownOpcode,
    InvalidFloat,
    InvalidEntityId,
    InvalidPeerId,
    InvalidEnumValue,
    InvalidUtf8,
    UnexpectedEof,
    TrailingBytes,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    CriticalControl = 0,
    ReliableEvent = 1,
    SnapshotStream = 2,
}

impl Channel {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::CriticalControl),
            1 => Ok(Self::ReliableEvent),
            2 => Ok(Self::SnapshotStream),
            _ => Err(ProtocolError::InvalidChannel),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub protocol_major: u8,
    pub channel: Channel,
    pub flags: u16,
    pub msg_type: u16,
    pub payload_len: u16,
    pub incarnation: u32,
}

/// Canonical 26-byte room scope. `room_gen` is NOT a per-player entry counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RoomScope {
    pub session_id: u64,
    pub run_id: u32,
    pub floor_index: u16,
    pub room_x: i16,
    pub room_y: i16,
    pub room_gen: u32,
    pub owner_epoch: u32,
}

/// Canonical 13-byte idempotency key: `(peer_id, incarnation, event_seq)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventId {
    pub peer_id: u8,
    pub incarnation: u32,
    pub event_seq: u64,
}

/// Canonical 29-byte actor record for manifests and committed takeover snapshots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorRecord {
    pub entity_id: u64,
    pub archetype_id: u32,
    pub hp: f32,
    pub max_hp: f32,
    pub flags: u8,
    pub pos_x: f32,
    pub pos_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnemySnapEntry {
    pub entity_id: u64,
    pub pos_x: f32,
    pub pos_y: f32,
    pub anim_state: u16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HazardSnapEntry {
    pub entity_id: u64,
    pub pos_x: f32,
    pub pos_y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hello {
    pub protocol_minor: u16,
    pub feature_caps: u32,
    pub mod_build_hash: u64,
    pub game_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Welcome {
    pub accepted: bool,
    pub reject_reason: u8,
    pub assigned_peer_id: u8,
    pub assigned_incarnation: u32,
    pub session_id: u64,
    pub negotiated_caps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ping {
    pub ping_seq: u32,
    pub sender_time_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pong {
    pub ping_seq: u32,
    pub echo_time_ms: u64,
    pub responder_time_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Goodbye {
    pub reason_code: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomEnterReq {
    pub event_id: EventId,
    pub transition_id: u64,
    pub session_id: u64,
    pub run_id: u32,
    pub floor_index: u16,
    pub room_x: i16,
    pub room_y: i16,
    pub request_reset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomOwnerAssign {
    pub room_scope: RoomScope,
    pub owner_peer_id: u8,
    pub state_available: bool,
    pub prev_epoch: u32,
    pub causality_transition_id: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoomTakeoverSnapshot {
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
    pub room_cleared: bool,
    pub actors: Vec<ActorRecord>,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MapPickStatus {
    Committed = 0,
    DuplicateIdempotent = 1,
    ConflictResolvedToWinner = 2,
    RejectedStaleRun = 3,
    RejectedStaleLayout = 4,
    RejectedFutureStep = 5,
}

impl MapPickStatus {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::Committed),
            1 => Ok(Self::DuplicateIdempotent),
            2 => Ok(Self::ConflictResolvedToWinner),
            3 => Ok(Self::RejectedStaleRun),
            4 => Ok(Self::RejectedStaleLayout),
            5 => Ok(Self::RejectedFutureStep),
            _ => Err(ProtocolError::InvalidEnumValue),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MapDivergenceReason {
    RunMismatch = 0,
    LayoutVersionMismatch = 1,
    LayerOrFloorMismatch = 2,
    PathStepMismatch = 3,
    NodeCoordMismatch = 4,
    NodeSeedMismatch = 5,
}

impl MapDivergenceReason {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::RunMismatch),
            1 => Ok(Self::LayoutVersionMismatch),
            2 => Ok(Self::LayerOrFloorMismatch),
            3 => Ok(Self::PathStepMismatch),
            4 => Ok(Self::NodeCoordMismatch),
            5 => Ok(Self::NodeSeedMismatch),
            _ => Err(ProtocolError::InvalidEnumValue),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapCanonicalPlaceWire {
    pub run_id: i32,
    pub layout_ver: u32,
    pub layer: u16,
    pub floor: u16,
    pub path_step: u16,
    pub node_x: i16,
    pub node_y: i16,
    pub node_seed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapPickReq {
    pub run_id: i32,
    pub layout_ver: u32,
    pub expected_step: u16,
    pub pick_tx_id: u64,
    pub actor_peer: u8,
    pub node_x: i16,
    pub node_y: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapPickCommit {
    pub place: MapCanonicalPlaceWire,
    pub winner_tx_id: u64,
    pub winner_peer: u8,
    pub status: MapPickStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapStateSync {
    pub place: MapCanonicalPlaceWire,
    pub last_winner_tx_id: u64,
    pub last_winner_peer: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapDivergenceReconcile {
    pub reason: MapDivergenceReason,
    pub authoritative: MapCanonicalPlaceWire,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomOwnerAck {
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
}

/// Host-sent authoritative transfer activation (Section 13 Amendment 2).
/// Receipt of `RoomOwnerAssign` alone does not permit commits; peers enable the
/// new owner epoch only upon receiving this explicit Host activation message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomOwnerActivate {
    pub room_scope: RoomScope,
    pub active_owner_peer_id: u8,
    pub committed_snapshot_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomLeave {
    pub event_id: EventId,
    pub transition_id: u64,
    pub room_scope: RoomScope,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntityManifest {
    pub event_id: EventId,
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
    pub actors: Vec<ActorRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntitySpawn {
    pub event_id: EventId,
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
    pub actor: ActorRecord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityDespawn {
    pub event_id: EventId,
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
    pub entity_id: u64,
    pub reason: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatActionReq {
    pub event_id: EventId,
    pub room_scope: RoomScope,
    pub target_entity_id: u64,
    pub action_kind: u8,
    pub flags: u8,
    pub weapon_id: u16,
    pub suggested_damage: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatOutcomeEvt {
    pub event_id: EventId,
    pub ref_event_id: EventId,
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
    pub target_entity_id: u64,
    pub applied_damage: f32,
    pub new_hp: f32,
    pub outcome_flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerHitNotice {
    pub event_id: EventId,
    pub room_scope: RoomScope,
    pub target_peer_id: u8,
    pub attacker_entity_id: u64,
    pub raw_damage: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerHitConfirm {
    pub event_id: EventId,
    pub ref_event_id: EventId,
    pub room_scope: RoomScope,
    pub outcome: u8,
    pub new_hp: f32,
    pub dead: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomClearedEvt {
    pub event_id: EventId,
    pub room_scope: RoomScope,
    pub snapshot_commit_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapPlayers {
    pub room_scope: RoomScope,
    pub snap_seq: u32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub vel_x: f32,
    pub vel_y: f32,
    pub anim_state: u16,
    pub facing: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapEnemies {
    pub room_scope: RoomScope,
    pub snap_seq: u32,
    pub entries: Vec<EnemySnapEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapHazards {
    pub room_scope: RoomScope,
    pub snap_seq: u32,
    pub entries: Vec<HazardSnapEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenePrepare {
    pub event_id: EventId,
    pub scene_id: u64,
    pub scene_kind: u8,
    pub allow_freeze: bool,
    pub timeout_override_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneReady {
    pub event_id: EventId,
    pub scene_id: u64,
    pub native_ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneStart {
    pub event_id: EventId,
    pub scene_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneStep {
    pub event_id: EventId,
    pub scene_id: u64,
    pub step_kind: u8,
    pub step_index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneEnd {
    pub event_id: EventId,
    pub scene_id: u64,
    pub end_reason: u8,
    pub native_lifecycle_complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneCommit {
    pub event_id: EventId,
    pub scene_id: u64,
    pub native_lifecycle_complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneSafeAbort {
    pub event_id: EventId,
    pub scene_id: u64,
    pub abort_reason: u8,
    pub action: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CultClockSync {
    pub session_id: u64,
    pub day_number: u32,
    pub day_time_ms: u32,
    pub season_id: u8,
    pub phase: u8,
    pub pause_reason: u8,
    pub sermon_reset_day: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecruitEvt {
    pub event_id: EventId,
    pub session_id: u64,
    pub encounter_id: u64,
    pub follower_seed: u64,
    pub stage: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RejoinRequest {
    pub session_id: u64,
    pub last_peer_id: u8,
    pub last_incarnation: u32,
    pub last_seen_commit_seq: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RejoinSnapshot {
    pub session_id: u64,
    pub assigned_peer_id: u8,
    pub new_incarnation: u32,
    pub room_scope: RoomScope,
    pub clock_day: u32,
    pub clock_time_ms: u32,
    pub sermon_reset_day: u32,
    pub room_cleared: bool,
    pub actors: Vec<ActorRecord>,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CultItemStackWire {
    pub item_type: i32,
    pub qty: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CultCollectStatus {
    Applied = 0,
    Duplicate = 1,
    Stale = 2,
    Rejected = 3,
}

impl CultCollectStatus {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::Applied),
            1 => Ok(Self::Duplicate),
            2 => Ok(Self::Stale),
            3 => Ok(Self::Rejected),
            _ => Err(ProtocolError::InvalidEnumValue),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CultResyncScope {
    Cult = 1,
    CombatRoom = 2,
}

impl CultResyncScope {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            1 => Ok(Self::Cult),
            2 => Ok(Self::CombatRoom),
            _ => Err(ProtocolError::InvalidEnumValue),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CultCollectReq {
    pub tx_id: u64,
    pub actor_peer: u8,
    pub structure_id: i32,
    pub structure_type: i32,
    pub expected_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CultStructureSnapshot {
    pub structure_id: i32,
    pub structure_type: i32,
    pub host_rev: u64,
    pub acked_tx_id: u64,
    pub status: CultCollectStatus,
    pub needs_ui_refresh: bool,
    pub stock: Vec<CultItemStackWire>,
    pub granted_to_collector: Vec<CultItemStackWire>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResyncRequest {
    pub scope: CultResyncScope,
    pub requester_peer: u8,
    pub last_known_rev: u64,
    pub room_epoch: u32,
    pub cooldown_token: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResyncCommit {
    pub scope: CultResyncScope,
    pub cult_rev: u64,
    pub clock_day: u32,
    pub clock_minute: u32,
    pub structures: Vec<CultStructureSnapshot>,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Hello(Hello),
    Welcome(Welcome),
    Ping(Ping),
    Pong(Pong),
    Goodbye(Goodbye),
    RoomEnterReq(RoomEnterReq),
    RoomOwnerAssign(RoomOwnerAssign),
    RoomTakeoverSnapshot(RoomTakeoverSnapshot),
    RoomOwnerAck(RoomOwnerAck),
    RoomOwnerActivate(RoomOwnerActivate),
    RoomLeave(RoomLeave),
    EntityManifest(EntityManifest),
    EntitySpawn(EntitySpawn),
    EntityDespawn(EntityDespawn),
    CombatActionReq(CombatActionReq),
    CombatOutcomeEvt(CombatOutcomeEvt),
    PlayerHitNotice(PlayerHitNotice),
    PlayerHitConfirm(PlayerHitConfirm),
    RoomClearedEvt(RoomClearedEvt),
    SnapPlayers(SnapPlayers),
    SnapEnemies(SnapEnemies),
    SnapHazards(SnapHazards),
    ScenePrepare(ScenePrepare),
    SceneReady(SceneReady),
    SceneStart(SceneStart),
    SceneStep(SceneStep),
    SceneEnd(SceneEnd),
    SceneCommit(SceneCommit),
    SceneSafeAbort(SceneSafeAbort),
    CultClockSync(CultClockSync),
    RecruitEvt(RecruitEvt),
    RejoinRequest(RejoinRequest),
    RejoinSnapshot(RejoinSnapshot),
    MapPickReq(MapPickReq),
    MapPickCommit(MapPickCommit),
    MapStateSync(MapStateSync),
    MapDivergenceReconcile(MapDivergenceReconcile),
    CultCollectReq(CultCollectReq),
    CultStructureSnapshot(CultStructureSnapshot),
    ResyncRequest(ResyncRequest),
    ResyncCommit(ResyncCommit),
}

impl Message {
    pub fn channel(&self) -> Channel {
        match self {
            Self::Hello(_)
            | Self::Welcome(_)
            | Self::Ping(_)
            | Self::Pong(_)
            | Self::Goodbye(_)
            | Self::RoomOwnerAssign(_)
            | Self::RoomTakeoverSnapshot(_)
            | Self::RoomOwnerAck(_)
            | Self::RoomOwnerActivate(_)
            | Self::ScenePrepare(_)
            | Self::SceneReady(_)
            | Self::SceneStart(_)
            | Self::SceneEnd(_)
            | Self::SceneCommit(_)
            | Self::SceneSafeAbort(_)
            | Self::RejoinRequest(_)
            | Self::RejoinSnapshot(_)
            | Self::MapPickCommit(_)
            | Self::MapStateSync(_)
            | Self::MapDivergenceReconcile(_)
            | Self::ResyncRequest(_)
            | Self::ResyncCommit(_) => Channel::CriticalControl,
            Self::SnapPlayers(_) | Self::SnapEnemies(_) | Self::SnapHazards(_) => {
                Channel::SnapshotStream
            }
            _ => Channel::ReliableEvent,
        }
    }

    pub fn opcode(&self) -> u16 {
        use opcodes::*;
        match self {
            Self::Hello(_) => HELLO,
            Self::Welcome(_) => WELCOME,
            Self::Ping(_) => PING,
            Self::Pong(_) => PONG,
            Self::Goodbye(_) => GOODBYE,
            Self::RoomEnterReq(_) => ROOM_ENTER_REQ,
            Self::RoomOwnerAssign(_) => ROOM_OWNER_ASSIGN,
            Self::RoomTakeoverSnapshot(_) => ROOM_TAKEOVER_SNAPSHOT,
            Self::RoomOwnerAck(_) => ROOM_OWNER_ACK,
            Self::RoomOwnerActivate(_) => ROOM_OWNER_ACTIVATE,
            Self::RoomLeave(_) => ROOM_LEAVE,
            Self::EntityManifest(_) => ENTITY_MANIFEST,
            Self::EntitySpawn(_) => ENTITY_SPAWN,
            Self::EntityDespawn(_) => ENTITY_DESPAWN,
            Self::CombatActionReq(_) => COMBAT_ACTION_REQ,
            Self::CombatOutcomeEvt(_) => COMBAT_OUTCOME_EVT,
            Self::PlayerHitNotice(_) => PLAYER_HIT_NOTICE,
            Self::PlayerHitConfirm(_) => PLAYER_HIT_CONFIRM,
            Self::RoomClearedEvt(_) => ROOM_CLEARED_EVT,
            Self::SnapPlayers(_) => SNAP_PLAYERS,
            Self::SnapEnemies(_) => SNAP_ENEMIES,
            Self::SnapHazards(_) => SNAP_HAZARDS,
            Self::ScenePrepare(_) => SCENE_PREPARE,
            Self::SceneReady(_) => SCENE_READY,
            Self::SceneStart(_) => SCENE_START,
            Self::SceneStep(_) => SCENE_STEP,
            Self::SceneEnd(_) => SCENE_END,
            Self::SceneCommit(_) => SCENE_COMMIT,
            Self::SceneSafeAbort(_) => SCENE_SAFE_ABORT,
            Self::CultClockSync(_) => CULT_CLOCK_SYNC,
            Self::RecruitEvt(_) => RECRUIT_EVT,
            Self::RejoinRequest(_) => REJOIN_REQUEST,
            Self::RejoinSnapshot(_) => REJOIN_SNAPSHOT,
            Self::MapPickReq(_) => MAP_PICK_REQ,
            Self::MapPickCommit(_) => MAP_PICK_COMMIT,
            Self::MapStateSync(_) => MAP_STATE_SYNC,
            Self::MapDivergenceReconcile(_) => MAP_DIVERGENCE_RECONCILE,
            Self::CultCollectReq(_) => CULT_COLLECT_REQ,
            Self::CultStructureSnapshot(_) => CULT_STRUCTURE_SNAPSHOT,
            Self::ResyncRequest(_) => RESYNC_REQUEST,
            Self::ResyncCommit(_) => RESYNC_COMMIT,
        }
    }
}

// --- Checked LE Cursor ---

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self.pos.checked_add(n).ok_or(ProtocolError::BoundsExceeded)?;
        if end > self.buf.len() {
            return Err(ProtocolError::UnexpectedEof);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProtocolError::InvalidEnumValue),
        }
    }

    fn read_u16(&mut self) -> Result<u16, ProtocolError> {
        let b: [u8; 2] = self.take(2)?.try_into().unwrap();
        Ok(u16::from_le_bytes(b))
    }

    fn read_i16(&mut self) -> Result<i16, ProtocolError> {
        let b: [u8; 2] = self.take(2)?.try_into().unwrap();
        Ok(i16::from_le_bytes(b))
    }

    fn read_u32(&mut self) -> Result<u32, ProtocolError> {
        let b: [u8; 4] = self.take(4)?.try_into().unwrap();
        Ok(u32::from_le_bytes(b))
    }

    fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        let b: [u8; 4] = self.take(4)?.try_into().unwrap();
        Ok(i32::from_le_bytes(b))
    }

    fn read_map_place(&mut self) -> Result<MapCanonicalPlaceWire, ProtocolError> {
        Ok(MapCanonicalPlaceWire {
            run_id: self.read_i32()?,
            layout_ver: self.read_u32()?,
            layer: self.read_u16()?,
            floor: self.read_u16()?,
            path_step: self.read_u16()?,
            node_x: self.read_i16()?,
            node_y: self.read_i16()?,
            node_seed: self.read_u64()?,
        })
    }


    fn read_item_stacks(&mut self) -> Result<Vec<CultItemStackWire>, ProtocolError> {
        let count = usize::from(self.read_u8()?);
        if count > MAX_STOCK_ITEMS_PER_STRUCTURE {
            return Err(ProtocolError::BoundsExceeded);
        }
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            let item_type = self.read_i32()?;
            let qty = self.read_i32()?;
            if qty < 0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            items.push(CultItemStackWire { item_type, qty });
        }
        Ok(items)
    }

    fn read_cult_structure_snapshot(&mut self) -> Result<CultStructureSnapshot, ProtocolError> {
        let structure_id = self.read_i32()?;
        let structure_type = self.read_i32()?;
        let host_rev = self.read_u64()?;
        let acked_tx_id = self.read_u64()?;
        let status = CultCollectStatus::from_u8(self.read_u8()?)?;
        let needs_ui_refresh = self.read_bool()?;
        let stock = self.read_item_stacks()?;
        let granted_to_collector = self.read_item_stacks()?;
        Ok(CultStructureSnapshot {
            structure_id,
            structure_type,
            host_rev,
            acked_tx_id,
            status,
            needs_ui_refresh,
            stock,
            granted_to_collector,
        })
    }

    fn read_u64(&mut self) -> Result<u64, ProtocolError> {
        let b: [u8; 8] = self.take(8)?.try_into().unwrap();
        Ok(u64::from_le_bytes(b))
    }

    fn read_finite_f32(&mut self) -> Result<f32, ProtocolError> {
        let b: [u8; 4] = self.take(4)?.try_into().unwrap();
        let v = f32::from_le_bytes(b);
        if !v.is_finite() {
            return Err(ProtocolError::InvalidFloat);
        }
        Ok(v)
    }

    fn read_damage_f32(&mut self) -> Result<f32, ProtocolError> {
        let v = self.read_finite_f32()?;
        if !(0.0..=MAX_DAMAGE_PER_EVENT).contains(&v) {
            return Err(ProtocolError::BoundsExceeded);
        }
        Ok(v)
    }

    fn read_non_zero_entity(&mut self) -> Result<u64, ProtocolError> {
        let id = self.read_u64()?;
        if id == 0 {
            return Err(ProtocolError::InvalidEntityId);
        }
        Ok(id)
    }

    fn read_room_scope(&mut self) -> Result<RoomScope, ProtocolError> {
        Ok(RoomScope {
            session_id: self.read_u64()?,
            run_id: self.read_u32()?,
            floor_index: self.read_u16()?,
            room_x: self.read_i16()?,
            room_y: self.read_i16()?,
            room_gen: self.read_u32()?,
            owner_epoch: self.read_u32()?,
        })
    }

    fn read_event_id(&mut self) -> Result<EventId, ProtocolError> {
        let peer_id = self.read_u8()?;
        if peer_id == 0 {
            return Err(ProtocolError::InvalidPeerId);
        }
        let incarnation = self.read_u32()?;
        if incarnation == 0 {
            return Err(ProtocolError::ZeroIncarnation);
        }
        let event_seq = self.read_u64()?;
        Ok(EventId {
            peer_id,
            incarnation,
            event_seq,
        })
    }

    fn read_actor(&mut self) -> Result<ActorRecord, ProtocolError> {
        let entity_id = self.read_non_zero_entity()?;
        let archetype_id = self.read_u32()?;
        let hp = self.read_finite_f32()?;
        let max_hp = self.read_finite_f32()?;
        if hp < 0.0 || max_hp <= 0.0 {
            return Err(ProtocolError::BoundsExceeded);
        }
        let flags = self.read_u8()?;
        let pos_x = self.read_finite_f32()?;
        let pos_y = self.read_finite_f32()?;
        Ok(ActorRecord {
            entity_id,
            archetype_id,
            hp,
            max_hp,
            flags,
            pos_x,
            pos_y,
        })
    }

    fn read_actors(&mut self) -> Result<Vec<ActorRecord>, ProtocolError> {
        let count = usize::from(self.read_u16()?);
        if count > MAX_ACTORS_PER_ROOM {
            return Err(ProtocolError::BoundsExceeded);
        }
        // Pre-allocation bounds check against remaining wire bytes (29 B per actor).
        if count.saturating_mul(29) > self.remaining() {
            return Err(ProtocolError::UnexpectedEof);
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.read_actor()?);
        }
        Ok(out)
    }

    fn finish(self) -> Result<(), ProtocolError> {
        if self.remaining() != 0 {
            return Err(ProtocolError::TrailingBytes);
        }
        Ok(())
    }
}

fn push_room_scope(out: &mut Vec<u8>, s: &RoomScope) {
    out.extend_from_slice(&s.session_id.to_le_bytes());
    out.extend_from_slice(&s.run_id.to_le_bytes());
    out.extend_from_slice(&s.floor_index.to_le_bytes());
    out.extend_from_slice(&s.room_x.to_le_bytes());
    out.extend_from_slice(&s.room_y.to_le_bytes());
    out.extend_from_slice(&s.room_gen.to_le_bytes());
    out.extend_from_slice(&s.owner_epoch.to_le_bytes());
}

fn push_event_id(out: &mut Vec<u8>, e: &EventId) -> Result<(), ProtocolError> {
    if e.peer_id == 0 {
        return Err(ProtocolError::InvalidPeerId);
    }
    if e.incarnation == 0 {
        return Err(ProtocolError::ZeroIncarnation);
    }
    out.push(e.peer_id);
    out.extend_from_slice(&e.incarnation.to_le_bytes());
    out.extend_from_slice(&e.event_seq.to_le_bytes());
    Ok(())
}

fn push_map_place(out: &mut Vec<u8>, p: &MapCanonicalPlaceWire) {
    out.extend_from_slice(&p.run_id.to_le_bytes());
    out.extend_from_slice(&p.layout_ver.to_le_bytes());
    out.extend_from_slice(&p.layer.to_le_bytes());
    out.extend_from_slice(&p.floor.to_le_bytes());
    out.extend_from_slice(&p.path_step.to_le_bytes());
    out.extend_from_slice(&p.node_x.to_le_bytes());
    out.extend_from_slice(&p.node_y.to_le_bytes());
    out.extend_from_slice(&p.node_seed.to_le_bytes());
}

fn push_actor(out: &mut Vec<u8>, a: &ActorRecord) -> Result<(), ProtocolError> {
    if a.entity_id == 0 {
        return Err(ProtocolError::InvalidEntityId);
    }
    if !a.hp.is_finite() || !a.max_hp.is_finite() || !a.pos_x.is_finite() || !a.pos_y.is_finite() {
        return Err(ProtocolError::InvalidFloat);
    }
    if a.hp < 0.0 || a.max_hp <= 0.0 {
        return Err(ProtocolError::BoundsExceeded);
    }
    out.extend_from_slice(&a.entity_id.to_le_bytes());
    out.extend_from_slice(&a.archetype_id.to_le_bytes());
    out.extend_from_slice(&a.hp.to_le_bytes());
    out.extend_from_slice(&a.max_hp.to_le_bytes());
    out.push(a.flags);
    out.extend_from_slice(&a.pos_x.to_le_bytes());
    out.extend_from_slice(&a.pos_y.to_le_bytes());
    Ok(())
}

fn push_actors(out: &mut Vec<u8>, actors: &[ActorRecord]) -> Result<(), ProtocolError> {
    if actors.len() > MAX_ACTORS_PER_ROOM {
        return Err(ProtocolError::BoundsExceeded);
    }
    out.extend_from_slice(&(actors.len() as u16).to_le_bytes());
    for a in actors {
        push_actor(out, a)?;
    }
    Ok(())
}

fn validate_damage(v: f32) -> Result<f32, ProtocolError> {
    if !v.is_finite() {
        return Err(ProtocolError::InvalidFloat);
    }
    if !(0.0..=MAX_DAMAGE_PER_EVENT).contains(&v) {
        return Err(ProtocolError::BoundsExceeded);
    }
    Ok(v)
}

/// Validates and decodes the fixed 16-byte `MCP2` envelope before allocating payload structures.
pub fn decode_header(frame: &[u8]) -> Result<FrameHeader, ProtocolError> {
    if frame.len() < HEADER_SIZE {
        return Err(ProtocolError::TruncatedHeader);
    }
    if frame.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::BoundsExceeded);
    }
    if frame[0..4] != MCP2_MAGIC_BYTES {
        return Err(ProtocolError::BadMagic);
    }
    let protocol_major = frame[4];
    if protocol_major != PROTOCOL_MAJOR {
        return Err(ProtocolError::ProtocolMismatch);
    }
    let channel = Channel::from_u8(frame[5])?;
    let flags = u16::from_le_bytes([frame[6], frame[7]]);
    if (flags & !SUPPORTED_FLAGS) != 0 {
        return Err(ProtocolError::UnsupportedFlags);
    }
    let msg_type = u16::from_le_bytes([frame[8], frame[9]]);
    let payload_len = u16::from_le_bytes([frame[10], frame[11]]);
    let incarnation = u32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]);

    if HEADER_SIZE + usize::from(payload_len) != frame.len() {
        return Err(ProtocolError::LengthMismatch);
    }
    if channel == Channel::SnapshotStream && frame.len() > MAX_SNAPSHOT_BATCH_BYTES {
        return Err(ProtocolError::SnapshotTooLarge);
    }
    if msg_type != opcodes::HELLO && incarnation == 0 {
        return Err(ProtocolError::ZeroIncarnation);
    }
    Ok(FrameHeader {
        protocol_major,
        channel,
        flags,
        msg_type,
        payload_len,
        incarnation,
    })
}

/// Encodes a complete `MCP2` frame (16-byte header + checked LE payload) into `out`.
pub fn encode_frame(
    msg: &Message,
    incarnation: u32,
    out: &mut Vec<u8>,
) -> Result<(), ProtocolError> {
    let opcode = msg.opcode();
    if opcode != opcodes::HELLO && incarnation == 0 {
        return Err(ProtocolError::ZeroIncarnation);
    }
    let channel = msg.channel();
    let start = out.len();
    out.resize(start + HEADER_SIZE, 0);

    match msg {
        Message::Hello(m) => {
            let ver = m.game_version.as_bytes();
            if ver.len() > MAX_GAME_VER_BYTES {
                out.truncate(start);
                return Err(ProtocolError::BoundsExceeded);
            }
            out.extend_from_slice(&m.protocol_minor.to_le_bytes());
            out.extend_from_slice(&m.feature_caps.to_le_bytes());
            out.extend_from_slice(&m.mod_build_hash.to_le_bytes());
            out.push(ver.len() as u8);
            out.extend_from_slice(ver);
        }
        Message::Welcome(m) => {
            out.push(u8::from(m.accepted));
            out.push(m.reject_reason);
            out.push(m.assigned_peer_id);
            out.push(0);
            out.extend_from_slice(&m.assigned_incarnation.to_le_bytes());
            out.extend_from_slice(&m.session_id.to_le_bytes());
            out.extend_from_slice(&m.negotiated_caps.to_le_bytes());
        }
        Message::Ping(m) => {
            out.extend_from_slice(&m.ping_seq.to_le_bytes());
            out.extend_from_slice(&m.sender_time_ms.to_le_bytes());
        }
        Message::Pong(m) => {
            out.extend_from_slice(&m.ping_seq.to_le_bytes());
            out.extend_from_slice(&m.echo_time_ms.to_le_bytes());
            out.extend_from_slice(&m.responder_time_ms.to_le_bytes());
        }
        Message::Goodbye(m) => out.push(m.reason_code),
        Message::RoomEnterReq(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.transition_id.to_le_bytes());
            out.extend_from_slice(&m.session_id.to_le_bytes());
            out.extend_from_slice(&m.run_id.to_le_bytes());
            out.extend_from_slice(&m.floor_index.to_le_bytes());
            out.extend_from_slice(&m.room_x.to_le_bytes());
            out.extend_from_slice(&m.room_y.to_le_bytes());
            out.push(u8::from(m.request_reset));
        }
        Message::RoomOwnerAssign(m) => {
            push_room_scope(out, &m.room_scope);
            out.push(m.owner_peer_id);
            out.push(u8::from(m.state_available));
            out.extend_from_slice(&m.prev_epoch.to_le_bytes());
            out.extend_from_slice(&m.causality_transition_id.to_le_bytes());
        }
        Message::RoomTakeoverSnapshot(m) => {
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
            out.push(u8::from(m.room_cleared));
            push_actors(out, &m.actors)?;
        }
        Message::MapPickReq(m) => {
            if m.pick_tx_id == 0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            if m.actor_peer == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            out.extend_from_slice(&m.run_id.to_le_bytes());
            out.extend_from_slice(&m.layout_ver.to_le_bytes());
            out.extend_from_slice(&m.expected_step.to_le_bytes());
            out.extend_from_slice(&m.pick_tx_id.to_le_bytes());
            out.push(m.actor_peer);
            out.extend_from_slice(&m.node_x.to_le_bytes());
            out.extend_from_slice(&m.node_y.to_le_bytes());
        }
        Message::MapPickCommit(m) => {
            push_map_place(out, &m.place);
            out.extend_from_slice(&m.winner_tx_id.to_le_bytes());
            out.push(m.winner_peer);
            out.push(m.status as u8);
        }
        Message::MapStateSync(m) => {
            push_map_place(out, &m.place);
            out.extend_from_slice(&m.last_winner_tx_id.to_le_bytes());
            out.push(m.last_winner_peer);
        }
        Message::MapDivergenceReconcile(m) => {
            out.push(m.reason as u8);
            push_map_place(out, &m.authoritative);
        }
        Message::RoomOwnerAck(m) => {
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
        }
        Message::RoomOwnerActivate(m) => {
            if m.active_owner_peer_id == 0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidPeerId);
            }
            push_room_scope(out, &m.room_scope);
            out.push(m.active_owner_peer_id);
            out.push(0);
            out.extend_from_slice(&m.committed_snapshot_seq.to_le_bytes());
        }
        Message::RoomLeave(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.transition_id.to_le_bytes());
            push_room_scope(out, &m.room_scope);
        }
        Message::EntityManifest(m) => {
            push_event_id(out, &m.event_id)?;
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
            push_actors(out, &m.actors)?;
        }
        Message::EntitySpawn(m) => {
            push_event_id(out, &m.event_id)?;
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
            push_actor(out, &m.actor)?;
        }
        Message::EntityDespawn(m) => {
            if m.entity_id == 0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidEntityId);
            }
            push_event_id(out, &m.event_id)?;
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
            out.extend_from_slice(&m.entity_id.to_le_bytes());
            out.push(m.reason);
        }
        Message::CombatActionReq(m) => {
            if m.target_entity_id == 0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidEntityId);
            }
            let dmg = validate_damage(m.suggested_damage)?;
            push_event_id(out, &m.event_id)?;
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.target_entity_id.to_le_bytes());
            out.push(m.action_kind);
            out.push(m.flags);
            out.extend_from_slice(&m.weapon_id.to_le_bytes());
            out.extend_from_slice(&dmg.to_le_bytes());
        }
        Message::CombatOutcomeEvt(m) => {
            if m.target_entity_id == 0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidEntityId);
            }
            let dmg = validate_damage(m.applied_damage)?;
            if !m.new_hp.is_finite() || m.new_hp < 0.0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidFloat);
            }
            push_event_id(out, &m.event_id)?;
            push_event_id(out, &m.ref_event_id)?;
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
            out.extend_from_slice(&m.target_entity_id.to_le_bytes());
            out.extend_from_slice(&dmg.to_le_bytes());
            out.extend_from_slice(&m.new_hp.to_le_bytes());
            out.push(m.outcome_flags);
        }
        Message::PlayerHitNotice(m) => {
            if m.target_peer_id == 0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidPeerId);
            }
            if m.attacker_entity_id == 0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidEntityId);
            }
            let dmg = validate_damage(m.raw_damage)?;
            push_event_id(out, &m.event_id)?;
            push_room_scope(out, &m.room_scope);
            out.push(m.target_peer_id);
            out.extend_from_slice(&m.attacker_entity_id.to_le_bytes());
            out.extend_from_slice(&dmg.to_le_bytes());
        }
        Message::PlayerHitConfirm(m) => {
            if !m.new_hp.is_finite() || m.new_hp < 0.0 {
                out.truncate(start);
                return Err(ProtocolError::InvalidFloat);
            }
            push_event_id(out, &m.event_id)?;
            push_event_id(out, &m.ref_event_id)?;
            push_room_scope(out, &m.room_scope);
            out.push(m.outcome);
            out.extend_from_slice(&m.new_hp.to_le_bytes());
            out.push(u8::from(m.dead));
        }
        Message::RoomClearedEvt(m) => {
            push_event_id(out, &m.event_id)?;
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snapshot_commit_seq.to_le_bytes());
        }
        Message::SnapPlayers(m) => {
            if !m.pos_x.is_finite()
                || !m.pos_y.is_finite()
                || !m.vel_x.is_finite()
                || !m.vel_y.is_finite()
            {
                out.truncate(start);
                return Err(ProtocolError::InvalidFloat);
            }
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snap_seq.to_le_bytes());
            out.extend_from_slice(&m.pos_x.to_le_bytes());
            out.extend_from_slice(&m.pos_y.to_le_bytes());
            out.extend_from_slice(&m.vel_x.to_le_bytes());
            out.extend_from_slice(&m.vel_y.to_le_bytes());
            out.extend_from_slice(&m.anim_state.to_le_bytes());
            out.push(m.facing);
        }
        Message::SnapEnemies(m) => {
            if m.entries.len() > MAX_SNAP_ENTRIES {
                out.truncate(start);
                return Err(ProtocolError::BoundsExceeded);
            }
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snap_seq.to_le_bytes());
            out.push(m.entries.len() as u8);
            for e in &m.entries {
                if e.entity_id == 0 {
                    out.truncate(start);
                    return Err(ProtocolError::InvalidEntityId);
                }
                if !e.pos_x.is_finite() || !e.pos_y.is_finite() {
                    out.truncate(start);
                    return Err(ProtocolError::InvalidFloat);
                }
                out.extend_from_slice(&e.entity_id.to_le_bytes());
                out.extend_from_slice(&e.pos_x.to_le_bytes());
                out.extend_from_slice(&e.pos_y.to_le_bytes());
                out.extend_from_slice(&e.anim_state.to_le_bytes());
            }
        }
        Message::SnapHazards(m) => {
            if m.entries.len() > MAX_SNAP_ENTRIES {
                out.truncate(start);
                return Err(ProtocolError::BoundsExceeded);
            }
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.snap_seq.to_le_bytes());
            out.push(m.entries.len() as u8);
            for e in &m.entries {
                if e.entity_id == 0 {
                    out.truncate(start);
                    return Err(ProtocolError::InvalidEntityId);
                }
                if !e.pos_x.is_finite() || !e.pos_y.is_finite() {
                    out.truncate(start);
                    return Err(ProtocolError::InvalidFloat);
                }
                out.extend_from_slice(&e.entity_id.to_le_bytes());
                out.extend_from_slice(&e.pos_x.to_le_bytes());
                out.extend_from_slice(&e.pos_y.to_le_bytes());
            }
        }
        Message::ScenePrepare(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
            out.push(m.scene_kind);
            out.push(u8::from(m.allow_freeze));
            out.extend_from_slice(&m.timeout_override_ms.to_le_bytes());
        }
        Message::SceneReady(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
            out.push(u8::from(m.native_ready));
        }
        Message::SceneStart(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
        }
        Message::SceneStep(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
            out.push(m.step_kind);
            out.extend_from_slice(&m.step_index.to_le_bytes());
        }
        Message::SceneEnd(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
            out.push(m.end_reason);
            out.push(u8::from(m.native_lifecycle_complete));
        }
        Message::SceneCommit(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
            out.push(u8::from(m.native_lifecycle_complete));
        }
        Message::SceneSafeAbort(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.scene_id.to_le_bytes());
            out.push(m.abort_reason);
            out.push(m.action);
        }
        Message::CultClockSync(m) => {
            out.extend_from_slice(&m.session_id.to_le_bytes());
            out.extend_from_slice(&m.day_number.to_le_bytes());
            out.extend_from_slice(&m.day_time_ms.to_le_bytes());
            out.push(m.season_id);
            out.push(m.phase);
            out.push(m.pause_reason);
            out.extend_from_slice(&m.sermon_reset_day.to_le_bytes());
        }
        Message::RecruitEvt(m) => {
            push_event_id(out, &m.event_id)?;
            out.extend_from_slice(&m.session_id.to_le_bytes());
            out.extend_from_slice(&m.encounter_id.to_le_bytes());
            out.extend_from_slice(&m.follower_seed.to_le_bytes());
            out.push(m.stage);
        }
        Message::RejoinRequest(m) => {
            out.extend_from_slice(&m.session_id.to_le_bytes());
            out.push(m.last_peer_id);
            out.extend_from_slice(&m.last_incarnation.to_le_bytes());
            out.extend_from_slice(&m.last_seen_commit_seq.to_le_bytes());
        }
        Message::RejoinSnapshot(m) => {
            out.extend_from_slice(&m.session_id.to_le_bytes());
            out.push(m.assigned_peer_id);
            out.extend_from_slice(&m.new_incarnation.to_le_bytes());
            push_room_scope(out, &m.room_scope);
            out.extend_from_slice(&m.clock_day.to_le_bytes());
            out.extend_from_slice(&m.clock_time_ms.to_le_bytes());
            out.extend_from_slice(&m.sermon_reset_day.to_le_bytes());
            out.push(u8::from(m.room_cleared));
            push_actors(out, &m.actors)?;
        }
        Message::CultCollectReq(m) => {
            if m.tx_id == 0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            if m.actor_peer == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            out.extend_from_slice(&m.tx_id.to_le_bytes());
            out.push(m.actor_peer);
            out.extend_from_slice(&m.structure_id.to_le_bytes());
            out.extend_from_slice(&m.structure_type.to_le_bytes());
            out.extend_from_slice(&m.expected_rev.to_le_bytes());
        }
        Message::CultStructureSnapshot(m) => {
            push_cult_structure_snapshot(out, m)?;
        }
        Message::ResyncRequest(m) => {
            if m.requester_peer == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            out.push(m.scope as u8);
            out.push(m.requester_peer);
            out.extend_from_slice(&m.last_known_rev.to_le_bytes());
            out.extend_from_slice(&m.room_epoch.to_le_bytes());
            out.extend_from_slice(&m.cooldown_token.to_le_bytes());
        }
        Message::ResyncCommit(m) => {
            if m.structures.len() > MAX_RESYNC_STRUCTURES {
                return Err(ProtocolError::BoundsExceeded);
            }
            out.push(m.scope as u8);
            out.extend_from_slice(&m.cult_rev.to_le_bytes());
            out.extend_from_slice(&m.clock_day.to_le_bytes());
            out.extend_from_slice(&m.clock_minute.to_le_bytes());
            out.extend_from_slice(&(m.structures.len() as u16).to_le_bytes());
            for s in &m.structures {
                push_cult_structure_snapshot(out, s)?;
            }
        }
    }

    let total_len = out.len() - start;
    let payload_len = total_len - HEADER_SIZE;
    if total_len > MAX_FRAME_BYTES {
        out.truncate(start);
        return Err(ProtocolError::BoundsExceeded);
    }
    if channel == Channel::SnapshotStream && total_len > MAX_SNAPSHOT_BATCH_BYTES {
        out.truncate(start);
        return Err(ProtocolError::SnapshotTooLarge);
    }

    let hdr = &mut out[start..start + HEADER_SIZE];
    hdr[0..4].copy_from_slice(&MCP2_MAGIC_BYTES);
    hdr[4] = PROTOCOL_MAJOR;
    hdr[5] = channel as u8;
    hdr[6..8].copy_from_slice(&SUPPORTED_FLAGS.to_le_bytes());
    hdr[8..10].copy_from_slice(&opcode.to_le_bytes());
    hdr[10..12].copy_from_slice(&(payload_len as u16).to_le_bytes());
    hdr[12..16].copy_from_slice(&incarnation.to_le_bytes());
    Ok(())
}

fn push_item_stacks(out: &mut Vec<u8>, items: &[CultItemStackWire]) -> Result<(), ProtocolError> {
    if items.len() > MAX_STOCK_ITEMS_PER_STRUCTURE {
        return Err(ProtocolError::BoundsExceeded);
    }
    out.push(items.len() as u8);
    for it in items {
        if it.qty < 0 {
            return Err(ProtocolError::BoundsExceeded);
        }
        out.extend_from_slice(&it.item_type.to_le_bytes());
        out.extend_from_slice(&it.qty.to_le_bytes());
    }
    Ok(())
}

fn push_cult_structure_snapshot(
    out: &mut Vec<u8>,
    s: &CultStructureSnapshot,
) -> Result<(), ProtocolError> {
    out.extend_from_slice(&s.structure_id.to_le_bytes());
    out.extend_from_slice(&s.structure_type.to_le_bytes());
    out.extend_from_slice(&s.host_rev.to_le_bytes());
    out.extend_from_slice(&s.acked_tx_id.to_le_bytes());
    out.push(s.status as u8);
    out.push(u8::from(s.needs_ui_refresh));
    push_item_stacks(out, &s.stock)?;
    push_item_stacks(out, &s.granted_to_collector)?;
    Ok(())
}

/// Decodes and validates a complete `MCP2` frame from `frame`.
pub fn decode_frame(frame: &[u8]) -> Result<(FrameHeader, Message), ProtocolError> {
    let hdr = decode_header(frame)?;
    let mut r = Reader::new(&frame[HEADER_SIZE..]);
    use opcodes::*;

    let msg = match hdr.msg_type {
        HELLO => {
            let protocol_minor = r.read_u16()?;
            let feature_caps = r.read_u32()?;
            let mod_build_hash = r.read_u64()?;
            let ver_len = usize::from(r.read_u8()?);
            if ver_len > MAX_GAME_VER_BYTES {
                return Err(ProtocolError::BoundsExceeded);
            }
            let ver_bytes = r.take(ver_len)?;
            let game_version = std::str::from_utf8(ver_bytes)
                .map_err(|_| ProtocolError::InvalidUtf8)?
                .to_owned();
            Message::Hello(Hello {
                protocol_minor,
                feature_caps,
                mod_build_hash,
                game_version,
            })
        }
        WELCOME => {
            let accepted = r.read_bool()?;
            let reject_reason = r.read_u8()?;
            let assigned_peer_id = r.read_u8()?;
            let _reserved = r.read_u8()?;
            let assigned_incarnation = r.read_u32()?;
            let session_id = r.read_u64()?;
            let negotiated_caps = r.read_u32()?;
            Message::Welcome(Welcome {
                accepted,
                reject_reason,
                assigned_peer_id,
                assigned_incarnation,
                session_id,
                negotiated_caps,
            })
        }
        PING => Message::Ping(Ping {
            ping_seq: r.read_u32()?,
            sender_time_ms: r.read_u64()?,
        }),
        PONG => Message::Pong(Pong {
            ping_seq: r.read_u32()?,
            echo_time_ms: r.read_u64()?,
            responder_time_ms: r.read_u64()?,
        }),
        GOODBYE => Message::Goodbye(Goodbye {
            reason_code: r.read_u8()?,
        }),
        ROOM_ENTER_REQ => Message::RoomEnterReq(RoomEnterReq {
            event_id: r.read_event_id()?,
            transition_id: r.read_u64()?,
            session_id: r.read_u64()?,
            run_id: r.read_u32()?,
            floor_index: r.read_u16()?,
            room_x: r.read_i16()?,
            room_y: r.read_i16()?,
            request_reset: r.read_bool()?,
        }),
        ROOM_OWNER_ASSIGN => Message::RoomOwnerAssign(RoomOwnerAssign {
            room_scope: r.read_room_scope()?,
            owner_peer_id: r.read_u8()?,
            state_available: r.read_bool()?,
            prev_epoch: r.read_u32()?,
            causality_transition_id: r.read_u64()?,
        }),
        ROOM_TAKEOVER_SNAPSHOT => Message::RoomTakeoverSnapshot(RoomTakeoverSnapshot {
            room_scope: r.read_room_scope()?,
            snapshot_commit_seq: r.read_u64()?,
            room_cleared: r.read_bool()?,
            actors: r.read_actors()?,
        }),
        MAP_PICK_REQ => {
            let run_id = r.read_i32()?;
            let layout_ver = r.read_u32()?;
            let expected_step = r.read_u16()?;
            let pick_tx_id = r.read_u64()?;
            if pick_tx_id == 0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            let actor_peer = r.read_u8()?;
            if actor_peer == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            Message::MapPickReq(MapPickReq {
                run_id,
                layout_ver,
                expected_step,
                pick_tx_id,
                actor_peer,
                node_x: r.read_i16()?,
                node_y: r.read_i16()?,
            })
        }
        MAP_PICK_COMMIT => Message::MapPickCommit(MapPickCommit {
            place: r.read_map_place()?,
            winner_tx_id: r.read_u64()?,
            winner_peer: r.read_u8()?,
            status: MapPickStatus::from_u8(r.read_u8()?)?,
        }),
        MAP_STATE_SYNC => Message::MapStateSync(MapStateSync {
            place: r.read_map_place()?,
            last_winner_tx_id: r.read_u64()?,
            last_winner_peer: r.read_u8()?,
        }),
        MAP_DIVERGENCE_RECONCILE => Message::MapDivergenceReconcile(MapDivergenceReconcile {
            reason: MapDivergenceReason::from_u8(r.read_u8()?)?,
            authoritative: r.read_map_place()?,
        }),
        ROOM_OWNER_ACK => Message::RoomOwnerAck(RoomOwnerAck {
            room_scope: r.read_room_scope()?,
            snapshot_commit_seq: r.read_u64()?,
        }),
        ROOM_OWNER_ACTIVATE => {
            let room_scope = r.read_room_scope()?;
            let active_owner_peer_id = r.read_u8()?;
            if active_owner_peer_id == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            let _reserved = r.read_u8()?;
            let committed_snapshot_seq = r.read_u64()?;
            Message::RoomOwnerActivate(RoomOwnerActivate {
                room_scope,
                active_owner_peer_id,
                committed_snapshot_seq,
            })
        }
        ROOM_LEAVE => Message::RoomLeave(RoomLeave {
            event_id: r.read_event_id()?,
            transition_id: r.read_u64()?,
            room_scope: r.read_room_scope()?,
        }),
        ENTITY_MANIFEST => Message::EntityManifest(EntityManifest {
            event_id: r.read_event_id()?,
            room_scope: r.read_room_scope()?,
            snapshot_commit_seq: r.read_u64()?,
            actors: r.read_actors()?,
        }),
        ENTITY_SPAWN => Message::EntitySpawn(EntitySpawn {
            event_id: r.read_event_id()?,
            room_scope: r.read_room_scope()?,
            snapshot_commit_seq: r.read_u64()?,
            actor: r.read_actor()?,
        }),
        ENTITY_DESPAWN => Message::EntityDespawn(EntityDespawn {
            event_id: r.read_event_id()?,
            room_scope: r.read_room_scope()?,
            snapshot_commit_seq: r.read_u64()?,
            entity_id: r.read_non_zero_entity()?,
            reason: r.read_u8()?,
        }),
        COMBAT_ACTION_REQ => Message::CombatActionReq(CombatActionReq {
            event_id: r.read_event_id()?,
            room_scope: r.read_room_scope()?,
            target_entity_id: r.read_non_zero_entity()?,
            action_kind: r.read_u8()?,
            flags: r.read_u8()?,
            weapon_id: r.read_u16()?,
            suggested_damage: r.read_damage_f32()?,
        }),
        COMBAT_OUTCOME_EVT => {
            let event_id = r.read_event_id()?;
            let ref_event_id = r.read_event_id()?;
            let room_scope = r.read_room_scope()?;
            let snapshot_commit_seq = r.read_u64()?;
            let target_entity_id = r.read_non_zero_entity()?;
            let applied_damage = r.read_damage_f32()?;
            let new_hp = r.read_finite_f32()?;
            if new_hp < 0.0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            let outcome_flags = r.read_u8()?;
            Message::CombatOutcomeEvt(CombatOutcomeEvt {
                event_id,
                ref_event_id,
                room_scope,
                snapshot_commit_seq,
                target_entity_id,
                applied_damage,
                new_hp,
                outcome_flags,
            })
        }
        PLAYER_HIT_NOTICE => {
            let event_id = r.read_event_id()?;
            let room_scope = r.read_room_scope()?;
            let target_peer_id = r.read_u8()?;
            if target_peer_id == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            let attacker_entity_id = r.read_non_zero_entity()?;
            let raw_damage = r.read_damage_f32()?;
            Message::PlayerHitNotice(PlayerHitNotice {
                event_id,
                room_scope,
                target_peer_id,
                attacker_entity_id,
                raw_damage,
            })
        }
        PLAYER_HIT_CONFIRM => {
            let event_id = r.read_event_id()?;
            let ref_event_id = r.read_event_id()?;
            let room_scope = r.read_room_scope()?;
            let outcome = r.read_u8()?;
            let new_hp = r.read_finite_f32()?;
            if new_hp < 0.0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            let dead = r.read_bool()?;
            Message::PlayerHitConfirm(PlayerHitConfirm {
                event_id,
                ref_event_id,
                room_scope,
                outcome,
                new_hp,
                dead,
            })
        }
        ROOM_CLEARED_EVT => Message::RoomClearedEvt(RoomClearedEvt {
            event_id: r.read_event_id()?,
            room_scope: r.read_room_scope()?,
            snapshot_commit_seq: r.read_u64()?,
        }),
        SNAP_PLAYERS => Message::SnapPlayers(SnapPlayers {
            room_scope: r.read_room_scope()?,
            snap_seq: r.read_u32()?,
            pos_x: r.read_finite_f32()?,
            pos_y: r.read_finite_f32()?,
            vel_x: r.read_finite_f32()?,
            vel_y: r.read_finite_f32()?,
            anim_state: r.read_u16()?,
            facing: r.read_u8()?,
        }),
        SNAP_ENEMIES => {
            let room_scope = r.read_room_scope()?;
            let snap_seq = r.read_u32()?;
            let count = usize::from(r.read_u8()?);
            if count > MAX_SNAP_ENTRIES {
                return Err(ProtocolError::BoundsExceeded);
            }
            if count.saturating_mul(18) > r.remaining() {
                return Err(ProtocolError::UnexpectedEof);
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                entries.push(EnemySnapEntry {
                    entity_id: r.read_non_zero_entity()?,
                    pos_x: r.read_finite_f32()?,
                    pos_y: r.read_finite_f32()?,
                    anim_state: r.read_u16()?,
                });
            }
            Message::SnapEnemies(SnapEnemies {
                room_scope,
                snap_seq,
                entries,
            })
        }
        SNAP_HAZARDS => {
            let room_scope = r.read_room_scope()?;
            let snap_seq = r.read_u32()?;
            let count = usize::from(r.read_u8()?);
            if count > MAX_SNAP_ENTRIES {
                return Err(ProtocolError::BoundsExceeded);
            }
            if count.saturating_mul(16) > r.remaining() {
                return Err(ProtocolError::UnexpectedEof);
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                entries.push(HazardSnapEntry {
                    entity_id: r.read_non_zero_entity()?,
                    pos_x: r.read_finite_f32()?,
                    pos_y: r.read_finite_f32()?,
                });
            }
            Message::SnapHazards(SnapHazards {
                room_scope,
                snap_seq,
                entries,
            })
        }
        SCENE_PREPARE => Message::ScenePrepare(ScenePrepare {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
            scene_kind: r.read_u8()?,
            allow_freeze: r.read_bool()?,
            timeout_override_ms: r.read_u32()?,
        }),
        SCENE_READY => Message::SceneReady(SceneReady {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
            native_ready: r.read_bool()?,
        }),
        SCENE_START => Message::SceneStart(SceneStart {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
        }),
        SCENE_STEP => Message::SceneStep(SceneStep {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
            step_kind: r.read_u8()?,
            step_index: r.read_u32()?,
        }),
        SCENE_END => Message::SceneEnd(SceneEnd {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
            end_reason: r.read_u8()?,
            native_lifecycle_complete: r.read_bool()?,
        }),
        SCENE_COMMIT => Message::SceneCommit(SceneCommit {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
            native_lifecycle_complete: r.read_bool()?,
        }),
        SCENE_SAFE_ABORT => Message::SceneSafeAbort(SceneSafeAbort {
            event_id: r.read_event_id()?,
            scene_id: r.read_u64()?,
            abort_reason: r.read_u8()?,
            action: r.read_u8()?,
        }),
        CULT_CLOCK_SYNC => Message::CultClockSync(CultClockSync {
            session_id: r.read_u64()?,
            day_number: r.read_u32()?,
            day_time_ms: r.read_u32()?,
            season_id: r.read_u8()?,
            phase: r.read_u8()?,
            pause_reason: r.read_u8()?,
            sermon_reset_day: r.read_u32()?,
        }),
        RECRUIT_EVT => Message::RecruitEvt(RecruitEvt {
            event_id: r.read_event_id()?,
            session_id: r.read_u64()?,
            encounter_id: r.read_u64()?,
            follower_seed: r.read_u64()?,
            stage: r.read_u8()?,
        }),
        REJOIN_REQUEST => Message::RejoinRequest(RejoinRequest {
            session_id: r.read_u64()?,
            last_peer_id: r.read_u8()?,
            last_incarnation: r.read_u32()?,
            last_seen_commit_seq: r.read_u64()?,
        }),
        REJOIN_SNAPSHOT => Message::RejoinSnapshot(RejoinSnapshot {
            session_id: r.read_u64()?,
            assigned_peer_id: r.read_u8()?,
            new_incarnation: r.read_u32()?,
            room_scope: r.read_room_scope()?,
            clock_day: r.read_u32()?,
            clock_time_ms: r.read_u32()?,
            sermon_reset_day: r.read_u32()?,
            room_cleared: r.read_bool()?,
            actors: r.read_actors()?,
        }),
        CULT_COLLECT_REQ => {
            let tx_id = r.read_u64()?;
            if tx_id == 0 {
                return Err(ProtocolError::BoundsExceeded);
            }
            let actor_peer = r.read_u8()?;
            if actor_peer == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            Message::CultCollectReq(CultCollectReq {
                tx_id,
                actor_peer,
                structure_id: r.read_i32()?,
                structure_type: r.read_i32()?,
                expected_rev: r.read_u64()?,
            })
        }
        CULT_STRUCTURE_SNAPSHOT => {
            Message::CultStructureSnapshot(r.read_cult_structure_snapshot()?)
        }
        RESYNC_REQUEST => {
            let scope = CultResyncScope::from_u8(r.read_u8()?)?;
            let requester_peer = r.read_u8()?;
            if requester_peer == 0 {
                return Err(ProtocolError::InvalidPeerId);
            }
            Message::ResyncRequest(ResyncRequest {
                scope,
                requester_peer,
                last_known_rev: r.read_u64()?,
                room_epoch: r.read_u32()?,
                cooldown_token: r.read_u32()?,
            })
        }
        RESYNC_COMMIT => {
            let scope = CultResyncScope::from_u8(r.read_u8()?)?;
            let cult_rev = r.read_u64()?;
            let clock_day = r.read_u32()?;
            let clock_minute = r.read_u32()?;
            let count = usize::from(r.read_u16()?);
            if count > MAX_RESYNC_STRUCTURES {
                return Err(ProtocolError::BoundsExceeded);
            }
            let mut structures = Vec::with_capacity(count);
            for _ in 0..count {
                structures.push(r.read_cult_structure_snapshot()?);
            }
            Message::ResyncCommit(ResyncCommit {
                scope,
                cult_rev,
                clock_day,
                clock_minute,
                structures,
            })
        }
        _ => return Err(ProtocolError::UnknownOpcode),
    };

    if msg.channel() != hdr.channel {
        return Err(ProtocolError::InvalidChannel);
    }
    r.finish()?;
    Ok((hdr, msg))
}

/// Read-only passive shadow decoder for legacy COTLMP v0.9.4 (`0x173495`) frames.
pub mod legacy;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gv1_hello_exact_bytes() {
        let expected: &[u8] = &[
            0x4D, 0x43, 0x50, 0x32, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x19, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xFB, 0x09,
            0xC6, 0xCA, 0x0A, 0x31, 0x2E, 0x35, 0x2E, 0x31, 0x35, 0x2E, 0x39, 0x37, 0x39,
        ];
        assert_eq!(u32::from_le_bytes(MCP2_MAGIC_BYTES), 0x3250_434D);
        let msg = Message::Hello(Hello {
            protocol_minor: 0,
            feature_caps: 0x0000_0001,
            mod_build_hash: 0xCAC6_09FB_0000_0001,
            game_version: "1.5.15.979".to_owned(),
        });
        let mut buf = Vec::new();
        encode_frame(&msg, 0, &mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let (hdr, decoded) = decode_frame(expected).unwrap();
        assert_eq!(hdr.incarnation, 0);
        assert_eq!(decoded, msg);
    }

    #[test]
    fn gv2_welcome_exact_bytes() {
        let expected: &[u8] = &[
            0x4D, 0x43, 0x50, 0x32, 0x02, 0x00, 0x00, 0x00, 0x02, 0x00, 0x14, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x08, 0x07, 0x06, 0x05,
            0x04, 0x03, 0x02, 0x01, 0x01, 0x00, 0x00, 0x00,
        ];
        let msg = Message::Welcome(Welcome {
            accepted: true,
            reject_reason: 0,
            assigned_peer_id: 2,
            assigned_incarnation: 1,
            session_id: 0x0102_0304_0506_0708,
            negotiated_caps: 0x0000_0001,
        });
        let mut buf = Vec::new();
        encode_frame(&msg, 1, &mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let (_, decoded) = decode_frame(expected).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn gv3_combat_action_req_exact_bytes() {
        let expected: &[u8] = &[
            0x4D, 0x43, 0x50, 0x32, 0x02, 0x01, 0x00, 0x00, 0x01, 0x03, 0x37, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x02, 0x01, 0x00, 0x00, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, 0x01, 0x00, 0x00, 0x00, 0x02,
            0x00, 0x01, 0x00, 0xFF, 0xFF, 0x01, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x65,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x07, 0x00, 0x00, 0x00, 0x48,
            0x41,
        ];
        let msg = Message::CombatActionReq(CombatActionReq {
            event_id: EventId {
                peer_id: 2,
                incarnation: 1,
                event_seq: 42,
            },
            room_scope: RoomScope {
                session_id: 0x0102_0304_0506_0708,
                run_id: 1,
                floor_index: 2,
                room_x: 1,
                room_y: -1,
                room_gen: 1,
                owner_epoch: 3,
            },
            target_entity_id: 0x65,
            action_kind: 1,
            flags: 0,
            weapon_id: 7,
            suggested_damage: 12.5,
        });
        let mut buf = Vec::new();
        encode_frame(&msg, 1, &mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let (_, decoded) = decode_frame(expected).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn gv4_cult_clock_sync_exact_bytes() {
        let expected: &[u8] = &[
            0x4D, 0x43, 0x50, 0x32, 0x02, 0x01, 0x00, 0x00, 0x01, 0x06, 0x17, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, 0x0E, 0x00, 0x00, 0x00,
            0x20, 0xBF, 0x02, 0x00, 0x01, 0x02, 0x00, 0x0E, 0x00, 0x00, 0x00,
        ];
        let msg = Message::CultClockSync(CultClockSync {
            session_id: 0x0102_0304_0506_0708,
            day_number: 14,
            day_time_ms: 180_000,
            season_id: 1,
            phase: 2,
            pause_reason: 0,
            sermon_reset_day: 14,
        });
        let mut buf = Vec::new();
        encode_frame(&msg, 1, &mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let (_, decoded) = decode_frame(expected).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn negative_vectors_neg1_through_neg6() {
        let mut gv1 = Vec::new();
        encode_frame(
            &Message::Hello(Hello {
                protocol_minor: 0,
                feature_caps: 1,
                mod_build_hash: 1,
                game_version: "1.5.15.979".to_owned(),
            }),
            0,
            &mut gv1,
        )
        .unwrap();

        // NEG-1: LE 0x4D435032 ("2PCM") -> BadMagic
        let mut neg1 = gv1.clone();
        neg1[0..4].copy_from_slice(&0x4D43_5032u32.to_le_bytes());
        assert_eq!(decode_frame(&neg1), Err(ProtocolError::BadMagic));

        // NEG-2: Unsupported compression flag bit 0 -> UnsupportedFlags
        let mut neg2 = gv1.clone();
        neg2[6..8].copy_from_slice(&0x0001u16.to_le_bytes());
        assert_eq!(decode_frame(&neg2), Err(ProtocolError::UnsupportedFlags));

        // NEG-3: Zero incarnation on stateful message -> ZeroIncarnation
        let mut gv3 = Vec::new();
        encode_frame(
            &Message::CombatActionReq(CombatActionReq {
                event_id: EventId {
                    peer_id: 2,
                    incarnation: 1,
                    event_seq: 42,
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
                target_entity_id: 10,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 5.0,
            }),
            1,
            &mut gv3,
        )
        .unwrap();
        let mut neg3 = gv3.clone();
        neg3[12..16].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(decode_frame(&neg3), Err(ProtocolError::ZeroIncarnation));

        // NEG-4: NaN suggested_damage -> InvalidFloat
        let mut neg4 = gv3.clone();
        let len = neg4.len();
        neg4[len - 4..len].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(decode_frame(&neg4), Err(ProtocolError::InvalidFloat));

        // NEG-5: SnapshotStream > 1000 bytes -> SnapshotTooLarge
        let mut neg5 = vec![0u8; 1001];
        neg5[0..4].copy_from_slice(&MCP2_MAGIC_BYTES);
        neg5[4] = PROTOCOL_MAJOR;
        neg5[5] = Channel::SnapshotStream as u8;
        neg5[8..10].copy_from_slice(&opcodes::SNAP_ENEMIES.to_le_bytes());
        neg5[10..12].copy_from_slice(&985u16.to_le_bytes());
        neg5[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(decode_frame(&neg5), Err(ProtocolError::SnapshotTooLarge));

        // NEG-6: LengthMismatch & oversized frame (> 60_000 B)
        let mut neg6_mismatch = gv1.clone();
        neg6_mismatch.push(0xAA);
        assert_eq!(decode_frame(&neg6_mismatch), Err(ProtocolError::LengthMismatch));

        let neg6_huge = vec![0u8; MAX_FRAME_BYTES + 1];
        assert_eq!(decode_frame(&neg6_huge), Err(ProtocolError::BoundsExceeded));
    }

    #[test]
    fn roundtrip_takeover_and_legacy_header() {
        let takeover = Message::RoomTakeoverSnapshot(RoomTakeoverSnapshot {
            room_scope: RoomScope {
                session_id: 99,
                run_id: 2,
                floor_index: 1,
                room_x: -2,
                room_y: 3,
                room_gen: 1,
                owner_epoch: 2,
            },
            snapshot_commit_seq: 55,
            room_cleared: false,
            actors: vec![ActorRecord {
                entity_id: (1u64 << 32) | 7,
                archetype_id: 404,
                hp: 35.0,
                max_hp: 50.0,
                flags: 1,
                pos_x: 1.5,
                pos_y: -2.25,
            }],
        });
        let mut buf = Vec::new();
        encode_frame(&takeover, 2, &mut buf).unwrap();
        let (hdr, decoded) = decode_frame(&buf).unwrap();
        assert_eq!(hdr.incarnation, 2);
        assert_eq!(decoded, takeover);

        // Legacy 0x173495 header check
        let mut leg = Vec::new();
        leg.extend_from_slice(&LEGACY_MAGIC.to_le_bytes());
        leg.extend_from_slice(&9i32.to_le_bytes()); // Relay
        leg.extend_from_slice(&123u32.to_le_bytes());
        leg.extend_from_slice(&4i32.to_le_bytes());
        leg.extend_from_slice(&[1, 2, 3, 4]);
        let (lhdr, payload) = legacy::decode_legacy_header(&leg).unwrap();
        assert_eq!(lhdr.message_type, 9);
        assert_eq!(lhdr.sequence, 123);
        assert_eq!(payload, &[1, 2, 3, 4]);
    }

    #[test]
    fn gv5_room_owner_activate_exact_bytes() {
        let expected: &[u8] = &[
            0x4D, 0x43, 0x50, 0x32, 0x02, 0x00, 0x00, 0x00, 0x06, 0x01, 0x24, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, 0x01, 0x00, 0x00, 0x00,
            0x02, 0x00, 0x01, 0x00, 0xFF, 0xFF, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
            0x01, 0x00, 0x37, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let msg = Message::RoomOwnerActivate(RoomOwnerActivate {
            room_scope: RoomScope {
                session_id: 0x0102_0304_0506_0708,
                run_id: 1,
                floor_index: 2,
                room_x: 1,
                room_y: -1,
                room_gen: 1,
                owner_epoch: 2,
            },
            active_owner_peer_id: 1,
            committed_snapshot_seq: 55,
        });
        let mut buf = Vec::new();
        encode_frame(&msg, 1, &mut buf).unwrap();
        assert_eq!(buf.as_slice(), expected);
        let (_, decoded) = decode_frame(expected).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn mc012_cult_reconcile_golden_round_trips() {
        let snap = CultStructureSnapshot {
            structure_id: 101,
            structure_type: 42,
            host_rev: 3,
            acked_tx_id: 77,
            status: CultCollectStatus::Applied,
            needs_ui_refresh: true,
            stock: vec![],
            granted_to_collector: vec![
                CultItemStackWire { item_type: 1, qty: 7 },
                CultItemStackWire { item_type: 2, qty: 11 },
            ],
        };
        let msgs = [
            Message::CultCollectReq(CultCollectReq {
                tx_id: 77,
                actor_peer: 2,
                structure_id: 101,
                structure_type: 42,
                expected_rev: 2,
            }),
            Message::CultStructureSnapshot(snap.clone()),
            Message::ResyncRequest(ResyncRequest {
                scope: CultResyncScope::Cult,
                requester_peer: 1,
                last_known_rev: 3,
                room_epoch: 0,
                cooldown_token: 1,
            }),
            Message::ResyncCommit(ResyncCommit {
                scope: CultResyncScope::Cult,
                cult_rev: 3,
                clock_day: 3,
                clock_minute: 1105,
                structures: vec![snap],
            }),
        ];
        for msg in msgs {
            let mut buf = Vec::new();
            encode_frame(&msg, 4, &mut buf).unwrap();
            let (hdr, decoded) = decode_frame(&buf).unwrap();
            assert_eq!(hdr.msg_type, msg.opcode());
            assert_eq!(hdr.channel, msg.channel());
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn mc012_cult_reconcile_negative_vectors() {
        let mut buf = Vec::new();
        // Zero tx_id and zero actor_peer rejected.
        assert_eq!(
            encode_frame(
                &Message::CultCollectReq(CultCollectReq {
                    tx_id: 0,
                    actor_peer: 2,
                    structure_id: 1,
                    structure_type: 1,
                    expected_rev: 0,
                }),
                1,
                &mut buf
            ),
            Err(ProtocolError::BoundsExceeded)
        );
        assert_eq!(
            encode_frame(
                &Message::CultCollectReq(CultCollectReq {
                    tx_id: 1,
                    actor_peer: 0,
                    structure_id: 1,
                    structure_type: 1,
                    expected_rev: 0,
                }),
                1,
                &mut buf
            ),
            Err(ProtocolError::InvalidPeerId)
        );

        // Negative stock qty rejected.
        assert_eq!(
            encode_frame(
                &Message::CultStructureSnapshot(CultStructureSnapshot {
                    structure_id: 1,
                    structure_type: 1,
                    host_rev: 1,
                    acked_tx_id: 1,
                    status: CultCollectStatus::Applied,
                    needs_ui_refresh: true,
                    stock: vec![CultItemStackWire { item_type: 1, qty: -1 }],
                    granted_to_collector: vec![],
                }),
                1,
                &mut buf
            ),
            Err(ProtocolError::BoundsExceeded)
        );

        // Over-cap stock (> 64) rejected.
        let too_many: Vec<CultItemStackWire> = (0..65)
            .map(|i| CultItemStackWire { item_type: i, qty: 1 })
            .collect();
        assert_eq!(
            encode_frame(
                &Message::CultStructureSnapshot(CultStructureSnapshot {
                    structure_id: 1,
                    structure_type: 1,
                    host_rev: 1,
                    acked_tx_id: 1,
                    status: CultCollectStatus::Applied,
                    needs_ui_refresh: true,
                    stock: too_many,
                    granted_to_collector: vec![],
                }),
                1,
                &mut buf
            ),
            Err(ProtocolError::BoundsExceeded)
        );

        // Invalid status, invalid scope, wrong channel, truncation, trailing bytes.
        let snap = Message::CultStructureSnapshot(CultStructureSnapshot {
            structure_id: 1,
            structure_type: 1,
            host_rev: 2,
            acked_tx_id: 9,
            status: CultCollectStatus::Applied,
            needs_ui_refresh: true,
            stock: vec![],
            granted_to_collector: vec![],
        });
        buf.clear();
        encode_frame(&snap, 1, &mut buf).unwrap();

        let mut bad_status = buf.clone();
        bad_status[HEADER_SIZE + 24] = 9;
        assert_eq!(decode_frame(&bad_status), Err(ProtocolError::InvalidEnumValue));

        let mut bad_bool = buf.clone();
        bad_bool[HEADER_SIZE + 25] = 2;
        assert_eq!(decode_frame(&bad_bool), Err(ProtocolError::InvalidEnumValue));

        let mut bad_chan = buf.clone();
        bad_chan[5] = Channel::CriticalControl as u8;
        assert_eq!(decode_frame(&bad_chan), Err(ProtocolError::InvalidChannel));

        let mut trailing = buf.clone();
        trailing.push(0xFF);
        let new_plen = (trailing.len() - HEADER_SIZE) as u16;
        trailing[10..12].copy_from_slice(&new_plen.to_le_bytes());
        assert_eq!(decode_frame(&trailing), Err(ProtocolError::TrailingBytes));

        // Invalid ResyncScope (0 and 3).
        let req = Message::ResyncRequest(ResyncRequest {
            scope: CultResyncScope::Cult,
            requester_peer: 1,
            last_known_rev: 0,
            room_epoch: 0,
            cooldown_token: 0,
        });
        buf.clear();
        encode_frame(&req, 1, &mut buf).unwrap();
        buf[HEADER_SIZE] = 0;
        assert_eq!(decode_frame(&buf), Err(ProtocolError::InvalidEnumValue));
        buf[HEADER_SIZE] = 3;
        assert_eq!(decode_frame(&buf), Err(ProtocolError::InvalidEnumValue));
    }

    #[test]
    fn mc014_map_path_golden_round_trips() {
        let host_place = MapCanonicalPlaceWire {
            run_id: -1_078_315_589,
            layout_ver: 1,
            layer: 2,
            floor: 3,
            path_step: 2,
            node_x: 2,
            node_y: -2,
            node_seed: 0x1122_3344_5566_7788,
        };
        let msgs = [
            Message::MapPickReq(MapPickReq {
                run_id: -1_078_315_589,
                layout_ver: 1,
                expected_step: 1,
                pick_tx_id: 9001,
                actor_peer: 2,
                node_x: 3,
                node_y: 2,
            }),
            Message::MapPickCommit(MapPickCommit {
                place: host_place,
                winner_tx_id: 9001,
                winner_peer: 1,
                status: MapPickStatus::ConflictResolvedToWinner,
            }),
            Message::MapStateSync(MapStateSync {
                place: host_place,
                last_winner_tx_id: 9001,
                last_winner_peer: 1,
            }),
            Message::MapDivergenceReconcile(MapDivergenceReconcile {
                reason: MapDivergenceReason::PathStepMismatch,
                authoritative: host_place,
            }),
        ];
        for msg in msgs {
            let mut buf = Vec::new();
            encode_frame(&msg, 7, &mut buf).unwrap();
            let (hdr, decoded) = decode_frame(&buf).unwrap();
            assert_eq!(hdr.msg_type, msg.opcode());
            assert_eq!(hdr.channel, msg.channel());
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn mc014_map_path_negative_vectors() {
        // Zero pick_tx_id and zero actor_peer rejected on encode and decode.
        let mut buf = Vec::new();
        let bad_tx = Message::MapPickReq(MapPickReq {
            run_id: -1_078_315_589,
            layout_ver: 1,
            expected_step: 1,
            pick_tx_id: 0,
            actor_peer: 2,
            node_x: 1,
            node_y: 3,
        });
        assert_eq!(encode_frame(&bad_tx, 1, &mut buf), Err(ProtocolError::BoundsExceeded));

        let bad_peer = Message::MapPickReq(MapPickReq {
            run_id: -1_078_315_589,
            layout_ver: 1,
            expected_step: 1,
            pick_tx_id: 1,
            actor_peer: 0,
            node_x: 1,
            node_y: 3,
        });
        assert_eq!(encode_frame(&bad_peer, 1, &mut buf), Err(ProtocolError::InvalidPeerId));

        // Valid commit mutated for invalid enum, wrong channel, truncation, and trailing bytes.
        let commit = Message::MapPickCommit(MapPickCommit {
            place: MapCanonicalPlaceWire {
                run_id: -1_078_315_589,
                layout_ver: 1,
                layer: 2,
                floor: 3,
                path_step: 2,
                node_x: 2,
                node_y: -2,
                node_seed: 42,
            },
            winner_tx_id: 10,
            winner_peer: 1,
            status: MapPickStatus::Committed,
        });
        buf.clear();
        encode_frame(&commit, 1, &mut buf).unwrap();

        let mut bad_status = buf.clone();
        *bad_status.last_mut().unwrap() = 6;
        assert_eq!(decode_frame(&bad_status), Err(ProtocolError::InvalidEnumValue));

        let mut bad_chan = buf.clone();
        bad_chan[5] = Channel::ReliableEvent as u8;
        assert_eq!(decode_frame(&bad_chan), Err(ProtocolError::InvalidChannel));

        let mut truncated = buf[..buf.len() - 1].to_vec();
        let new_plen = (truncated.len() - HEADER_SIZE) as u16;
        truncated[10..12].copy_from_slice(&new_plen.to_le_bytes());
        assert_eq!(decode_frame(&truncated), Err(ProtocolError::UnexpectedEof));

        let mut trailing = buf.clone();
        trailing.push(0xAA);
        let new_plen = (trailing.len() - HEADER_SIZE) as u16;
        trailing[10..12].copy_from_slice(&new_plen.to_le_bytes());
        assert_eq!(decode_frame(&trailing), Err(ProtocolError::TrailingBytes));

        // Invalid MapDivergenceReason rejected.
        let rec = Message::MapDivergenceReconcile(MapDivergenceReconcile {
            reason: MapDivergenceReason::PathStepMismatch,
            authoritative: MapCanonicalPlaceWire {
                run_id: -1_078_315_589,
                layout_ver: 1,
                layer: 2,
                floor: 3,
                path_step: 2,
                node_x: 2,
                node_y: -2,
                node_seed: 42,
            },
        });
        buf.clear();
        encode_frame(&rec, 1, &mut buf).unwrap();
        buf[HEADER_SIZE] = 99;
        assert_eq!(decode_frame(&buf), Err(ProtocolError::InvalidEnumValue));
    }
}
