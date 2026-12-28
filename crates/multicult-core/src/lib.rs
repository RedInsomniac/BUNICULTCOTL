//! Pure deterministic multiplayer state machine for MultiCult (`MC-004`).
//!
//! Zero threads, I/O, wall-clock calls, Unity, or Steam dependencies.
//! All time progression is driven explicitly by caller-supplied monotonic `now_ms: u64`.
//! Aligned with frozen `COLLAB.md` Section 12 + `docs/protocol-v0.md` v0.2.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub use multicult_protocol;
pub mod combat_routing;
pub mod cult_reconcile;
pub mod map_path;
pub mod session_guards;
use multicult_protocol::{
    decode_frame, encode_frame, ActorRecord, Channel, CombatActionReq, CombatOutcomeEvt,
    CultClockSync, EventId, Goodbye, Hello, Message, PlayerHitConfirm, PlayerHitNotice,
    Pong, ProtocolError, RejoinRequest, RejoinSnapshot, RoomClearedEvt, RoomEnterReq, RoomLeave,
    RoomOwnerAck, RoomOwnerActivate, RoomOwnerAssign, RoomScope, RoomTakeoverSnapshot, SceneCommit, SceneEnd,
    ScenePrepare, SceneReady, SceneSafeAbort, SceneStart, Welcome, MAX_DAMAGE_PER_EVENT,
};

/// Maximum number of deduplicated event IDs retained per session (FIFO bounded).
pub const MAX_DEDUP_EVENTS: usize = 4_096;

/// Supported minor protocol version for M1.
pub const SUPPORTED_PROTOCOL_MINOR: u16 = 0;

/// Supported feature capability bitmask for M1.
pub const SUPPORTED_FEATURE_CAPS: u32 = 0x0000_0001;

/// Host peer ID is always 1 in 2-player M1 scope.
pub const HOST_PEER_ID: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Host,
    Guest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMode {
    Active,
    Shadow,
}

/// Canonical Section 12 Decision 1: FirstValidOccupant locked as M1 default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnershipPolicy {
    FirstOccupant,
}

/// Immutable room identity key (excludes `room_gen` and `owner_epoch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoomKey {
    pub session_id: u64,
    pub run_id: u32,
    pub floor_index: u16,
    pub room_x: i16,
    pub room_y: i16,
}

impl RoomKey {
    pub fn from_scope(scope: &RoomScope) -> Self {
        Self {
            session_id: scope.session_id,
            run_id: scope.run_id,
            floor_index: scope.floor_index,
            room_x: scope.room_x,
            room_y: scope.room_y,
        }
    }

    pub fn to_scope(self, room_gen: u32, owner_epoch: u32) -> RoomScope {
        RoomScope {
            session_id: self.session_id,
            run_id: self.run_id,
            floor_index: self.floor_index,
            room_x: self.room_x,
            room_y: self.room_y,
            room_gen,
            owner_epoch,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreConfig {
    pub role: Role,
    pub mode: SessionMode,
    pub policy: OwnershipPolicy,
    pub session_id: u64,
    pub local_peer_id: u8,
    pub connection_incarnation: u32,
    pub max_reliable_queue_msgs: u32,
    pub max_reliable_queue_bytes: u32,
    pub max_snapshot_queue_msgs: u32,
    pub max_snapshot_queue_bytes: u32,
    pub scene_prepare_timeout_ms: u32,
    pub scene_ready_timeout_ms: u32,
    pub scene_active_timeout_ms: u32,
    pub scene_ending_timeout_ms: u32,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            role: Role::Host,
            mode: SessionMode::Active,
            policy: OwnershipPolicy::FirstOccupant,
            session_id: 1,
            local_peer_id: HOST_PEER_ID,
            connection_incarnation: 1,
            max_reliable_queue_msgs: 512,
            max_reliable_queue_bytes: 262_144,
            max_snapshot_queue_msgs: 64,
            max_snapshot_queue_bytes: 65_536,
            scene_prepare_timeout_ms: 10_000,
            scene_ready_timeout_ms: 8_000,
            scene_active_timeout_ms: 30_000,
            scene_ending_timeout_ms: 45_000,
        }
    }
}

/// Deterministic per-step telemetry counters (no wall-clock measurements inside core).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoreStats {
    pub inputs_processed: u32,
    pub outputs_emitted: u32,
    pub drops_stale_epoch: u32,
    pub drops_future_epoch: u32,
    pub drops_decode: u32,
    pub drops_queue_full: u32,
    pub drops_duplicate: u32,
    pub drops_version: u32,
    pub drops_auth: u32,
    pub reliable_queue_msgs: u32,
    pub reliable_queue_bytes: u32,
    pub reliable_queue_peak_bytes: u32,
    pub snapshot_queue_msgs: u32,
    pub snapshot_queue_bytes: u32,
    pub snapshot_queue_peak_bytes: u32,
    pub last_resync_latency_us: u32,
    pub last_causality_id: u64,
}

/// Stable M2 shadow telemetry diff kind identifiers (`0x1003` FFI record).
pub mod shadow_diff_kind {
    pub const UNKNOWN_IDENTITY: u16 = 0x0001;
    pub const MISSING_ACTOR: u16 = 0x0002;
    pub const HP_DIVERGENCE: u16 = 0x0003;
    pub const OWNER_DIVERGENCE: u16 = 0x0004;
    pub const SCENE_MISMATCH_OR_STALL: u16 = 0x0005;
    pub const CLOCK_DIVERGENCE: u16 = 0x0006;
    pub const MALFORMED_OR_STALE: u16 = 0x0007;
}

/// Read-only observational event ingested in M2 Shadow mode (never mutates native game state).
#[derive(Debug, Clone, PartialEq)]
pub enum ShadowObservation {
    RoomObserved {
        room_key: RoomKey,
        observed_owner_peer_id: u8,
        room_gen_known: Option<u32>,
        causality_id: u64,
    },
    ActorObserved {
        room_key: RoomKey,
        entity_id: u64,
        observed_hp: f32,
        observed_alive: bool,
        identity_known: bool,
        causality_id: u64,
    },
    DamageObserved {
        room_key: RoomKey,
        entity_id: u64,
        delta_hp: f32,
        post_hp: f32,
        source_peer_id: u8,
        causality_id: u64,
    },
    SceneObserved {
        scene_id: u64,
        observed_active: bool,
        elapsed_ms: u32,
        causality_id: u64,
    },
    ClockObserved {
        day_number: u32,
        day_time_ms: u32,
        source_peer_id: u8,
        causality_id: u64,
    },
    UnknownLegacyEvent {
        legacy_kind: u16,
        causality_id: u64,
    },
}

/// Bounded per-session counters for M2 passive shadow comparison telemetry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShadowCounters {
    pub observations_total: u64,
    pub diffs_emitted: u64,
    pub unknowns_total: u64,
    pub missing_actor_diffs: u64,
    pub hp_diffs: u64,
    pub owner_diffs: u64,
    pub scene_diffs: u64,
    pub clock_diffs: u64,
    pub malformed_diffs: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreInput {
    TransportFrame {
        sender_peer_id: u8,
        bytes: Vec<u8>,
    },
    PeerConnected {
        peer_id: u8,
        incarnation: u32,
    },
    PeerDisconnected {
        peer_id: u8,
    },
    LocalRoomEnter {
        room_key: RoomKey,
        request_reset: bool,
    },
    LocalRoomLeave {
        room_key: RoomKey,
    },
    LocalSeedActors {
        room_key: RoomKey,
        actors: Vec<ActorRecord>,
    },
    LocalCombatAction {
        room_key: RoomKey,
        target_entity_id: u64,
        action_kind: u8,
        flags: u8,
        weapon_id: u16,
        suggested_damage: f32,
    },
    LocalPlayerHitNotice {
        room_key: RoomKey,
        target_peer_id: u8,
        attacker_entity_id: u64,
        raw_damage: f32,
    },
    LocalPlayerHitConfirm {
        room_scope: RoomScope,
        ref_event_id: EventId,
        outcome: u8,
        new_hp: f32,
        dead: bool,
    },
    LocalScenePrepare {
        scene_id: u64,
        scene_kind: u8,
        allow_freeze: bool,
        timeout_override_ms: u32,
    },
    LocalSceneReady {
        scene_id: u64,
        native_ready: bool,
    },
    LocalSceneEnd {
        scene_id: u64,
        end_reason: u8,
        native_lifecycle_complete: bool,
    },
    LocalCultClockUpdate {
        day_number: u32,
        day_time_ms: u32,
        season_id: u8,
        phase: u8,
        pause_reason: u8,
        sermon_reset_day: u32,
    },
    /// M2 read-only shadow observation for passive comparison against core state.
    ShadowObservation(ShadowObservation),
}

#[derive(Debug, Clone, PartialEq)]
pub enum GameMutation {
    HandshakeAccepted {
        assigned_peer_id: u8,
        assigned_incarnation: u32,
        session_id: u64,
    },
    RoomOwnerChanged {
        room_scope: RoomScope,
        owner_peer_id: u8,
        state_available: bool,
    },
    RoomTakeoverApplied {
        room_scope: RoomScope,
        snapshot_commit_seq: u64,
        room_cleared: bool,
        actor_count: u16,
    },
    CombatOutcomeApplied {
        room_scope: RoomScope,
        target_entity_id: u64,
        applied_damage: f32,
        new_hp: f32,
        killed: bool,
    },
    PlayerHitNoticeReceived {
        room_scope: RoomScope,
        notice_event_id: EventId,
        attacker_entity_id: u64,
        raw_damage: f32,
    },
    PlayerHitConfirmed {
        room_scope: RoomScope,
        ref_event_id: EventId,
        outcome: u8,
        new_hp: f32,
        dead: bool,
    },
    RoomCleared {
        room_scope: RoomScope,
        snapshot_commit_seq: u64,
    },
    SceneSafeAborted {
        scene_id: u64,
        abort_reason: u8,
        action: u8,
    },
    SceneCommitted {
        scene_id: u64,
    },
    CultClockUpdated(CultClockSync),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreOutput {
    SendFrame {
        target_peer_id: u8,
        channel: Channel,
        bytes: Vec<u8>,
    },
    Mutation(GameMutation),
    ShadowDiff {
        kind: u16,
        causality_id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomAuthorityState {
    Unowned,
    Active {
        owner_peer_id: u8,
    },
    SuspendedAwaitingResync {
        pending_owner: u8,
        snapshot_received: bool,
        ack_received: bool,
        resync_started_ms: u64,
    },
}

#[derive(Debug, Clone)]
pub struct RoomRecord {
    pub key: RoomKey,
    pub room_gen: u32,
    pub owner_epoch: u32,
    pub authority: RoomAuthorityState,
    pub occupants: Vec<u8>,
    pub snapshot_commit_seq: u64,
    pub room_cleared: bool,
    pub actors: BTreeMap<u64, ActorRecord>,
}

impl RoomRecord {
    fn new(key: RoomKey) -> Self {
        Self {
            key,
            room_gen: 1,
            owner_epoch: 0,
            authority: RoomAuthorityState::Unowned,
            occupants: Vec::new(),
            snapshot_commit_seq: 0,
            room_cleared: false,
            actors: BTreeMap::new(),
        }
    }

    pub fn scope(&self) -> RoomScope {
        self.key.to_scope(self.room_gen, self.owner_epoch)
    }

    pub fn active_owner(&self) -> Option<u8> {
        match self.authority {
            RoomAuthorityState::Active { owner_peer_id } => Some(owner_peer_id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenePhase {
    Idle,
    Preparing {
        scene_id: u64,
        started_ms: u64,
        timeout_ms: u32,
    },
    Ready {
        scene_id: u64,
        started_ms: u64,
        timeout_ms: u32,
    },
    Active {
        scene_id: u64,
        started_ms: u64,
        timeout_ms: u32,
    },
    Ending {
        scene_id: u64,
        started_ms: u64,
        timeout_ms: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PeerSession {
    incarnation: u32,
    connected: bool,
    last_seen_ms: u64,
}

#[inline]
fn ev_key(id: EventId) -> (u8, u32, u64) {
    (id.peer_id, id.incarnation, id.event_seq)
}

/// Bounded FIFO event deduplication set (deterministic BTreeSet key).
#[derive(Debug, Default)]
struct DedupSet {
    set: BTreeSet<(u8, u32, u64)>,
    order: VecDeque<(u8, u32, u64)>,
}

impl DedupSet {
    /// Returns `true` if `id` is newly inserted, `false` if duplicate.
    fn insert(&mut self, id: EventId) -> bool {
        let k = ev_key(id);
        if !self.set.insert(k) {
            return false;
        }
        self.order.push_back(k);
        while self.order.len() > MAX_DEDUP_EVENTS {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
        true
    }
}

/// Pure deterministic MultiCult session state machine.
pub struct SessionState {
    config: CoreConfig,
    now_ms: u64,
    next_event_seq: u64,
    next_transition_id: u64,
    next_peer_id: u8,
    peers: BTreeMap<u8, PeerSession>,
    rooms: BTreeMap<RoomKey, RoomRecord>,
    dedup: DedupSet,
    scene: ScenePhase,
    clock: Option<CultClockSync>,
    pending_hit_notices: BTreeMap<(u8, u32, u64), (RoomScope, u8, u64, f32)>,
    stats: CoreStats,
    shadow_counters: ShadowCounters,
}

impl SessionState {
    pub fn new(config: CoreConfig) -> Self {
        let mut peers = BTreeMap::new();
        peers.insert(
            config.local_peer_id,
            PeerSession {
                incarnation: config.connection_incarnation.max(1),
                connected: true,
                last_seen_ms: 0,
            },
        );
        Self {
            config,
            now_ms: 0,
            next_event_seq: 1,
            next_transition_id: 1,
            next_peer_id: 2,
            peers,
            rooms: BTreeMap::new(),
            dedup: DedupSet::default(),
            scene: ScenePhase::Idle,
            clock: None,
            pending_hit_notices: BTreeMap::new(),
            stats: CoreStats::default(),
            shadow_counters: ShadowCounters::default(),
        }
    }

    pub fn config(&self) -> CoreConfig {
        self.config
    }

    pub fn room(&self, key: &RoomKey) -> Option<&RoomRecord> {
        self.rooms.get(key)
    }

    pub fn scene_phase(&self) -> ScenePhase {
        self.scene
    }

    pub fn clock(&self) -> Option<CultClockSync> {
        self.clock
    }

    pub fn peer_incarnation(&self, peer_id: u8) -> Option<u32> {
        self.peers.get(&peer_id).map(|p| p.incarnation)
    }

    pub fn shadow_counters(&self) -> ShadowCounters {
        self.shadow_counters
    }

    /// Advance the deterministic state machine to `now_ms`, processing all `inputs`.
    pub fn step(&mut self, now_ms: u64, inputs: &[CoreInput]) -> (Vec<CoreOutput>, CoreStats) {
        if now_ms >= self.now_ms {
            self.now_ms = now_ms;
        }
        let mut step_stats = CoreStats {
            reliable_queue_peak_bytes: self.stats.reliable_queue_peak_bytes,
            snapshot_queue_peak_bytes: self.stats.snapshot_queue_peak_bytes,
            last_resync_latency_us: self.stats.last_resync_latency_us,
            last_causality_id: self.stats.last_causality_id,
            ..CoreStats::default()
        };
        let mut outputs = Vec::new();

        for input in inputs {
            step_stats.inputs_processed = step_stats.inputs_processed.saturating_add(1);
            self.handle_input(input, &mut outputs, &mut step_stats);
        }

        // Drive deterministic scene timeout checks purely from `now_ms`.
        self.check_scene_timeouts(&mut outputs, &mut step_stats);

        // Track output queue sizes & peaks (bounded by config).
        let mut rel_msgs = 0u32;
        let mut rel_bytes = 0u32;
        let mut snap_msgs = 0u32;
        let mut snap_bytes = 0u32;
        let mut kept = Vec::with_capacity(outputs.len());

        for out in outputs {
            if self.config.mode == SessionMode::Shadow {
                if let CoreOutput::ShadowDiff { .. } = &out {
                    kept.push(out);
                }
                continue;
            }
            match &out {
                CoreOutput::SendFrame { channel, bytes, .. } => {
                    let len = bytes.len() as u32;
                    if *channel == Channel::SnapshotStream {
                        if snap_msgs + 1 > self.config.max_snapshot_queue_msgs
                            || snap_bytes.saturating_add(len) > self.config.max_snapshot_queue_bytes
                        {
                            step_stats.drops_queue_full =
                                step_stats.drops_queue_full.saturating_add(1);
                            continue;
                        }
                        snap_msgs += 1;
                        snap_bytes = snap_bytes.saturating_add(len);
                    } else {
                        if rel_msgs + 1 > self.config.max_reliable_queue_msgs
                            || rel_bytes.saturating_add(len) > self.config.max_reliable_queue_bytes
                        {
                            step_stats.drops_queue_full =
                                step_stats.drops_queue_full.saturating_add(1);
                            continue;
                        }
                        rel_msgs += 1;
                        rel_bytes = rel_bytes.saturating_add(len);
                    }
                    kept.push(out);
                }
                _ => kept.push(out),
            }
        }

        step_stats.outputs_emitted = kept.len() as u32;
        step_stats.reliable_queue_msgs = rel_msgs;
        step_stats.reliable_queue_bytes = rel_bytes;
        step_stats.reliable_queue_peak_bytes = step_stats.reliable_queue_peak_bytes.max(rel_bytes);
        step_stats.snapshot_queue_msgs = snap_msgs;
        step_stats.snapshot_queue_bytes = snap_bytes;
        step_stats.snapshot_queue_peak_bytes = step_stats.snapshot_queue_peak_bytes.max(snap_bytes);

        self.stats = step_stats;
        (kept, step_stats)
    }

    fn next_event_id(&mut self) -> EventId {
        let seq = self.next_event_seq;
        self.next_event_seq = self.next_event_seq.saturating_add(1);
        EventId {
            peer_id: self.config.local_peer_id,
            incarnation: self.config.connection_incarnation,
            event_seq: seq,
        }
    }

    fn next_transition(&mut self) -> u64 {
        let id = self.next_transition_id;
        self.next_transition_id = self.next_transition_id.saturating_add(1);
        id
    }

    fn emit_frame(
        &self,
        target_peer_id: u8,
        msg: &Message,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.mode == SessionMode::Shadow {
            outputs.push(CoreOutput::ShadowDiff {
                kind: msg.opcode(),
                causality_id: stats.last_causality_id,
            });
            return;
        }
        let mut buf = Vec::new();
        if encode_frame(msg, self.config.connection_incarnation, &mut buf).is_ok() {
            outputs.push(CoreOutput::SendFrame {
                target_peer_id,
                channel: msg.channel(),
                bytes: buf,
            });
        }
    }

    fn emit_mutation(
        &self,
        mutation: GameMutation,
        diff_kind: u16,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.mode == SessionMode::Shadow {
            outputs.push(CoreOutput::ShadowDiff {
                kind: diff_kind,
                causality_id: stats.last_causality_id,
            });
        } else {
            outputs.push(CoreOutput::Mutation(mutation));
        }
    }

    fn handle_input(
        &mut self,
        input: &CoreInput,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        match input {
            CoreInput::TransportFrame {
                sender_peer_id,
                bytes,
            } => self.handle_transport_frame(*sender_peer_id, bytes, outputs, stats),
            CoreInput::PeerConnected {
                peer_id,
                incarnation,
            } => {
                if *peer_id == 0 || *incarnation == 0 {
                    stats.drops_auth = stats.drops_auth.saturating_add(1);
                    return;
                }
                self.peers.insert(
                    *peer_id,
                    PeerSession {
                        incarnation: *incarnation,
                        connected: true,
                        last_seen_ms: self.now_ms,
                    },
                );
            }
            CoreInput::PeerDisconnected { peer_id } => {
                self.handle_peer_disconnect(*peer_id, outputs, stats);
            }
            CoreInput::LocalRoomEnter {
                room_key,
                request_reset,
            } => {
                let ev = self.next_event_id();
                let tid = self.next_transition();
                stats.last_causality_id = tid;
                let req = RoomEnterReq {
                    event_id: ev,
                    transition_id: tid,
                    session_id: room_key.session_id,
                    run_id: room_key.run_id,
                    floor_index: room_key.floor_index,
                    room_x: room_key.room_x,
                    room_y: room_key.room_y,
                    request_reset: *request_reset,
                };
                if self.config.role == Role::Host {
                    self.host_process_room_enter(self.config.local_peer_id, req, outputs, stats);
                } else {
                    self.emit_frame(HOST_PEER_ID, &Message::RoomEnterReq(req), outputs, stats);
                }
            }
            CoreInput::LocalRoomLeave { room_key } => {
                if let Some(scope) = self.rooms.get(room_key).map(|r| r.scope()) {
                    let ev = self.next_event_id();
                    let tid = self.next_transition();
                    stats.last_causality_id = tid;
                    let leave = RoomLeave {
                        event_id: ev,
                        transition_id: tid,
                        room_scope: scope,
                    };
                    if self.config.role == Role::Host {
                        self.host_process_room_leave(
                            self.config.local_peer_id,
                            leave,
                            outputs,
                            stats,
                        );
                    } else {
                        self.emit_frame(HOST_PEER_ID, &Message::RoomLeave(leave), outputs, stats);
                    }
                }
            }
            CoreInput::LocalSeedActors { room_key, actors } => {
                let room = self
                    .rooms
                    .entry(*room_key)
                    .or_insert_with(|| RoomRecord::new(*room_key));
                for actor in actors {
                    if actor.entity_id != 0
                        && actor.hp.is_finite()
                        && actor.max_hp.is_finite()
                        && actor.hp >= 0.0
                        && actor.max_hp > 0.0
                    {
                        room.actors.insert(actor.entity_id, *actor);
                    }
                }
                room.snapshot_commit_seq = room.snapshot_commit_seq.saturating_add(1);
            }
            CoreInput::LocalCombatAction {
                room_key,
                target_entity_id,
                action_kind,
                flags,
                weapon_id,
                suggested_damage,
            } => {
                let Some(room) = self.rooms.get(room_key) else {
                    return;
                };
                let scope = room.scope();
                let owner = room.active_owner();
                let ev = self.next_event_id();
                stats.last_causality_id = ev.event_seq;
                let req = CombatActionReq {
                    event_id: ev,
                    room_scope: scope,
                    target_entity_id: *target_entity_id,
                    action_kind: *action_kind,
                    flags: *flags,
                    weapon_id: *weapon_id,
                    suggested_damage: *suggested_damage,
                };
                if owner == Some(self.config.local_peer_id) {
                    self.owner_process_combat_action(
                        self.config.local_peer_id,
                        req,
                        outputs,
                        stats,
                    );
                } else if let Some(owner_peer) = owner {
                    self.emit_frame(owner_peer, &Message::CombatActionReq(req), outputs, stats);
                }
            }
            CoreInput::LocalPlayerHitNotice {
                room_key,
                target_peer_id,
                attacker_entity_id,
                raw_damage,
            } => {
                let Some(room) = self.rooms.get(room_key) else {
                    return;
                };
                if room.active_owner() != Some(self.config.local_peer_id) {
                    return;
                }
                if !raw_damage.is_finite() || !(0.0..=MAX_DAMAGE_PER_EVENT).contains(raw_damage) {
                    stats.drops_decode = stats.drops_decode.saturating_add(1);
                    return;
                }
                let scope = room.scope();
                let ev = self.next_event_id();
                stats.last_causality_id = ev.event_seq;
                self.pending_hit_notices
                    .insert(ev_key(ev), (scope, *target_peer_id, *attacker_entity_id, *raw_damage));
                let notice = PlayerHitNotice {
                    event_id: ev,
                    room_scope: scope,
                    target_peer_id: *target_peer_id,
                    attacker_entity_id: *attacker_entity_id,
                    raw_damage: *raw_damage,
                };
                self.emit_frame(
                    *target_peer_id,
                    &Message::PlayerHitNotice(notice),
                    outputs,
                    stats,
                );
            }
            CoreInput::LocalPlayerHitConfirm {
                room_scope,
                ref_event_id,
                outcome,
                new_hp,
                dead,
            } => {
                let ev = self.next_event_id();
                stats.last_causality_id = ev.event_seq;
                let confirm = PlayerHitConfirm {
                    event_id: ev,
                    ref_event_id: *ref_event_id,
                    room_scope: *room_scope,
                    outcome: *outcome,
                    new_hp: *new_hp,
                    dead: *dead,
                };
                let target = self
                    .rooms
                    .get(&RoomKey::from_scope(room_scope))
                    .and_then(|r| r.active_owner())
                    .unwrap_or(HOST_PEER_ID);
                self.emit_frame(target, &Message::PlayerHitConfirm(confirm), outputs, stats);
            }
            CoreInput::LocalScenePrepare {
                scene_id,
                scene_kind,
                allow_freeze,
                timeout_override_ms,
            } => {
                let timeout = if *timeout_override_ms > 0 {
                    *timeout_override_ms
                } else {
                    self.config.scene_prepare_timeout_ms
                };
                self.scene = ScenePhase::Preparing {
                    scene_id: *scene_id,
                    started_ms: self.now_ms,
                    timeout_ms: timeout,
                };
                let ev = self.next_event_id();
                stats.last_causality_id = *scene_id;
                let prep = ScenePrepare {
                    event_id: ev,
                    scene_id: *scene_id,
                    scene_kind: *scene_kind,
                    allow_freeze: *allow_freeze,
                    timeout_override_ms: *timeout_override_ms,
                };
                self.broadcast_to_remote_peers(&Message::ScenePrepare(prep), outputs, stats);
            }
            CoreInput::LocalSceneReady {
                scene_id,
                native_ready,
            } => {
                if let ScenePhase::Preparing {
                    scene_id: sid, ..
                } = self.scene
                {
                    if sid == *scene_id && *native_ready {
                        self.scene = ScenePhase::Ready {
                            scene_id: *scene_id,
                            started_ms: self.now_ms,
                            timeout_ms: self.config.scene_ready_timeout_ms,
                        };
                        let ev = self.next_event_id();
                        stats.last_causality_id = *scene_id;
                        self.broadcast_to_remote_peers(
                            &Message::SceneReady(SceneReady {
                                event_id: ev,
                                scene_id: *scene_id,
                                native_ready: true,
                            }),
                            outputs,
                            stats,
                        );
                    }
                }
            }
            CoreInput::LocalSceneEnd {
                scene_id,
                end_reason,
                native_lifecycle_complete,
            } => {
                let ev = self.next_event_id();
                stats.last_causality_id = *scene_id;
                if *native_lifecycle_complete {
                    self.scene = ScenePhase::Idle;
                    self.broadcast_to_remote_peers(
                        &Message::SceneCommit(SceneCommit {
                            event_id: ev,
                            scene_id: *scene_id,
                            native_lifecycle_complete: true,
                        }),
                        outputs,
                        stats,
                    );
                    self.emit_mutation(
                        GameMutation::SceneCommitted {
                            scene_id: *scene_id,
                        },
                        0x0506,
                        outputs,
                        stats,
                    );
                } else {
                    self.scene = ScenePhase::Ending {
                        scene_id: *scene_id,
                        started_ms: self.now_ms,
                        timeout_ms: self.config.scene_ending_timeout_ms,
                    };
                    self.broadcast_to_remote_peers(
                        &Message::SceneEnd(SceneEnd {
                            event_id: ev,
                            scene_id: *scene_id,
                            end_reason: *end_reason,
                            native_lifecycle_complete: false,
                        }),
                        outputs,
                        stats,
                    );
                }
            }
            CoreInput::LocalCultClockUpdate {
                day_number,
                day_time_ms,
                season_id,
                phase,
                pause_reason,
                sermon_reset_day,
            } => {
                // Only Host owns CultClockSync (Section 12 / REG-06).
                if self.config.role != Role::Host {
                    stats.drops_auth = stats.drops_auth.saturating_add(1);
                    return;
                }
                let sync = CultClockSync {
                    session_id: self.config.session_id,
                    day_number: *day_number,
                    day_time_ms: *day_time_ms,
                    season_id: *season_id,
                    phase: *phase,
                    pause_reason: *pause_reason,
                    sermon_reset_day: *sermon_reset_day,
                };
                self.clock = Some(sync);
                self.broadcast_to_remote_peers(&Message::CultClockSync(sync), outputs, stats);
            }
            CoreInput::ShadowObservation(obs) => {
                self.handle_shadow_observation(obs, outputs, stats);
            }
        }
    }

    fn emit_shadow_diff(
        &mut self,
        kind: u16,
        causality_id: u64,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        self.shadow_counters.diffs_emitted = self.shadow_counters.diffs_emitted.saturating_add(1);
        match kind {
            shadow_diff_kind::UNKNOWN_IDENTITY => {
                self.shadow_counters.unknowns_total =
                    self.shadow_counters.unknowns_total.saturating_add(1);
            }
            shadow_diff_kind::MISSING_ACTOR => {
                self.shadow_counters.missing_actor_diffs =
                    self.shadow_counters.missing_actor_diffs.saturating_add(1);
            }
            shadow_diff_kind::HP_DIVERGENCE => {
                self.shadow_counters.hp_diffs = self.shadow_counters.hp_diffs.saturating_add(1);
            }
            shadow_diff_kind::OWNER_DIVERGENCE => {
                self.shadow_counters.owner_diffs =
                    self.shadow_counters.owner_diffs.saturating_add(1);
            }
            shadow_diff_kind::SCENE_MISMATCH_OR_STALL => {
                self.shadow_counters.scene_diffs =
                    self.shadow_counters.scene_diffs.saturating_add(1);
            }
            shadow_diff_kind::CLOCK_DIVERGENCE => {
                self.shadow_counters.clock_diffs =
                    self.shadow_counters.clock_diffs.saturating_add(1);
            }
            shadow_diff_kind::MALFORMED_OR_STALE => {
                self.shadow_counters.malformed_diffs =
                    self.shadow_counters.malformed_diffs.saturating_add(1);
            }
            _ => {}
        }
        stats.last_causality_id = causality_id;
        outputs.push(CoreOutput::ShadowDiff { kind, causality_id });
    }

    /// Passive M2 comparison of observed legacy game events against canonical core state.
    /// Never emits SendFrame or GameMutation; marks unrepresentable legacy fields as UNKNOWN_IDENTITY.
    fn handle_shadow_observation(
        &mut self,
        obs: &ShadowObservation,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        self.shadow_counters.observations_total =
            self.shadow_counters.observations_total.saturating_add(1);
        match obs {
            ShadowObservation::RoomObserved {
                room_key,
                observed_owner_peer_id,
                room_gen_known,
                causality_id,
            } => {
                if room_gen_known.is_none() {
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        *causality_id,
                        outputs,
                        stats,
                    );
                }
                let room_info = self
                    .rooms
                    .get(room_key)
                    .map(|r| (r.active_owner(), r.room_gen));
                if let Some((active_owner, current_gen)) = room_info {
                    if let Some(active) = active_owner {
                        if active != *observed_owner_peer_id {
                            self.emit_shadow_diff(
                                shadow_diff_kind::OWNER_DIVERGENCE,
                                *causality_id,
                                outputs,
                                stats,
                            );
                        }
                    }
                    if let Some(obs_gen) = room_gen_known {
                        if *obs_gen != current_gen {
                            self.emit_shadow_diff(
                                shadow_diff_kind::MALFORMED_OR_STALE,
                                *causality_id,
                                outputs,
                                stats,
                            );
                        }
                    }
                } else {
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        *causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            ShadowObservation::ActorObserved {
                room_key,
                entity_id,
                observed_hp,
                observed_alive,
                identity_known,
                causality_id,
            } => {
                if !identity_known {
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                }
                if !observed_hp.is_finite() || *observed_hp < 0.0 || *observed_hp > 10_000.0_f32 {
                    self.emit_shadow_diff(
                        shadow_diff_kind::MALFORMED_OR_STALE,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                }
                let Some(room) = self.rooms.get(room_key) else {
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                };
                let Some(actor) = room.actors.get(entity_id) else {
                    self.emit_shadow_diff(
                        shadow_diff_kind::MISSING_ACTOR,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                };
                if (actor.hp - *observed_hp).abs() > 0.01 || (actor.hp > 0.0) != *observed_alive {
                    self.emit_shadow_diff(
                        shadow_diff_kind::HP_DIVERGENCE,
                        *causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            ShadowObservation::DamageObserved {
                room_key,
                entity_id,
                delta_hp,
                post_hp,
                source_peer_id: _,
                causality_id,
            } => {
                if !delta_hp.is_finite()
                    || !post_hp.is_finite()
                    || *delta_hp < 0.0
                    || *delta_hp > 10_000.0_f32
                    || *post_hp < 0.0
                {
                    self.emit_shadow_diff(
                        shadow_diff_kind::MALFORMED_OR_STALE,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                }
                let Some(room) = self.rooms.get(room_key) else {
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                };
                let Some(actor) = room.actors.get(entity_id) else {
                    self.emit_shadow_diff(
                        shadow_diff_kind::MISSING_ACTOR,
                        *causality_id,
                        outputs,
                        stats,
                    );
                    return;
                };
                if (actor.hp - *post_hp).abs() > 0.01 {
                    self.emit_shadow_diff(
                        shadow_diff_kind::HP_DIVERGENCE,
                        *causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            ShadowObservation::SceneObserved {
                scene_id,
                observed_active,
                elapsed_ms,
                causality_id,
            } => {
                let core_active = matches!(
                    self.scene,
                    ScenePhase::Preparing { .. } | ScenePhase::Ready { .. } | ScenePhase::Active { .. }
                );
                let stalled = *observed_active
                    && *elapsed_ms > self.config.scene_active_timeout_ms;
                let id_mismatch = match self.scene {
                    ScenePhase::Preparing { scene_id: sid, .. }
                    | ScenePhase::Ready { scene_id: sid, .. }
                    | ScenePhase::Active { scene_id: sid, .. } => sid != *scene_id,
                    ScenePhase::Idle => *observed_active,
                    ScenePhase::Ending { scene_id: sid, .. } => sid != *scene_id,
                };
                if stalled || (*observed_active != core_active) || id_mismatch {
                    self.emit_shadow_diff(
                        shadow_diff_kind::SCENE_MISMATCH_OR_STALL,
                        *causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            ShadowObservation::ClockObserved {
                day_number,
                day_time_ms,
                source_peer_id,
                causality_id,
            } => {
                let regressed = if let Some(clk) = self.clock {
                    *day_number < clk.day_number
                        || (*day_number == clk.day_number && *day_time_ms < clk.day_time_ms)
                } else {
                    false
                };
                let non_host_authority = *source_peer_id != HOST_PEER_ID;
                if regressed || non_host_authority {
                    self.emit_shadow_diff(
                        shadow_diff_kind::CLOCK_DIVERGENCE,
                        *causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            ShadowObservation::UnknownLegacyEvent {
                legacy_kind: _,
                causality_id,
            } => {
                self.emit_shadow_diff(
                    shadow_diff_kind::UNKNOWN_IDENTITY,
                    *causality_id,
                    outputs,
                    stats,
                );
            }
        }
    }


    /// Attempts read-only legacy COTLMP v0.9.4 (`0x173495` or raw `CoopSync.Kind` 1..=56)
    /// shadow ingestion when `SessionMode::Shadow` receives a non-MCP2 transport payload.
    /// Returns `true` if the frame was recognized and decoded as a legacy relay payload.
    fn try_ingest_legacy_shadow_frame(
        &mut self,
        sender_peer_id: u8,
        bytes: &[u8],
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) -> bool {
        use multicult_protocol::legacy::{
            decode_forwarded_relay_frame, decode_relay_payload, decode_scene_clock_payload,
            legacy_kind, translate_legacy_relay, LegacyDialogStep, LegacySceneClockPayload,
            LegacySceneStateEvent, LegacySceneStepEvent, LegacyShadowDetail,
        };

        let (legacy_msg, raw_inner_payload): (_, &[u8]) = if bytes.len() >= 4
            && u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
                == multicult_protocol::LEGACY_MAGIC
        {
            match decode_forwarded_relay_frame(bytes) {
                Ok(env) => {
                    let inner = if bytes.len() > 20 { &bytes[20..] } else { &[] };
                    (env.message, inner)
                }
                Err(_) => return false,
            }
        } else if !bytes.is_empty() && (1..=56).contains(&bytes[0]) {
            match decode_relay_payload(Some(sender_peer_id as u32), bytes) {
                Ok(msg) => (msg, bytes),
                Err(_) => return false,
            }
        } else {
            return false;
        };

        let obs = translate_legacy_relay(&legacy_msg);
        self.shadow_counters.observations_total =
            self.shadow_counters.observations_total.saturating_add(1);
        let causality_id = (self.now_ms << 16)
            ^ (self.shadow_counters.observations_total << 8)
            ^ (obs.legacy_kind as u64);
        let effective_sender = obs
            .forwarded_sender_id
            .map(|id| id as u8)
            .unwrap_or(sender_peer_id);

        match &obs.detail {
            LegacyShadowDetail::UnsupportedKind { kind, .. } => {
                let is_slice2_kind = matches!(
                    *kind,
                    legacy_kind::DIALOG
                        | legacy_kind::CULT_TIME
                        | legacy_kind::SCENE_STEP
                        | legacy_kind::RECRUIT
                        | legacy_kind::SCENE_PULL
                        | legacy_kind::SCENE_STATE
                        | legacy_kind::SCENE_HOLD
                );
                if is_slice2_kind {
                    match decode_scene_clock_payload(obs.forwarded_sender_id, raw_inner_payload) {
                        Err(_) => {
                            self.emit_shadow_diff(
                                shadow_diff_kind::MALFORMED_OR_STALE,
                                causality_id,
                                outputs,
                                stats,
                            );
                        }
                        Ok(sc_msg) => {
                            let core_active = matches!(
                                self.scene,
                                ScenePhase::Preparing { .. }
                                    | ScenePhase::Ready { .. }
                                    | ScenePhase::Active { .. }
                            );
                            match sc_msg.payload {
                                LegacySceneClockPayload::CultTime(ct) => {
                                    if ct.day < 0
                                        || ct.phase < 0
                                        || !ct.minutes.is_finite()
                                        || ct.minutes < 0.0
                                    {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::MALFORMED_OR_STALE,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        let day_number = ct.day as u32;
                                        let day_time_ms = (ct.minutes * 60_000.0)
                                            .clamp(0.0, u32::MAX as f32)
                                            as u32;
                                        let regressed = if let Some(clk) = self.clock {
                                            day_number < clk.day_number
                                                || (day_number == clk.day_number
                                                    && day_time_ms < clk.day_time_ms)
                                        } else {
                                            false
                                        };
                                        let non_host = effective_sender != HOST_PEER_ID;
                                        if regressed || non_host {
                                            self.emit_shadow_diff(
                                                shadow_diff_kind::CLOCK_DIVERGENCE,
                                                causality_id,
                                                outputs,
                                                stats,
                                            );
                                        } else {
                                            stats.last_causality_id = causality_id;
                                        }
                                    }
                                }
                                LegacySceneClockPayload::Dialog(dlg) => {
                                    let mismatch = match dlg.step {
                                        LegacyDialogStep::Line { .. }
                                        | LegacyDialogStep::Choice { .. }
                                        | LegacyDialogStep::Highlight { .. } => !core_active,
                                        LegacyDialogStep::End => core_active,
                                    };
                                    if mismatch {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::SCENE_MISMATCH_OR_STALL,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        stats.last_causality_id = causality_id;
                                    }
                                }
                                LegacySceneClockPayload::SceneStep(ss) => {
                                    let mismatch = match ss.event {
                                        LegacySceneStepEvent::Line
                                        | LegacySceneStepEvent::Answer => !core_active,
                                        LegacySceneStepEvent::End => core_active,
                                    };
                                    if mismatch {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::SCENE_MISMATCH_OR_STALL,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        stats.last_causality_id = causality_id;
                                    }
                                }
                                LegacySceneClockPayload::SceneState(st) => {
                                    let mismatch = match st.event {
                                        LegacySceneStateEvent::SceneOn
                                        | LegacySceneStateEvent::Talk
                                        | LegacySceneStateEvent::FilmOn => !core_active,
                                        LegacySceneStateEvent::SceneOff
                                        | LegacySceneStateEvent::FilmOff => core_active,
                                        LegacySceneStateEvent::Ready => {
                                            matches!(self.scene, ScenePhase::Idle)
                                        }
                                    };
                                    if mismatch {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::SCENE_MISMATCH_OR_STALL,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        stats.last_causality_id = causality_id;
                                    }
                                }
                                LegacySceneClockPayload::ScenePull(sp) => {
                                    if !sp.x.is_finite() || !sp.y.is_finite() {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::MALFORMED_OR_STALE,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else if matches!(self.scene, ScenePhase::Idle) {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::SCENE_MISMATCH_OR_STALL,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        stats.last_causality_id = causality_id;
                                    }
                                }
                                LegacySceneClockPayload::SceneHold(sh) => {
                                    if sh.holding != core_active {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::SCENE_MISMATCH_OR_STALL,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        stats.last_causality_id = causality_id;
                                    }
                                }
                                LegacySceneClockPayload::Recruit(rec) => {
                                    if rec.follower_id <= 0 {
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::MALFORMED_OR_STALE,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                    } else {
                                        // Legacy Recruit lacks canonical EventId/EntityId.
                                        self.emit_shadow_diff(
                                            shadow_diff_kind::UNKNOWN_IDENTITY,
                                            causality_id,
                                            outputs,
                                            stats,
                                        );
                                        if effective_sender != HOST_PEER_ID {
                                            self.emit_shadow_diff(
                                                shadow_diff_kind::OWNER_DIVERGENCE,
                                                causality_id,
                                                outputs,
                                                stats,
                                            );
                                        }
                                    }
                                }
                                LegacySceneClockPayload::NotInSceneClockSlice { .. } => {
                                    self.emit_shadow_diff(
                                        shadow_diff_kind::UNKNOWN_IDENTITY,
                                        causality_id,
                                        outputs,
                                        stats,
                                    );
                                }
                            }
                        }
                    }
                } else {
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            LegacyShadowDetail::RoomPlaceClaim { claims_owner } => {
                // Legacy v0.9.4 carries no room_gen or owner_epoch -> explicitly track unknown identity.
                self.emit_shadow_diff(
                    shadow_diff_kind::UNKNOWN_IDENTITY,
                    causality_id,
                    outputs,
                    stats,
                );
                if *claims_owner {
                    if let Some(ref place) = obs.place {
                        if let (Some(rx), Some(ry)) = (place.room_x, place.room_y) {
                            let sender = obs
                                .forwarded_sender_id
                                .map(|id| id as u8)
                                .unwrap_or(sender_peer_id);
                            let conflict = self.rooms.iter().any(|(k, r)| {
                                k.room_x == rx
                                    && k.room_y == ry
                                    && r.active_owner().is_some_and(|a| a != sender)
                            });
                            if conflict {
                                self.emit_shadow_diff(
                                    shadow_diff_kind::OWNER_DIVERGENCE,
                                    causality_id,
                                    outputs,
                                    stats,
                                );
                            }
                        }
                    }
                }
            }
            LegacyShadowDetail::EnemyHealthBatch { entries } => {
                let bad_fraction = entries
                    .iter()
                    .any(|(_, frac)| !frac.is_finite() || *frac < 0.0 || *frac > 1.0);
                if bad_fraction {
                    self.emit_shadow_diff(
                        shadow_diff_kind::MALFORMED_OR_STALE,
                        causality_id,
                        outputs,
                        stats,
                    );
                } else {
                    // Legacy enemy_id strings lack canonical u64 entity_id.
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            LegacyShadowDetail::PlayerHitReported { damage, .. } => {
                if !damage.is_finite() || *damage < 0.0 || *damage > 10_000.0_f32 {
                    self.emit_shadow_diff(
                        shadow_diff_kind::MALFORMED_OR_STALE,
                        causality_id,
                        outputs,
                        stats,
                    );
                } else {
                    // Legacy PlayerHit carries no canonical EventId or EntityId.
                    self.emit_shadow_diff(
                        shadow_diff_kind::UNKNOWN_IDENTITY,
                        causality_id,
                        outputs,
                        stats,
                    );
                }
            }
            LegacyShadowDetail::EnemySnapshotBatch { .. }
            | LegacyShadowDetail::RunAnnounced { .. }
            | LegacyShadowDetail::RoomClearedReported
            | LegacyShadowDetail::PeerHello { .. } => {
                stats.last_causality_id = causality_id;
            }
        }
        true
    }

    fn handle_transport_frame(
        &mut self,
        sender_peer_id: u8,
        bytes: &[u8],
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        let (hdr, msg) = match decode_frame(bytes) {
            Ok(v) => v,
            Err(ProtocolError::ProtocolMismatch | ProtocolError::UnsupportedFlags) => {
                stats.drops_version = stats.drops_version.saturating_add(1);
                return;
            }
            Err(_) => {
                if self.config.mode == SessionMode::Shadow
                    && self.try_ingest_legacy_shadow_frame(sender_peer_id, bytes, outputs, stats)
                {
                    return;
                }
                stats.drops_decode = stats.drops_decode.saturating_add(1);
                return;
            }
        };

        // Handshake & Rejoin are allowed before incarnation binding is established.
        match &msg {
            Message::Hello(hello) => {
                self.handle_hello(sender_peer_id, hello, outputs, stats);
                return;
            }
            Message::Welcome(welcome) => {
                self.handle_welcome(sender_peer_id, *welcome, outputs, stats);
                return;
            }
            Message::RejoinRequest(req) => {
                self.handle_rejoin_request(sender_peer_id, *req, outputs, stats);
                return;
            }
            Message::RejoinSnapshot(snap) => {
                self.handle_rejoin_snapshot(sender_peer_id, snap, outputs, stats);
                return;
            }
            _ => {}
        }

        // Strict Section 12 sender-to-connection + incarnation authentication (`REG-11`).
        let Some(peer) = self.peers.get_mut(&sender_peer_id) else {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        };
        if !peer.connected || hdr.incarnation != peer.incarnation {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        peer.last_seen_ms = self.now_ms;

        // Verify EventId binding when message carries one.
        if let Some(ev) = message_event_id(&msg) {
            if ev.peer_id != sender_peer_id || ev.incarnation != hdr.incarnation {
                stats.drops_auth = stats.drops_auth.saturating_add(1);
                return;
            }
            if !self.dedup.insert(ev) {
                stats.drops_duplicate = stats.drops_duplicate.saturating_add(1);
                return;
            }
            stats.last_causality_id = ev.event_seq;
        }

        match msg {
            Message::Ping(ping) => {
                self.emit_frame(
                    sender_peer_id,
                    &Message::Pong(Pong {
                        ping_seq: ping.ping_seq,
                        echo_time_ms: ping.sender_time_ms,
                        responder_time_ms: self.now_ms,
                    }),
                    outputs,
                    stats,
                );
            }
            Message::Pong(_) => {}
            Message::Goodbye(Goodbye { .. }) => {
                self.handle_peer_disconnect(sender_peer_id, outputs, stats);
            }
            Message::RoomEnterReq(req) => {
                if self.config.role != Role::Host {
                    stats.drops_auth = stats.drops_auth.saturating_add(1);
                    return;
                }
                self.host_process_room_enter(sender_peer_id, req, outputs, stats);
            }
            Message::RoomOwnerAssign(assign) => {
                if sender_peer_id != HOST_PEER_ID {
                    stats.drops_auth = stats.drops_auth.saturating_add(1);
                    return;
                }
                self.apply_room_owner_assign(sender_peer_id, assign, outputs, stats);
            }
            Message::RoomTakeoverSnapshot(snap) => {
                self.apply_room_takeover_snapshot(sender_peer_id, snap, outputs, stats);
            }
            Message::RoomOwnerAck(ack) => {
                self.apply_room_owner_ack(sender_peer_id, ack, outputs, stats);
            }
            Message::RoomOwnerActivate(act) => {
                self.apply_room_owner_activate(sender_peer_id, act, outputs, stats);
            }
            Message::RoomLeave(leave) => {
                if self.config.role == Role::Host {
                    self.host_process_room_leave(sender_peer_id, leave, outputs, stats);
                }
            }
            Message::CombatActionReq(req) => {
                self.owner_process_combat_action(sender_peer_id, req, outputs, stats);
            }
            Message::CombatOutcomeEvt(evt) => {
                self.apply_combat_outcome(sender_peer_id, evt, outputs, stats);
            }
            Message::PlayerHitNotice(notice) => {
                self.apply_player_hit_notice(sender_peer_id, notice, outputs, stats);
            }
            Message::PlayerHitConfirm(confirm) => {
                self.apply_player_hit_confirm(sender_peer_id, confirm, outputs, stats);
            }
            Message::RoomClearedEvt(evt) => {
                if self.validate_room_epoch(&evt.room_scope, stats) {
                    let key = RoomKey::from_scope(&evt.room_scope);
                    if let Some(room) = self.rooms.get_mut(&key) {
                        room.room_cleared = true;
                        room.snapshot_commit_seq =
                            room.snapshot_commit_seq.max(evt.snapshot_commit_seq);
                    }
                    self.emit_mutation(
                        GameMutation::RoomCleared {
                            room_scope: evt.room_scope,
                            snapshot_commit_seq: evt.snapshot_commit_seq,
                        },
                        0x0305,
                        outputs,
                        stats,
                    );
                }
            }
            Message::ScenePrepare(prep) => {
                let timeout = if prep.timeout_override_ms > 0 {
                    prep.timeout_override_ms
                } else {
                    self.config.scene_prepare_timeout_ms
                };
                self.scene = ScenePhase::Preparing {
                    scene_id: prep.scene_id,
                    started_ms: self.now_ms,
                    timeout_ms: timeout,
                };
            }
            Message::SceneReady(ready) => {
                if let ScenePhase::Preparing { scene_id, .. } = self.scene {
                    if scene_id == ready.scene_id && ready.native_ready {
                        self.scene = ScenePhase::Active {
                            scene_id,
                            started_ms: self.now_ms,
                            timeout_ms: self.config.scene_active_timeout_ms,
                        };
                        if self.config.role == Role::Host {
                            let ev = self.next_event_id();
                            self.emit_frame(
                                sender_peer_id,
                                &Message::SceneStart(SceneStart {
                                    event_id: ev,
                                    scene_id,
                                }),
                                outputs,
                                stats,
                            );
                        }
                    }
                }
            }
            Message::SceneStart(start) => {
                self.scene = ScenePhase::Active {
                    scene_id: start.scene_id,
                    started_ms: self.now_ms,
                    timeout_ms: self.config.scene_active_timeout_ms,
                };
            }
            Message::SceneCommit(commit) => {
                if commit.native_lifecycle_complete {
                    self.scene = ScenePhase::Idle;
                    self.emit_mutation(
                        GameMutation::SceneCommitted {
                            scene_id: commit.scene_id,
                        },
                        0x0506,
                        outputs,
                        stats,
                    );
                }
            }
            Message::SceneSafeAbort(abort) => {
                self.scene = ScenePhase::Idle;
                self.emit_mutation(
                    GameMutation::SceneSafeAborted {
                        scene_id: abort.scene_id,
                        abort_reason: abort.abort_reason,
                        action: abort.action,
                    },
                    0x0507,
                    outputs,
                    stats,
                );
            }
            Message::CultClockSync(sync) => {
                if sender_peer_id != HOST_PEER_ID || sync.session_id != self.config.session_id {
                    stats.drops_auth = stats.drops_auth.saturating_add(1);
                    return;
                }
                self.clock = Some(sync);
                self.emit_mutation(GameMutation::CultClockUpdated(sync), 0x0601, outputs, stats);
            }
            _ => {}
        }
    }

    fn handle_hello(
        &mut self,
        sender_peer_id: u8,
        hello: &Hello,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.role != Role::Host {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        if hello.protocol_minor != SUPPORTED_PROTOCOL_MINOR {
            stats.drops_version = stats.drops_version.saturating_add(1);
            self.emit_frame(
                sender_peer_id,
                &Message::Welcome(Welcome {
                    accepted: false,
                    reject_reason: 1,
                    assigned_peer_id: 0,
                    assigned_incarnation: 0,
                    session_id: self.config.session_id,
                    negotiated_caps: 0,
                }),
                outputs,
                stats,
            );
            return;
        }
        let assigned_peer = if sender_peer_id > 1 {
            sender_peer_id
        } else {
            let p = self.next_peer_id;
            self.next_peer_id = self.next_peer_id.saturating_add(1);
            p
        };
        let next_inc = self
            .peers
            .get(&assigned_peer)
            .map(|p| p.incarnation.saturating_add(1))
            .unwrap_or(1);
        self.peers.insert(
            assigned_peer,
            PeerSession {
                incarnation: next_inc,
                connected: true,
                last_seen_ms: self.now_ms,
            },
        );
        self.emit_frame(
            sender_peer_id,
            &Message::Welcome(Welcome {
                accepted: true,
                reject_reason: 0,
                assigned_peer_id: assigned_peer,
                assigned_incarnation: next_inc,
                session_id: self.config.session_id,
                negotiated_caps: hello.feature_caps & SUPPORTED_FEATURE_CAPS,
            }),
            outputs,
            stats,
        );
    }

    fn handle_welcome(
        &mut self,
        sender_peer_id: u8,
        welcome: Welcome,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.role != Role::Guest || sender_peer_id != HOST_PEER_ID {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        if !welcome.accepted || welcome.assigned_incarnation == 0 {
            stats.drops_version = stats.drops_version.saturating_add(1);
            return;
        }
        self.config.local_peer_id = welcome.assigned_peer_id;
        self.config.connection_incarnation = welcome.assigned_incarnation;
        self.config.session_id = welcome.session_id;
        self.peers.insert(
            HOST_PEER_ID,
            PeerSession {
                incarnation: 1,
                connected: true,
                last_seen_ms: self.now_ms,
            },
        );
        self.emit_mutation(
            GameMutation::HandshakeAccepted {
                assigned_peer_id: welcome.assigned_peer_id,
                assigned_incarnation: welcome.assigned_incarnation,
                session_id: welcome.session_id,
            },
            0x0002,
            outputs,
            stats,
        );
    }

    fn handle_rejoin_request(
        &mut self,
        sender_peer_id: u8,
        req: RejoinRequest,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.role != Role::Host || req.session_id != self.config.session_id {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        let peer_id = if req.last_peer_id > 1 {
            req.last_peer_id
        } else {
            sender_peer_id.max(2)
        };
        let prev_inc = self
            .peers
            .get(&peer_id)
            .map(|p| p.incarnation)
            .unwrap_or(req.last_incarnation);
        let new_incarnation = prev_inc.max(req.last_incarnation).saturating_add(1);
        self.peers.insert(
            peer_id,
            PeerSession {
                incarnation: new_incarnation,
                connected: true,
                last_seen_ms: self.now_ms,
            },
        );
        let (room_scope, room_cleared, actors) =
            if let Some(room) = self.rooms.values().next() {
                (
                    room.scope(),
                    room.room_cleared,
                    room.actors.values().copied().collect(),
                )
            } else {
                (
                    RoomScope {
                        session_id: self.config.session_id,
                        run_id: 0,
                        floor_index: 0,
                        room_x: 0,
                        room_y: 0,
                        room_gen: 1,
                        owner_epoch: 0,
                    },
                    false,
                    Vec::new(),
                )
            };
        let clk = self.clock.unwrap_or(CultClockSync {
            session_id: self.config.session_id,
            day_number: 1,
            day_time_ms: 0,
            season_id: 0,
            phase: 0,
            pause_reason: 0,
            sermon_reset_day: 0,
        });
        self.emit_frame(
            sender_peer_id,
            &Message::RejoinSnapshot(RejoinSnapshot {
                session_id: self.config.session_id,
                assigned_peer_id: peer_id,
                new_incarnation,
                room_scope,
                clock_day: clk.day_number,
                clock_time_ms: clk.day_time_ms,
                sermon_reset_day: clk.sermon_reset_day,
                room_cleared,
                actors,
            }),
            outputs,
            stats,
        );
    }

    fn handle_rejoin_snapshot(
        &mut self,
        sender_peer_id: u8,
        snap: &RejoinSnapshot,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.role != Role::Guest || sender_peer_id != HOST_PEER_ID {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        self.config.local_peer_id = snap.assigned_peer_id;
        self.config.connection_incarnation = snap.new_incarnation;
        let key = RoomKey::from_scope(&snap.room_scope);
        let room = self
            .rooms
            .entry(key)
            .or_insert_with(|| RoomRecord::new(key));
        room.room_gen = snap.room_scope.room_gen;
        room.owner_epoch = snap.room_scope.owner_epoch;
        room.room_cleared = snap.room_cleared;
        room.actors.clear();
        for a in &snap.actors {
            room.actors.insert(a.entity_id, *a);
        }
        self.emit_mutation(
            GameMutation::HandshakeAccepted {
                assigned_peer_id: snap.assigned_peer_id,
                assigned_incarnation: snap.new_incarnation,
                session_id: snap.session_id,
            },
            0x0604,
            outputs,
            stats,
        );
    }

    fn handle_peer_disconnect(
        &mut self,
        peer_id: u8,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if let Some(p) = self.peers.get_mut(&peer_id) {
            p.connected = false;
        }
        if self.config.role != Role::Host {
            return;
        }
        let keys: Vec<RoomKey> = self.rooms.keys().copied().collect();
        for key in keys {
            let scope = self.rooms.get(&key).map(|r| r.scope()).unwrap();
            let leave = RoomLeave {
                event_id: EventId {
                    peer_id,
                    incarnation: self.peer_incarnation(peer_id).unwrap_or(1),
                    event_seq: 0,
                },
                transition_id: self.next_transition(),
                room_scope: scope,
            };
            self.host_process_room_leave(peer_id, leave, outputs, stats);
        }
    }

    /// Host-arbitrated first-valid-occupant room entry (`REG-09`, `REG-10`).
    fn host_process_room_enter(
        &mut self,
        peer_id: u8,
        req: RoomEnterReq,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if req.session_id != self.config.session_id {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        let key = RoomKey {
            session_id: req.session_id,
            run_id: req.run_id,
            floor_index: req.floor_index,
            room_x: req.room_x,
            room_y: req.room_y,
        };
        let room = self
            .rooms
            .entry(key)
            .or_insert_with(|| RoomRecord::new(key));

        // RoomGen is NOT a per-player entry counter; only bump on explicit reset of an empty room.
        if req.request_reset && room.occupants.is_empty() {
            room.room_gen = room.room_gen.saturating_add(1);
            room.actors.clear();
            room.room_cleared = false;
            room.snapshot_commit_seq = 0;
        }

        if !room.occupants.contains(&peer_id) {
            room.occupants.push(peer_id);
        }

        let prev_epoch = room.owner_epoch;
        let owner_peer_id = match room.authority {
            RoomAuthorityState::Unowned => {
                room.owner_epoch = room.owner_epoch.saturating_add(1);
                room.authority = RoomAuthorityState::Active {
                    owner_peer_id: peer_id,
                };
                peer_id
            }
            // Section 12 Decision 1: First valid occupant keeps ownership even if Host enters later!
            RoomAuthorityState::Active { owner_peer_id } => owner_peer_id,
            RoomAuthorityState::SuspendedAwaitingResync { pending_owner, .. } => pending_owner,
        };

        let scope = room.scope();
        let state_available = matches!(room.authority, RoomAuthorityState::Active { .. });
        let assign = RoomOwnerAssign {
            room_scope: scope,
            owner_peer_id,
            state_available,
            prev_epoch,
            causality_transition_id: req.transition_id,
        };
        stats.last_causality_id = req.transition_id;

        self.emit_mutation(
            GameMutation::RoomOwnerChanged {
                room_scope: scope,
                owner_peer_id,
                state_available,
            },
            0x0102,
            outputs,
            stats,
        );
        self.broadcast_to_remote_peers(&Message::RoomOwnerAssign(assign), outputs, stats);
    }

    /// Host handles room departure or owner loss -> `SuspendedAwaitingResync` + committed snapshot transfer (`REG-10`).
    fn host_process_room_leave(
        &mut self,
        peer_id: u8,
        leave: RoomLeave,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        let key = RoomKey::from_scope(&leave.room_scope);
        let Some(room) = self.rooms.get_mut(&key) else {
            return;
        };
        room.occupants.retain(|&p| p != peer_id);

        let was_owner = room.active_owner() == Some(peer_id);
        if !was_owner {
            return;
        }

        if room.occupants.is_empty() {
            room.authority = RoomAuthorityState::Unowned;
            return;
        }

        // Deterministic tie-break: lowest remaining peer_id becomes pending owner.
        let mut remaining = room.occupants.clone();
        remaining.sort_unstable();
        let new_owner = remaining[0];
        let prev_epoch = room.owner_epoch;
        room.owner_epoch = room.owner_epoch.saturating_add(1);
        room.authority = RoomAuthorityState::SuspendedAwaitingResync {
            pending_owner: new_owner,
            snapshot_received: true,
            ack_received: false,
            resync_started_ms: self.now_ms,
        };
        let scope = room.scope();
        let assign = RoomOwnerAssign {
            room_scope: scope,
            owner_peer_id: new_owner,
            state_available: false,
            prev_epoch,
            causality_transition_id: leave.transition_id,
        };
        let snapshot = RoomTakeoverSnapshot {
            room_scope: scope,
            snapshot_commit_seq: room.snapshot_commit_seq,
            room_cleared: room.room_cleared,
            actors: room.actors.values().copied().collect(),
        };

        self.emit_mutation(
            GameMutation::RoomOwnerChanged {
                room_scope: scope,
                owner_peer_id: new_owner,
                state_available: false,
            },
            0x0102,
            outputs,
            stats,
        );
        self.broadcast_to_remote_peers(&Message::RoomOwnerAssign(assign), outputs, stats);
        if new_owner != self.config.local_peer_id {
            self.emit_frame(
                new_owner,
                &Message::RoomTakeoverSnapshot(snapshot),
                outputs,
                stats,
            );
        } else {
            // Host-local takeover: atomically commit with its own verified snapshot and disseminate RoomOwnerActivate (0x0106).
            if let Some(r) = self.rooms.get_mut(&key) {
                r.authority = RoomAuthorityState::Active {
                    owner_peer_id: new_owner,
                };
            }
            let act = RoomOwnerActivate {
                room_scope: scope,
                active_owner_peer_id: new_owner,
                committed_snapshot_seq: snapshot.snapshot_commit_seq,
            };
            self.emit_mutation(
                GameMutation::RoomTakeoverApplied {
                    room_scope: scope,
                    snapshot_commit_seq: snapshot.snapshot_commit_seq,
                    room_cleared: snapshot.room_cleared,
                    actor_count: snapshot.actors.len() as u16,
                },
                0x0103,
                outputs,
                stats,
            );
            self.emit_mutation(
                GameMutation::RoomOwnerChanged {
                    room_scope: scope,
                    owner_peer_id: new_owner,
                    state_available: true,
                },
                0x0106,
                outputs,
                stats,
            );
            self.broadcast_to_remote_peers(&Message::RoomOwnerActivate(act), outputs, stats);
        }
    }

    fn apply_room_owner_assign(
        &mut self,
        sender_peer_id: u8,
        assign: RoomOwnerAssign,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if sender_peer_id != HOST_PEER_ID {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        let key = RoomKey::from_scope(&assign.room_scope);
        let room = self
            .rooms
            .entry(key)
            .or_insert_with(|| RoomRecord::new(key));
        if assign.room_scope.room_gen < room.room_gen {
            stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
            return;
        }
        if assign.room_scope.room_gen == room.room_gen {
            if assign.room_scope.owner_epoch < room.owner_epoch {
                stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
                return;
            }
            if room.owner_epoch != 0 && assign.room_scope.owner_epoch == room.owner_epoch {
                // Duplicate/same-epoch Assign must NEVER regress Active or snapshot_received state.
                stats.drops_duplicate = stats.drops_duplicate.saturating_add(1);
                return;
            }
        }
        room.room_gen = assign.room_scope.room_gen;
        room.owner_epoch = assign.room_scope.owner_epoch;
        room.authority = if assign.state_available {
            RoomAuthorityState::Active {
                owner_peer_id: assign.owner_peer_id,
            }
        } else {
            RoomAuthorityState::SuspendedAwaitingResync {
                pending_owner: assign.owner_peer_id,
                snapshot_received: false,
                ack_received: false,
                resync_started_ms: self.now_ms,
            }
        };
        stats.last_causality_id = assign.causality_transition_id;
        self.emit_mutation(
            GameMutation::RoomOwnerChanged {
                room_scope: assign.room_scope,
                owner_peer_id: assign.owner_peer_id,
                state_available: assign.state_available,
            },
            0x0102,
            outputs,
            stats,
        );
    }

    fn apply_room_takeover_snapshot(
        &mut self,
        sender_peer_id: u8,
        snap: RoomTakeoverSnapshot,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        // Section 13 Amendment 2: validate Host provenance before installing takeover snapshot.
        if sender_peer_id != HOST_PEER_ID {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        let key = RoomKey::from_scope(&snap.room_scope);
        let Some(room) = self.rooms.get_mut(&key) else {
            stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
            return;
        };
        if snap.room_scope.room_gen != room.room_gen || snap.room_scope.owner_epoch < room.owner_epoch {
            stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
            return;
        }
        if snap.room_scope.owner_epoch > room.owner_epoch {
            stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
            return;
        }
        if !matches!(room.authority, RoomAuthorityState::SuspendedAwaitingResync { .. }) {
            stats.drops_duplicate = stats.drops_duplicate.saturating_add(1);
            return;
        }
        room.snapshot_commit_seq = snap.snapshot_commit_seq;
        room.room_cleared = snap.room_cleared;
        room.actors.clear();
        for a in &snap.actors {
            room.actors.insert(a.entity_id, *a);
        }
        let mut send_ack = false;
        if let RoomAuthorityState::SuspendedAwaitingResync {
            pending_owner,
            resync_started_ms,
            ..
        } = room.authority
        {
            // Section 13 Amendment 2: Do NOT activate on Assign/Snapshot alone; wait for Host RoomOwnerActivate!
            room.authority = RoomAuthorityState::SuspendedAwaitingResync {
                pending_owner,
                snapshot_received: true,
                ack_received: false,
                resync_started_ms,
            };
            if pending_owner == self.config.local_peer_id {
                send_ack = true;
            }
        }
        self.emit_mutation(
            GameMutation::RoomTakeoverApplied {
                room_scope: snap.room_scope,
                snapshot_commit_seq: snap.snapshot_commit_seq,
                room_cleared: snap.room_cleared,
                actor_count: snap.actors.len() as u16,
            },
            0x0103,
            outputs,
            stats,
        );
        if send_ack {
            self.emit_frame(
                sender_peer_id,
                &Message::RoomOwnerAck(RoomOwnerAck {
                    room_scope: snap.room_scope,
                    snapshot_commit_seq: snap.snapshot_commit_seq,
                }),
                outputs,
                stats,
            );
        }
    }

    fn apply_room_owner_ack(
        &mut self,
        sender_peer_id: u8,
        ack: RoomOwnerAck,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if self.config.role != Role::Host {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        let key = RoomKey::from_scope(&ack.room_scope);
        let activate_msg = {
            let Some(room) = self.rooms.get_mut(&key) else {
                stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
                return;
            };
            if ack.room_scope.room_gen != room.room_gen || ack.room_scope.owner_epoch < room.owner_epoch {
                stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
                return;
            }
            if ack.room_scope.owner_epoch > room.owner_epoch {
                stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
                return;
            }
            if let RoomAuthorityState::SuspendedAwaitingResync {
                pending_owner,
                snapshot_received,
                resync_started_ms,
                ..
            } = room.authority
            {
                if !snapshot_received
                    || sender_peer_id != pending_owner
                    || ack.snapshot_commit_seq != room.snapshot_commit_seq
                {
                    stats.drops_auth = stats.drops_auth.saturating_add(1);
                    return;
                }
                room.authority = RoomAuthorityState::Active {
                    owner_peer_id: pending_owner,
                };
                stats.last_resync_latency_us = self
                    .now_ms
                    .saturating_sub(resync_started_ms)
                    .saturating_mul(1000) as u32;
                Some(RoomOwnerActivate {
                    room_scope: room.scope(),
                    active_owner_peer_id: pending_owner,
                    committed_snapshot_seq: room.snapshot_commit_seq,
                })
            } else {
                None
            }
        };
        if let Some(act) = activate_msg {
            self.emit_mutation(
                GameMutation::RoomOwnerChanged {
                    room_scope: act.room_scope,
                    owner_peer_id: act.active_owner_peer_id,
                    state_available: true,
                },
                0x0106,
                outputs,
                stats,
            );
            self.broadcast_to_remote_peers(&Message::RoomOwnerActivate(act), outputs, stats);
        }
    }

    /// Host-sent authoritative transfer activation (`0x0106`, Section 13 Amendment 2).
    fn apply_room_owner_activate(
        &mut self,
        sender_peer_id: u8,
        act: RoomOwnerActivate,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if sender_peer_id != HOST_PEER_ID {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        let key = RoomKey::from_scope(&act.room_scope);
        let Some(room) = self.rooms.get_mut(&key) else {
            stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
            return;
        };
        if act.room_scope.room_gen != room.room_gen || act.room_scope.owner_epoch < room.owner_epoch {
            stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
            return;
        }
        if act.room_scope.owner_epoch > room.owner_epoch {
            stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
            return;
        }
        if act.committed_snapshot_seq != room.snapshot_commit_seq {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        if let RoomAuthorityState::SuspendedAwaitingResync {
            pending_owner,
            snapshot_received,
            resync_started_ms,
            ..
        } = room.authority
        {
            if act.active_owner_peer_id != pending_owner
                || (pending_owner == self.config.local_peer_id && !snapshot_received)
            {
                stats.drops_auth = stats.drops_auth.saturating_add(1);
                return;
            }
            room.authority = RoomAuthorityState::Active {
                owner_peer_id: pending_owner,
            };
            stats.last_resync_latency_us = self
                .now_ms
                .saturating_sub(resync_started_ms)
                .saturating_mul(1000) as u32;
            self.emit_mutation(
                GameMutation::RoomOwnerChanged {
                    room_scope: act.room_scope,
                    owner_peer_id: pending_owner,
                    state_available: true,
                },
                0x0106,
                outputs,
                stats,
            );
        }
    }

    /// Strict epoch validation: rejects both stale (< current) AND unknown future (> current) epochs.
    fn validate_room_epoch(&self, scope: &RoomScope, stats: &mut CoreStats) -> bool {
        let key = RoomKey::from_scope(scope);
        let Some(room) = self.rooms.get(&key) else {
            stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
            return false;
        };
        if scope.room_gen != room.room_gen {
            stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
            return false;
        }
        if scope.owner_epoch < room.owner_epoch {
            stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(1);
            return false;
        }
        if scope.owner_epoch > room.owner_epoch {
            stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(1);
            return false;
        }
        true
    }

    fn owner_process_combat_action(
        &mut self,
        _sender_peer_id: u8,
        req: CombatActionReq,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if !self.validate_room_epoch(&req.room_scope, stats) {
            return;
        }
        if !req.suggested_damage.is_finite()
            || !(0.0..=MAX_DAMAGE_PER_EVENT).contains(&req.suggested_damage)
        {
            stats.drops_decode = stats.drops_decode.saturating_add(1);
            return;
        }
        let key = RoomKey::from_scope(&req.room_scope);
        let (scope, commit_seq, applied_damage, new_hp, killed, all_dead) = {
            let Some(room) = self.rooms.get_mut(&key) else {
                return;
            };
            // Only active owner commits combat state; never while SuspendedAwaitingResync!
            if room.active_owner() != Some(self.config.local_peer_id) {
                stats.drops_auth = stats.drops_auth.saturating_add(1);
                return;
            }
            let (applied, new_hp, killed) = {
                let Some(actor) = room.actors.get_mut(&req.target_entity_id) else {
                    return;
                };
                if actor.hp <= 0.0 {
                    return;
                }
                let applied = req.suggested_damage.min(actor.hp);
                actor.hp = (actor.hp - applied).max(0.0);
                (applied, actor.hp, actor.hp == 0.0)
            };
            room.snapshot_commit_seq = room.snapshot_commit_seq.saturating_add(1);
            let all_dead = !room.actors.is_empty() && room.actors.values().all(|a| a.hp <= 0.0);
            if all_dead {
                room.room_cleared = true;
            }
            (
                room.scope(),
                room.snapshot_commit_seq,
                applied,
                new_hp,
                killed,
                all_dead,
            )
        };

        let outcome_ev = self.next_event_id();
        let outcome = CombatOutcomeEvt {
            event_id: outcome_ev,
            ref_event_id: req.event_id,
            room_scope: scope,
            snapshot_commit_seq: commit_seq,
            target_entity_id: req.target_entity_id,
            applied_damage,
            new_hp,
            outcome_flags: if killed { 1 } else { 0 },
        };
        self.emit_mutation(
            GameMutation::CombatOutcomeApplied {
                room_scope: scope,
                target_entity_id: req.target_entity_id,
                applied_damage,
                new_hp,
                killed,
            },
            0x0302,
            outputs,
            stats,
        );
        self.broadcast_to_remote_peers(&Message::CombatOutcomeEvt(outcome), outputs, stats);

        if all_dead {
            let clear_ev = self.next_event_id();
            let clear_evt = RoomClearedEvt {
                event_id: clear_ev,
                room_scope: scope,
                snapshot_commit_seq: commit_seq,
            };
            self.emit_mutation(
                GameMutation::RoomCleared {
                    room_scope: scope,
                    snapshot_commit_seq: commit_seq,
                },
                0x0305,
                outputs,
                stats,
            );
            self.broadcast_to_remote_peers(&Message::RoomClearedEvt(clear_evt), outputs, stats);
        }
    }

    fn apply_combat_outcome(
        &mut self,
        sender_peer_id: u8,
        evt: CombatOutcomeEvt,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if !self.validate_room_epoch(&evt.room_scope, stats) {
            return;
        }
        let key = RoomKey::from_scope(&evt.room_scope);
        let Some(room) = self.rooms.get_mut(&key) else {
            return;
        };
        if room.active_owner() != Some(sender_peer_id) {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        if let Some(actor) = room.actors.get_mut(&evt.target_entity_id) {
            actor.hp = evt.new_hp.max(0.0);
        }
        room.snapshot_commit_seq = room.snapshot_commit_seq.max(evt.snapshot_commit_seq);
        self.emit_mutation(
            GameMutation::CombatOutcomeApplied {
                room_scope: evt.room_scope,
                target_entity_id: evt.target_entity_id,
                applied_damage: evt.applied_damage,
                new_hp: evt.new_hp,
                killed: (evt.outcome_flags & 1) != 0,
            },
            0x0302,
            outputs,
            stats,
        );
    }

    fn apply_player_hit_notice(
        &mut self,
        sender_peer_id: u8,
        notice: PlayerHitNotice,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if !self.validate_room_epoch(&notice.room_scope, stats) {
            return;
        }
        let key = RoomKey::from_scope(&notice.room_scope);
        if self.rooms.get(&key).and_then(|r| r.active_owner()) != Some(sender_peer_id) {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        if notice.target_peer_id != self.config.local_peer_id {
            return;
        }
        self.emit_mutation(
            GameMutation::PlayerHitNoticeReceived {
                room_scope: notice.room_scope,
                notice_event_id: notice.event_id,
                attacker_entity_id: notice.attacker_entity_id,
                raw_damage: notice.raw_damage,
            },
            0x0303,
            outputs,
            stats,
        );
    }

    fn apply_player_hit_confirm(
        &mut self,
        sender_peer_id: u8,
        confirm: PlayerHitConfirm,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        if !self.validate_room_epoch(&confirm.room_scope, stats) {
            return;
        }
        // Only accept once per pending hit notice, and only from the targeted peer (`REG-12`).
        let Some((_scope, expected_peer, _, _)) = self.pending_hit_notices.get(&ev_key(confirm.ref_event_id))
        else {
            stats.drops_duplicate = stats.drops_duplicate.saturating_add(1);
            return;
        };
        if *expected_peer != sender_peer_id {
            stats.drops_auth = stats.drops_auth.saturating_add(1);
            return;
        }
        self.pending_hit_notices.remove(&ev_key(confirm.ref_event_id));
        self.emit_mutation(
            GameMutation::PlayerHitConfirmed {
                room_scope: confirm.room_scope,
                ref_event_id: confirm.ref_event_id,
                outcome: confirm.outcome,
                new_hp: confirm.new_hp,
                dead: confirm.dead,
            },
            0x0304,
            outputs,
            stats,
        );
    }

    fn check_scene_timeouts(&mut self, outputs: &mut Vec<CoreOutput>, stats: &mut CoreStats) {
        let expired = match self.scene {
            ScenePhase::Preparing {
                scene_id,
                started_ms,
                timeout_ms,
            } if self.now_ms.saturating_sub(started_ms) >= u64::from(timeout_ms) => {
                Some((scene_id, 1u8))
            }
            ScenePhase::Ready {
                scene_id,
                started_ms,
                timeout_ms,
            } if self.now_ms.saturating_sub(started_ms) >= u64::from(timeout_ms) => {
                Some((scene_id, 2u8))
            }
            ScenePhase::Active {
                scene_id,
                started_ms,
                timeout_ms,
            } if self.now_ms.saturating_sub(started_ms) >= u64::from(timeout_ms) => {
                Some((scene_id, 3u8))
            }
            ScenePhase::Ending {
                scene_id,
                started_ms,
                timeout_ms,
            } if self.now_ms.saturating_sub(started_ms) >= u64::from(timeout_ms) => {
                Some((scene_id, 4u8))
            }
            _ => None,
        };
        if let Some((scene_id, abort_reason)) = expired {
            self.scene = ScenePhase::Idle;
            let ev = self.next_event_id();
            stats.last_causality_id = scene_id;
            let abort = SceneSafeAbort {
                event_id: ev,
                scene_id,
                abort_reason,
                action: 1, // NativeSafeRelease
            };
            self.broadcast_to_remote_peers(&Message::SceneSafeAbort(abort), outputs, stats);
            self.emit_mutation(
                GameMutation::SceneSafeAborted {
                    scene_id,
                    abort_reason,
                    action: 1,
                },
                0x0507,
                outputs,
                stats,
            );
        }
    }

    fn broadcast_to_remote_peers(
        &self,
        msg: &Message,
        outputs: &mut Vec<CoreOutput>,
        stats: &mut CoreStats,
    ) {
        for (&peer_id, peer) in &self.peers {
            if peer_id != self.config.local_peer_id && peer.connected {
                self.emit_frame(peer_id, msg, outputs, stats);
            }
        }
    }
}

fn message_event_id(msg: &Message) -> Option<EventId> {
    match msg {
        Message::RoomEnterReq(m) => Some(m.event_id),
        Message::RoomLeave(m) => Some(m.event_id),
        Message::EntityManifest(m) => Some(m.event_id),
        Message::EntitySpawn(m) => Some(m.event_id),
        Message::EntityDespawn(m) => Some(m.event_id),
        Message::CombatActionReq(m) => Some(m.event_id),
        Message::CombatOutcomeEvt(m) => Some(m.event_id),
        Message::PlayerHitNotice(m) => Some(m.event_id),
        Message::PlayerHitConfirm(m) => Some(m.event_id),
        Message::RoomClearedEvt(m) => Some(m.event_id),
        Message::ScenePrepare(m) => Some(m.event_id),
        Message::SceneReady(m) => Some(m.event_id),
        Message::SceneStart(m) => Some(m.event_id),
        Message::SceneStep(m) => Some(m.event_id),
        Message::SceneEnd(m) => Some(m.event_id),
        Message::SceneCommit(m) => Some(m.event_id),
        Message::SceneSafeAbort(m) => Some(m.event_id),
        Message::RecruitEvt(m) => Some(m.event_id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use multicult_protocol::Ping;

    fn test_room() -> RoomKey {
        RoomKey {
            session_id: 42,
            run_id: 1,
            floor_index: 1,
            room_x: 0,
            room_y: 1,
        }
    }

    fn host_and_guest() -> (SessionState, SessionState) {
        let mut host = SessionState::new(CoreConfig {
            role: Role::Host,
            session_id: 42,
            local_peer_id: 1,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        let mut guest = SessionState::new(CoreConfig {
            role: Role::Guest,
            session_id: 42,
            local_peer_id: 2,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        // Handshake via Hello -> Welcome
        let mut hello_bytes = Vec::new();
        encode_frame(
            &Message::Hello(Hello {
                protocol_minor: 0,
                feature_caps: SUPPORTED_FEATURE_CAPS,
                mod_build_hash: 0x1234,
                game_version: "1.5.15".to_string(),
            }),
            1,
            &mut hello_bytes,
        )
        .unwrap();
        let (h_out, _) = host.step(
            10,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: hello_bytes,
            }],
        );
        let welcome_bytes = h_out
            .iter()
            .find_map(|o| match o {
                CoreOutput::SendFrame { bytes, .. } => Some(bytes.clone()),
                _ => None,
            })
            .expect("host emits Welcome");
        let (g_out, _) = guest.step(
            10,
            &[CoreInput::TransportFrame {
                sender_peer_id: 1,
                bytes: welcome_bytes,
            }],
        );
        assert!(g_out.iter().any(|o| matches!(
            o,
            CoreOutput::Mutation(GameMutation::HandshakeAccepted {
                assigned_peer_id: 2,
                assigned_incarnation: 1,
                session_id: 42
            })
        )));
        (host, guest)
    }

    fn deliver_frames(
        src_peer: u8,
        outputs: &[CoreOutput],
        dst: &mut SessionState,
        now_ms: u64,
    ) -> (Vec<CoreOutput>, CoreStats) {
        let frames: Vec<CoreInput> = outputs
            .iter()
            .filter_map(|o| match o {
                CoreOutput::SendFrame { bytes, .. } => Some(CoreInput::TransportFrame {
                    sender_peer_id: src_peer,
                    bytes: bytes.clone(),
                }),
                _ => None,
            })
            .collect();
        dst.step(now_ms, &frames)
    }

    #[test]
    fn reg09_first_occupant_keeps_ownership_and_room_gen_preserved() {
        let (mut host, mut guest) = host_and_guest();
        let key = test_room();

        // Guest enters room first -> Guest becomes owner (room_gen=1, owner_epoch=1)
        let (g_out, _) = guest.step(
            100,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        let (h_out, _) = deliver_frames(2, &g_out, &mut host, 110);
        deliver_frames(1, &h_out, &mut guest, 120);

        let r = host.room(&key).unwrap();
        assert_eq!(r.room_gen, 1);
        assert_eq!(r.owner_epoch, 1);
        assert_eq!(r.active_owner(), Some(2));

        // Host enters the SAME room later -> Guest MUST retain ownership & RoomGen stays 1!
        let (h_out2, _) = host.step(
            130,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        deliver_frames(1, &h_out2, &mut guest, 140);

        let r2 = host.room(&key).unwrap();
        assert_eq!(r2.room_gen, 1, "RoomGen must NOT increment on second player join");
        assert_eq!(r2.owner_epoch, 1, "OwnerEpoch must NOT flip merely because Host entered");
        assert_eq!(r2.active_owner(), Some(2), "First valid occupant keeps ownership");
    }

    #[test]
    fn reg01_reg05_combat_idempotency_and_damage_dedup() {
        let (mut host, mut guest) = host_and_guest();
        let key = test_room();

        // Host enters first -> Host owns room
        let (h_out, _) = host.step(
            100,
            &[
                CoreInput::LocalRoomEnter {
                    room_key: key,
                    request_reset: false,
                },
                CoreInput::LocalSeedActors {
                    room_key: key,
                    actors: vec![ActorRecord {
                        entity_id: 1001,
                        archetype_id: 7,
                        hp: 50.0,
                        max_hp: 50.0,
                        flags: 1,
                        pos_x: 0.0,
                        pos_y: 0.0,
                    }],
                },
            ],
        );
        deliver_frames(1, &h_out, &mut guest, 110);

        // Guest sends CombatActionReq for 20 damage
        let (g_out, _) = guest.step(
            120,
            &[CoreInput::LocalCombatAction {
                room_key: key,
                target_entity_id: 1001,
                action_kind: 1,
                flags: 0,
                weapon_id: 3,
                suggested_damage: 20.0,
            }],
        );
        let req_frame = g_out
            .iter()
            .find_map(|o| match o {
                CoreOutput::SendFrame { bytes, .. } => Some(bytes.clone()),
                _ => None,
            })
            .unwrap();

        // Deliver the EXACT same frame TWICE (simulated network duplicate)
        let (_, s1) = host.step(
            130,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: req_frame.clone(),
            }],
        );
        let (_, s2) = host.step(
            135,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: req_frame,
            }],
        );
        assert_eq!(s1.drops_duplicate, 0);
        assert_eq!(s2.drops_duplicate, 1);
        assert_eq!(host.room(&key).unwrap().actors.get(&1001).unwrap().hp, 30.0);
    }

    #[test]
    fn reg10_takeover_snapshot_and_stale_plus_future_epoch_rejection() {
        let (mut host, mut guest) = host_and_guest();
        let key = test_room();

        // Host enters first (epoch 1), seeds actor, Guest joins
        let (h_out, _) = host.step(
            100,
            &[
                CoreInput::LocalRoomEnter {
                    room_key: key,
                    request_reset: false,
                },
                CoreInput::LocalSeedActors {
                    room_key: key,
                    actors: vec![ActorRecord {
                        entity_id: 2001,
                        archetype_id: 9,
                        hp: 40.0,
                        max_hp: 40.0,
                        flags: 1,
                        pos_x: 1.0,
                        pos_y: 2.0,
                    }],
                },
            ],
        );
        deliver_frames(1, &h_out, &mut guest, 105);
        let (g_enter, _) = guest.step(
            110,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        let (h_assign, _) = deliver_frames(2, &g_enter, &mut host, 115);
        deliver_frames(1, &h_assign, &mut guest, 120);

        // Host leaves -> room enters SuspendedAwaitingResync (epoch 2) and sends RoomTakeoverSnapshot to Guest
        let (h_leave, _) = host.step(150, &[CoreInput::LocalRoomLeave { room_key: key }]);
        assert!(matches!(
            host.room(&key).unwrap().authority,
            RoomAuthorityState::SuspendedAwaitingResync {
                pending_owner: 2,
                ..
            }
        ));

        // Guest receives Assign + TakeoverSnapshot, installs committed actor (hp=40), sends RoomOwnerAck,
        // but MUST remain SuspendedAwaitingResync (cannot commit!) until Host sends RoomOwnerActivate!
        let (g_ack, _) = deliver_frames(1, &h_leave, &mut guest, 160);
        assert_eq!(guest.room(&key).unwrap().active_owner(), None, "must not activate before RoomOwnerActivate");
        assert_eq!(guest.room(&key).unwrap().actors.get(&2001).unwrap().hp, 40.0);

        // Attempting to commit combat before Host RoomOwnerActivate must NOT mutate HP
        let (_pre_out, _) = guest.step(
            165,
            &[CoreInput::LocalCombatAction {
                room_key: key,
                target_entity_id: 2001,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 10.0,
            }],
        );
        assert_eq!(guest.room(&key).unwrap().actors.get(&2001).unwrap().hp, 40.0);

        // Incorrect-commit RoomOwnerActivate must be rejected with drops_auth
        let mut bad_act = Vec::new();
        encode_frame(
            &Message::RoomOwnerActivate(RoomOwnerActivate {
                room_scope: key.to_scope(1, 2),
                active_owner_peer_id: 2,
                committed_snapshot_seq: 9999,
            }),
            1,
            &mut bad_act,
        )
        .unwrap();
        let (_, bad_st) = guest.step(
            168,
            &[CoreInput::TransportFrame {
                sender_peer_id: 1,
                bytes: bad_act,
            }],
        );
        assert_eq!(bad_st.drops_auth, 1);
        assert_eq!(guest.room(&key).unwrap().active_owner(), None);

        // Host receives RoomOwnerAck -> activates locally & broadcasts RoomOwnerActivate (0x0106)
        let (h_act_out, h_ack_stats) = deliver_frames(2, &g_ack, &mut host, 175);
        assert_eq!(host.room(&key).unwrap().active_owner(), Some(2));
        assert_eq!(h_ack_stats.last_resync_latency_us, 25_000);

        // Guest receives Host RoomOwnerActivate -> NOW active_owner == Some(2)!
        deliver_frames(1, &h_act_out, &mut guest, 178);
        assert_eq!(guest.room(&key).unwrap().active_owner(), Some(2));

        // Stale epoch (1) AND unknown future epoch (99) must BOTH be rejected
        let mut stale = Vec::new();
        encode_frame(
            &Message::CombatActionReq(CombatActionReq {
                event_id: EventId {
                    peer_id: 1,
                    incarnation: 1,
                    event_seq: 901,
                },
                room_scope: key.to_scope(1, 1),
                target_entity_id: 2001,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 10.0,
            }),
            1,
            &mut stale,
        )
        .unwrap();
        let mut future = Vec::new();
        encode_frame(
            &Message::CombatActionReq(CombatActionReq {
                event_id: EventId {
                    peer_id: 1,
                    incarnation: 1,
                    event_seq: 902,
                },
                room_scope: key.to_scope(1, 99),
                target_entity_id: 2001,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 10.0,
            }),
            1,
            &mut future,
        )
        .unwrap();
        let (_, st) = guest.step(
            180,
            &[
                CoreInput::TransportFrame {
                    sender_peer_id: 1,
                    bytes: stale,
                },
                CoreInput::TransportFrame {
                    sender_peer_id: 1,
                    bytes: future,
                },
            ],
        );
        assert_eq!(st.drops_stale_epoch, 1);
        assert_eq!(st.drops_future_epoch, 1);
        assert_eq!(guest.room(&key).unwrap().actors.get(&2001).unwrap().hp, 40.0);
    }

    #[test]
    fn reg11_reconnect_incarnation_fences_old_frames_and_spoofed_sender() {
        let (mut host, _guest) = host_and_guest();

        // Guest reconnects with RejoinRequest -> Host mints incarnation 2
        let mut rejoin = Vec::new();
        encode_frame(
            &Message::RejoinRequest(RejoinRequest {
                session_id: 42,
                last_peer_id: 2,
                last_incarnation: 1,
                last_seen_commit_seq: 0,
            }),
            1,
            &mut rejoin,
        )
        .unwrap();
        let (_, _) = host.step(
            200,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: rejoin,
            }],
        );
        assert_eq!(host.peer_incarnation(2), Some(2));

        // Old incarnation (1) frame MUST be rejected with drops_auth
        let mut old_ping = Vec::new();
        encode_frame(
            &Message::Ping(Ping {
                ping_seq: 1,
                sender_time_ms: 210,
            }),
            1,
            &mut old_ping,
        )
        .unwrap();
        let (_, st) = host.step(
            220,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: old_ping,
            }],
        );
        assert_eq!(st.drops_auth, 1);
    }

    #[test]
    fn reg02_scene_timeout_emits_safe_abort_and_shadow_mode_is_passive() {
        let mut host = SessionState::new(CoreConfig {
            role: Role::Host,
            mode: SessionMode::Active,
            scene_prepare_timeout_ms: 10_000,
            ..CoreConfig::default()
        });
        host.step(
            1_000,
            &[CoreInput::LocalScenePrepare {
                scene_id: 77,
                scene_kind: 1,
                allow_freeze: true,
                timeout_override_ms: 0,
            }],
        );
        assert!(matches!(host.scene_phase(), ScenePhase::Preparing { .. }));

        // Advance to 11_000 ms -> SafeAbort fires deterministically
        let (outs, _) = host.step(11_000, &[]);
        assert_eq!(host.scene_phase(), ScenePhase::Idle);
        assert!(outs.iter().any(|o| matches!(
            o,
            CoreOutput::Mutation(GameMutation::SceneSafeAborted { scene_id: 77, .. })
        )));

        // Shadow mode emits zero SendFrame and zero GameMutation
        let mut shadow = SessionState::new(CoreConfig {
            role: Role::Host,
            mode: SessionMode::Shadow,
            session_id: 42,
            ..CoreConfig::default()
        });
        let (s_outs, _) = shadow.step(
            500,
            &[CoreInput::LocalRoomEnter {
                room_key: test_room(),
                request_reset: false,
            }],
        );
        assert!(!s_outs.iter().any(|o| matches!(
            o,
            CoreOutput::SendFrame { .. } | CoreOutput::Mutation(_)
        )));
        assert!(s_outs
            .iter()
            .any(|o| matches!(o, CoreOutput::ShadowDiff { .. })));
    }

    #[test]
    fn reg12_player_hit_notice_and_idempotent_confirm() {
        let (mut host, mut guest) = host_and_guest();
        let key = test_room();
        let (h_out, _) = host.step(
            100,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        deliver_frames(1, &h_out, &mut guest, 110);

        let (notice_out, _) = host.step(
            120,
            &[CoreInput::LocalPlayerHitNotice {
                room_key: key,
                target_peer_id: 2,
                attacker_entity_id: 500,
                raw_damage: 1.0,
            }],
        );
        let (g_out, _) = deliver_frames(1, &notice_out, &mut guest, 130);
        let (scope, notice_ev) = g_out
            .iter()
            .find_map(|o| match o {
                CoreOutput::Mutation(GameMutation::PlayerHitNoticeReceived {
                    room_scope,
                    notice_event_id,
                    ..
                }) => Some((*room_scope, *notice_event_id)),
                _ => None,
            })
            .expect("guest receives PlayerHitNotice");

        // Guest dodged via local i-frames (outcome = 2: IFrameDodged)
        let (c_out, _) = guest.step(
            140,
            &[CoreInput::LocalPlayerHitConfirm {
                room_scope: scope,
                ref_event_id: notice_ev,
                outcome: 2,
                new_hp: 6.0,
                dead: false,
            }],
        );
        let (h_conf, s1) = deliver_frames(2, &c_out, &mut host, 150);
        assert_eq!(s1.drops_duplicate, 0);
        assert!(h_conf.iter().any(|o| matches!(
            o,
            CoreOutput::Mutation(GameMutation::PlayerHitConfirmed { outcome: 2, .. })
        )));
    }

    #[test]
    fn sec13_lost_ack_committed_damage_across_transfer_zero_double_injury() {
        let (mut host, mut guest) = host_and_guest();
        let key = test_room();

        // Host enters first (epoch 1), seeds enemy with 50 HP, Guest joins
        let (h_out, _) = host.step(
            100,
            &[
                CoreInput::LocalRoomEnter {
                    room_key: key,
                    request_reset: false,
                },
                CoreInput::LocalSeedActors {
                    room_key: key,
                    actors: vec![ActorRecord {
                        entity_id: 3001,
                        archetype_id: 12,
                        hp: 50.0,
                        max_hp: 50.0,
                        flags: 1,
                        pos_x: 0.0,
                        pos_y: 0.0,
                    }],
                },
            ],
        );
        deliver_frames(1, &h_out, &mut guest, 105);
        let (g_enter, _) = guest.step(
            110,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        let (h_assign, _) = deliver_frames(2, &g_enter, &mut host, 115);
        deliver_frames(1, &h_assign, &mut guest, 120);

        // Guest sends CombatActionReq (20 dmg) under epoch 1.
        // Host commits it (HP -> 30.0), but the CombatOutcomeEvt ack is DROPPED in flight!
        let (g_atk, _) = guest.step(
            130,
            &[CoreInput::LocalCombatAction {
                room_key: key,
                target_entity_id: 3001,
                action_kind: 1,
                flags: 0,
                weapon_id: 2,
                suggested_damage: 20.0,
            }],
        );
        let (_lost_outcome, _) = deliver_frames(2, &g_atk, &mut host, 135);
        assert_eq!(host.room(&key).unwrap().actors.get(&3001).unwrap().hp, 30.0);

        // Now Host leaves -> transfer to Guest with committed snapshot (HP = 30.0, epoch = 2).
        let (h_leave, _) = host.step(150, &[CoreInput::LocalRoomLeave { room_key: key }]);

        // Spoofed non-Host RoomTakeoverSnapshot must be rejected (drops_auth == 1)
        let mut spoof_snap = Vec::new();
        encode_frame(
            &Message::RoomTakeoverSnapshot(RoomTakeoverSnapshot {
                room_scope: key.to_scope(1, 2),
                snapshot_commit_seq: 99,
                room_cleared: true,
                actors: Vec::new(),
            }),
            2,
            &mut spoof_snap,
        )
        .unwrap();
        let (_, spoof_st) = guest.step(
            155,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: spoof_snap,
            }],
        );
        assert_eq!(spoof_st.drops_auth, 1);

        // Guest receives Host Assign + TakeoverSnapshot and sends RoomOwnerAck,
        // but MUST NOT commit damage before Host RoomOwnerActivate!
        let (g_ack, _) = deliver_frames(1, &h_leave, &mut guest, 160);
        assert_eq!(guest.room(&key).unwrap().active_owner(), None);
        let (_, _) = guest.step(
            162,
            &[CoreInput::LocalCombatAction {
                room_key: key,
                target_entity_id: 3001,
                action_kind: 1,
                flags: 0,
                weapon_id: 1,
                suggested_damage: 15.0,
            }],
        );
        assert_eq!(guest.room(&key).unwrap().actors.get(&3001).unwrap().hp, 30.0);

        // Host validates Ack + snapshot state and broadcasts RoomOwnerActivate -> Guest becomes Active.
        let (h_act, _) = deliver_frames(2, &g_ack, &mut host, 165);
        deliver_frames(1, &h_act, &mut guest, 168);
        assert_eq!(guest.room(&key).unwrap().active_owner(), Some(2));

        // Guest reconciles canonical HP = 30.0 from committed snapshot.
        assert_eq!(guest.room(&key).unwrap().actors.get(&3001).unwrap().hp, 30.0);

        // Late/retransmitted old-epoch (epoch 1) CombatActionReq MUST be discarded (stale epoch) -> ZERO double injury!
        let (_, st_late) = deliver_frames(2, &g_atk, &mut guest, 170);
        assert_eq!(st_late.drops_stale_epoch, 1);
        assert_eq!(guest.room(&key).unwrap().actors.get(&3001).unwrap().hp, 30.0);
    }
    #[test]
    fn faye_1750_adversarial_assign_snapshot_ack_activate_guards() {
        let (mut host, mut guest) = host_and_guest();
        let key = RoomKey {
            session_id: 42,
            run_id: 1,
            floor_index: 1,
            room_x: 0,
            room_y: 1,
        };
        let (h_enter, _) = host.step(
            100,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        deliver_frames(1, &h_enter, &mut guest, 105);
        let (g_enter, _) = guest.step(
            110,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );
        let (h_ack_enter, _) = deliver_frames(2, &g_enter, &mut host, 115);
        deliver_frames(1, &h_ack_enter, &mut guest, 118);

        // Non-Host RoomOwnerAssign must be rejected with drops_auth
        let mut spoof_assign = Vec::new();
        encode_frame(
            &Message::RoomOwnerAssign(RoomOwnerAssign {
                room_scope: key.to_scope(1, 2),
                owner_peer_id: 2,
                state_available: true,
                prev_epoch: 1,
                causality_transition_id: 77,
            }),
            2,
            &mut spoof_assign,
        )
        .unwrap();
        let (_, st) = guest.step(
            120,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: spoof_assign,
            }],
        );
        assert_eq!(st.drops_auth, 1);

        // Host leaves -> produces Assign (epoch 2) and TakeoverSnapshot (epoch 2)
        let (h_leave, _) = host.step(130, &[CoreInput::LocalRoomLeave { room_key: key }]);
        let mut assign_only = Vec::new();
        let mut snap_only = Vec::new();
        for o in &h_leave {
            if let CoreOutput::SendFrame { bytes, .. } = o {
                let (hdr, msg) = multicult_protocol::decode_frame(bytes).unwrap();
                let _ = hdr;
                match msg {
                    Message::RoomOwnerAssign(_) => assign_only.push(o.clone()),
                    Message::RoomTakeoverSnapshot(_) => snap_only.push(o.clone()),
                    _ => {}
                }
            }
        }
        // Deliver Assign ONLY (no snapshot yet!)
        deliver_frames(1, &assign_only, &mut guest, 135);
        assert_eq!(guest.room(&key).unwrap().active_owner(), None);

        // Premature RoomOwnerActivate BEFORE snapshot must be rejected even if commit_seq == 0 matches!
        let mut early_act = Vec::new();
        encode_frame(
            &Message::RoomOwnerActivate(RoomOwnerActivate {
                room_scope: key.to_scope(1, 2),
                active_owner_peer_id: 2,
                committed_snapshot_seq: 0,
            }),
            1,
            &mut early_act,
        )
        .unwrap();
        let (_, early_st) = guest.step(
            136,
            &[CoreInput::TransportFrame {
                sender_peer_id: 1,
                bytes: early_act,
            }],
        );
        assert_eq!(early_st.drops_auth, 1);
        assert_eq!(guest.room(&key).unwrap().active_owner(), None);

        // Wrong room_gen TakeoverSnapshot must be rejected without mutating state
        let mut bad_gen_snap = Vec::new();
        encode_frame(
            &Message::RoomTakeoverSnapshot(RoomTakeoverSnapshot {
                room_scope: key.to_scope(99, 2),
                snapshot_commit_seq: 0,
                room_cleared: true,
                actors: Vec::new(),
            }),
            1,
            &mut bad_gen_snap,
        )
        .unwrap();
        let (_, bg_st) = guest.step(
            137,
            &[CoreInput::TransportFrame {
                sender_peer_id: 1,
                bytes: bad_gen_snap,
            }],
        );
        assert_eq!(bg_st.drops_stale_epoch, 1);
        assert!(!guest.room(&key).unwrap().room_cleared);

        // Wrong room_gen RoomOwnerAck on Host must be rejected
        let mut bad_gen_ack = Vec::new();
        encode_frame(
            &Message::RoomOwnerAck(RoomOwnerAck {
                room_scope: key.to_scope(99, 2),
                snapshot_commit_seq: 0,
            }),
            1,
            &mut bad_gen_ack,
        )
        .unwrap();
        let (_, bga_st) = host.step(
            138,
            &[CoreInput::TransportFrame {
                sender_peer_id: 2,
                bytes: bad_gen_ack,
            }],
        );
        assert_eq!(bga_st.drops_stale_epoch, 1);
        assert_eq!(host.room(&key).unwrap().active_owner(), None);

        // Now complete normal snapshot -> ack -> activate
        let (g_ack, _) = deliver_frames(1, &snap_only, &mut guest, 140);
        let (h_act, _) = deliver_frames(2, &g_ack, &mut host, 145);
        deliver_frames(1, &h_act, &mut guest, 148);
        assert_eq!(guest.room(&key).unwrap().active_owner(), Some(2));

        // Duplicate same-epoch RoomOwnerAssign (state_available=false) MUST NOT regress Active state!
        let (_, dup_st) = deliver_frames(1, &assign_only, &mut guest, 150);
        assert_eq!(dup_st.drops_duplicate, 1);
        assert_eq!(guest.room(&key).unwrap().active_owner(), Some(2));
    }

    #[test]
    fn m2_shadow_observation_tracks_divergences_unknowns_and_zero_side_effects() {
        let mut shadow = SessionState::new(CoreConfig {
            role: Role::Host,
            mode: SessionMode::Shadow,
            session_id: 42,
            local_peer_id: 1,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        let key = RoomKey {
            session_id: 42,
            run_id: 1,
            floor_index: 1,
            room_x: 2,
            room_y: 3,
        };
        let (o1, _) = shadow.step(
            100,
            &[
                CoreInput::LocalRoomEnter {
                    room_key: key,
                    request_reset: false,
                },
                CoreInput::LocalSeedActors {
                    room_key: key,
                    actors: vec![ActorRecord {
                        entity_id: 7001,
                        archetype_id: 10,
                        hp: 100.0,
                        max_hp: 100.0,
                        flags: 0,
                        pos_x: 0.0,
                        pos_y: 0.0,
                    }],
                },
            ],
        );
        assert!(
            o1.iter().all(|o| matches!(o, CoreOutput::ShadowDiff { .. })),
            "Shadow mode must never emit SendFrame or GameMutation"
        );

        let (o_match, _) = shadow.step(
            110,
            &[CoreInput::ShadowObservation(ShadowObservation::ActorObserved {
                room_key: key,
                entity_id: 7001,
                observed_hp: 100.0,
                observed_alive: true,
                identity_known: true,
                causality_id: 101,
            })],
        );
        assert!(o_match.is_empty());

        let (o_diffs, _) = shadow.step(
            120,
            &[
                CoreInput::ShadowObservation(ShadowObservation::ActorObserved {
                    room_key: key,
                    entity_id: 7001,
                    observed_hp: 65.0,
                    observed_alive: true,
                    identity_known: true,
                    causality_id: 102,
                }),
                CoreInput::ShadowObservation(ShadowObservation::ActorObserved {
                    room_key: key,
                    entity_id: 9999,
                    observed_hp: 50.0,
                    observed_alive: true,
                    identity_known: true,
                    causality_id: 103,
                }),
                CoreInput::ShadowObservation(ShadowObservation::UnknownLegacyEvent {
                    legacy_kind: 0x0042,
                    causality_id: 104,
                }),
                CoreInput::ShadowObservation(ShadowObservation::SceneObserved {
                    scene_id: 55,
                    observed_active: true,
                    elapsed_ms: 90_000,
                    causality_id: 105,
                }),
                CoreInput::ShadowObservation(ShadowObservation::ClockObserved {
                    day_number: 1,
                    day_time_ms: 0,
                    source_peer_id: 2,
                    causality_id: 106,
                }),
                CoreInput::ShadowObservation(ShadowObservation::DamageObserved {
                    room_key: key,
                    entity_id: 7001,
                    delta_hp: f32::NAN,
                    post_hp: 50.0,
                    source_peer_id: 2,
                    causality_id: 107,
                }),
            ],
        );
        assert_eq!(o_diffs.len(), 6);
        assert!(o_diffs.iter().all(|o| matches!(o, CoreOutput::ShadowDiff { .. })));
        let c = shadow.shadow_counters();
        assert_eq!(c.observations_total, 7);
        assert_eq!(c.diffs_emitted, 6);
        assert_eq!(c.hp_diffs, 1);
        assert_eq!(c.missing_actor_diffs, 1);
        assert_eq!(c.unknowns_total, 1);
        assert_eq!(c.scene_diffs, 1);
        assert_eq!(c.clock_diffs, 1);
        assert_eq!(c.malformed_diffs, 1);
    }

    #[test]
    fn m2_shadow_mode_malicious_inputs_never_emit_outbound_or_mutation() {
        let mut shadow = SessionState::new(CoreConfig {
            role: Role::Host,
            mode: SessionMode::Shadow,
            session_id: 42,
            local_peer_id: 1,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        let (outs, stats) = shadow.step(
            500,
            &[
                CoreInput::TransportFrame {
                    sender_peer_id: 2,
                    bytes: vec![0xDE, 0xAD, 0xBE, 0xEF],
                },
                CoreInput::TransportFrame {
                    sender_peer_id: 2,
                    bytes: vec![0u8; 70_000],
                },
                CoreInput::LocalCultClockUpdate {
                    day_number: 5,
                    day_time_ms: 1000,
                    season_id: 0,
                    phase: 1,
                    pause_reason: 0,
                    sermon_reset_day: 5,
                },
            ],
        );
        assert!(stats.drops_decode >= 2);
        assert!(
            outs.iter().all(|o| matches!(o, CoreOutput::ShadowDiff { .. })),
            "Shadow mode emitted non-ShadowDiff output on malicious/local inputs"
        );
    }

    #[test]
    fn m2_shadow_ingests_legacy_v094_relay_payloads_with_zero_side_effects() {
        let mut shadow = SessionState::new(CoreConfig {
            role: Role::Host,
            mode: SessionMode::Shadow,
            session_id: 42,
            local_peer_id: 1,
            connection_incarnation: 1,
            ..CoreConfig::default()
        });
        let key = RoomKey {
            session_id: 42,
            run_id: 1,
            floor_index: 1,
            room_x: 2,
            room_y: 3,
        };
        shadow.step(
            100,
            &[CoreInput::LocalRoomEnter {
                room_key: key,
                request_reset: false,
            }],
        );

        // Raw CoopSync.Kind::Place (3): [kind=3][7-bit len=17]["Dungeon1#1.1.0@2,3"][owns=1]
        let place_str = b"Dungeon1#1.1.0@2,3";
        let mut place_payload = Vec::new();
        place_payload.push(3u8);
        place_payload.push(place_str.len() as u8);
        place_payload.extend_from_slice(place_str);
        place_payload.push(1u8); // Guest peer 2 claims owner while Host peer 1 is active owner!

        // Raw CoopSync.Kind::Hello (17): [kind=17][version=1]
        let hello_payload = vec![17u8, 1u8];

        // Truly unsupported legacy kind 55 (outside Slice 1 & Slice 2)
        let unsupported_payload = vec![55u8, 0, 1, 2];

        let (outs, stats) = shadow.step(
            200,
            &[
                CoreInput::TransportFrame {
                    sender_peer_id: 2,
                    bytes: place_payload,
                },
                CoreInput::TransportFrame {
                    sender_peer_id: 2,
                    bytes: hello_payload,
                },
                CoreInput::TransportFrame {
                    sender_peer_id: 2,
                    bytes: unsupported_payload,
                },
            ],
        );
        assert_eq!(stats.drops_decode, 0);
        assert!(
            outs.iter().all(|o| matches!(o, CoreOutput::ShadowDiff { .. })),
            "Legacy shadow replay must never emit SendFrame or GameMutation"
        );
        let c = shadow.shadow_counters();
        assert_eq!(c.observations_total, 3);
        assert_eq!(c.owner_diffs, 1);
        assert_eq!(c.unknowns_total, 2); // Place (missing room_gen/epoch) + Unsupported kind 55
    }


    #[test]
    fn tv_shadow_legacy_slice2_scenes_clock_recruit_diffs() {
        let cfg = CoreConfig { session_id: 0x511C_E200, mode: SessionMode::Shadow, ..CoreConfig::default() };
        let mut s = SessionState::new(cfg);

        // 1) Dialog(10) Line while Idle -> SCENE_MISMATCH_OR_STALL
        let mut dialog_line = vec![10u8, 1u8];
        for field in ["Base", "TermN", "Lamb", "TermL", "Hello!"] {
            dialog_line.push(field.len() as u8);
            dialog_line.extend_from_slice(field.as_bytes());
        }
        // 2) SceneStep(42) Line while Idle -> SCENE_MISMATCH_OR_STALL
        let mut scene_step = vec![42u8, 1u8, 4u8];
        scene_step.extend_from_slice(b"Base");
        scene_step.extend_from_slice(&1i32.to_le_bytes());
        scene_step.extend_from_slice(&2i32.to_le_bytes());
        // 3) ScenePull(44) while Idle -> SCENE_MISMATCH_OR_STALL
        let mut scene_pull = vec![44u8, 4u8];
        scene_pull.extend_from_slice(b"Base");
        scene_pull.extend_from_slice(&1.5f32.to_le_bytes());
        scene_pull.extend_from_slice(&(-2.5f32).to_le_bytes());
        // 4) SceneState(45) SceneOn while Idle -> SCENE_MISMATCH_OR_STALL
        let mut scene_state = vec![45u8, 1u8, 4u8];
        scene_state.extend_from_slice(b"Cult");
        scene_state.extend_from_slice(&0i32.to_le_bytes());
        // 5) SceneHold(51) holding=true while Idle -> SCENE_MISMATCH_OR_STALL
        let mut scene_hold = vec![51u8, 4u8];
        scene_hold.extend_from_slice(b"Base");
        scene_hold.push(1u8);
        // 6) CultTime(28) from guest peer 2 -> CLOCK_DIVERGENCE
        let mut cult_time_guest = vec![28u8];
        cult_time_guest.extend_from_slice(&5i32.to_le_bytes());
        cult_time_guest.extend_from_slice(&1i32.to_le_bytes());
        cult_time_guest.extend_from_slice(&12.5f32.to_le_bytes());
        // 7) Recruit(43) from guest peer 2 -> UNKNOWN_IDENTITY + OWNER_DIVERGENCE
        let mut recruit_guest = vec![43u8, 2u8];
        recruit_guest.extend_from_slice(&42i32.to_le_bytes());
        // 8) Truncated CultTime(28) -> MALFORMED_OR_STALE
        let bad_cult_time = vec![28u8, 1u8, 0u8];

        let (out, _stats) = s.step(
            1000,
            &[
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: dialog_line },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: scene_step },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: scene_pull },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: scene_state },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: scene_hold },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: cult_time_guest },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: recruit_guest },
                CoreInput::TransportFrame { sender_peer_id: 2, bytes: bad_cult_time },
            ],
        );

        assert!(
            out.iter().all(|o| matches!(o, CoreOutput::ShadowDiff { .. })),
            "Shadow mode must never emit SendFrame or Mutation"
        );
        let c = s.shadow_counters();
        assert_eq!(c.scene_diffs, 5, "all 5 scene kinds must flag idle mismatch");
        assert_eq!(c.clock_diffs, 1, "guest CultTime must flag CLOCK_DIVERGENCE");
        assert_eq!(c.unknowns_total, 1, "Recruit lacks canonical EntityId/EventId");
        assert_eq!(c.owner_diffs, 1, "guest Recruit must flag OWNER_DIVERGENCE");
        assert_eq!(c.malformed_diffs, 1, "truncated CultTime must flag MALFORMED_OR_STALE");
    }
}
