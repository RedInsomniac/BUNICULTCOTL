//! MC-018 / MC-013 Phase 2: Pure deterministic 3-lane priority packet router
//! (with latest-wins snapshot coalescing) and negotiated additive combat +
//! pooled-safe actor-manifest arbiter.
//!
//! Zero threads, I/O, wall-clock calls, Unity, or Steam dependencies.
//! All time progression is driven explicitly by caller-supplied monotonic `now_ms: u64`.
//! Follows `docs/MC-013-next-damage-protocol.md` §§1–5.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use multicult_protocol::{
    ATTACK_FLAGS_VALID_MASK, ATTACK_FLAG_FORCE_KILL, COMMIT_FLAG_LOOT_AUTHORITY,
    COMMIT_FLAG_NATIVE_DEATH, COMMIT_FLAG_PHASE_ADVANCED, CombatCommitV2, CombatIntentAck,
    CombatIntentAckStatus, CombatIntentV2, MAX_ATTACK_TYPE_VALUE, RoutingLane,
};

/// Hard capacity bounds for the 4-lane priority router.
pub const MAX_CRITICAL_QUEUE: usize = 256;
pub const MAX_COMBAT_QUEUE: usize = 512;
pub const MAX_RELIABLE_QUEUE: usize = 512;
pub const MAX_SNAPSHOT_KEYS: usize = 256;

/// Selective ACK / out-of-order replay window size per `(sender_nonce, actor_guid)`.
pub const INTENT_REPLAY_WINDOW: u64 = 64;

/// Maximum per-actor intent windows retained per room.
pub const MAX_TRACKED_ACTORS: usize = 128;

/// Dynamic native 1.5.26.1058 Health combat state flags tracked per actor.
pub const ACTOR_FLAG_SHIELDED: u32 = 1 << 0;
pub const ACTOR_FLAG_CHARMED: u32 = 1 << 1;
pub const ACTOR_FLAG_DORMANT: u32 = 1 << 2;
pub const ACTOR_FLAG_INVINCIBLE: u32 = 1 << 3;
pub const ACTOR_FLAG_PROTECTED: u32 = 1 << 4;

// ============================================================================
// Part 1: 3-Lane Priority Packet Router + Latest-Wins Snapshot Coalescing
// ============================================================================

/// Traffic priority lane matching `MCP2` reliability/priority classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrafficLane {
    /// Lane 0: room/owner handoff, instant ENTITY_MANIFEST / ENTITY_SPAWN, scene/travel locks.
    CriticalControl = 0,
    /// Lane 1: additive combat hit intents, selective ACKs, authoritative HP/phase commits, deaths.
    CombatReliable = 1,
    /// Lane 2: general reliable events (cult sync, pickups, world/quest events).
    ReliableEvent = 2,
    /// Lane 3: replaceable movement / pose / animation snapshots (latest-wins per key).
    SnapshotStream = 3,
}

impl From<RoutingLane> for TrafficLane {
    fn from(lane: RoutingLane) -> Self {
        match lane {
            RoutingLane::CriticalControl => TrafficLane::CriticalControl,
            RoutingLane::CombatReliable => TrafficLane::CombatReliable,
            RoutingLane::GeneralReliable => TrafficLane::ReliableEvent,
            RoutingLane::CoalescedSnapshot => TrafficLane::SnapshotStream,
        }
    }
}

/// Outbound/inbound packet queued in `PriorityPacketRouter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedPacket {
    pub lane: TrafficLane,
    /// For `SnapshotStream`, packets with the same `coalesce_key` replace older queued payloads.
    pub coalesce_key: u64,
    pub seq: u64,
    pub enqueued_ms: u64,
    pub payload: Vec<u8>,
}

/// Result of `enqueue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueStatus {
    Queued,
    CoalescedInPlace,
    DroppedOverflow,
}

/// Measurable telemetry counters for before/after QA benchmarking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RouterStats {
    pub enqueued_critical: u64,
    pub enqueued_combat: u64,
    pub enqueued_reliable: u64,
    pub enqueued_snapshot: u64,
    pub drained_critical: u64,
    pub drained_combat: u64,
    pub drained_reliable: u64,
    pub drained_snapshot: u64,
    pub coalesced_snapshots: u64,
    pub dropped_critical: u64,
    pub dropped_combat: u64,
    pub dropped_reliable: u64,
    pub dropped_snapshot: u64,
    pub high_water_packets: usize,
    pub high_water_bytes: usize,
}

/// Deterministic 3-lane priority router that prevents movement/pose snapshot bursts
/// from head-of-line blocking enemy registration manifests or combat hits.
#[derive(Debug, Clone, Default)]
pub struct PriorityPacketRouter {
    critical: VecDeque<RoutedPacket>,
    combat: VecDeque<RoutedPacket>,
    reliable: VecDeque<RoutedPacket>,
    /// FIFO order of distinct snapshot keys + latest payload map.
    snapshot_order: VecDeque<u64>,
    snapshots: BTreeMap<u64, RoutedPacket>,
    queued_bytes: usize,
    stats: RouterStats,
}

impl PriorityPacketRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> RouterStats {
        self.stats
    }

    pub fn len(&self) -> usize {
        self.critical.len() + self.combat.len() + self.reliable.len() + self.snapshots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    /// Enqueue a packet into its priority lane.
    /// `SnapshotStream` packets with an already-queued `coalesce_key` replace the stale
    /// payload in place without growing the queue.
    pub fn enqueue(&mut self, pkt: RoutedPacket) -> EnqueueStatus {
        let sz = pkt.payload.len();
        let status = match pkt.lane {
            TrafficLane::CriticalControl => {
                if self.critical.len() >= MAX_CRITICAL_QUEUE {
                    self.stats.dropped_critical += 1;
                    return EnqueueStatus::DroppedOverflow;
                }
                self.stats.enqueued_critical += 1;
                self.queued_bytes += sz;
                self.critical.push_back(pkt);
                EnqueueStatus::Queued
            }
            TrafficLane::CombatReliable => {
                if self.combat.len() >= MAX_COMBAT_QUEUE {
                    self.stats.dropped_combat += 1;
                    return EnqueueStatus::DroppedOverflow;
                }
                self.stats.enqueued_combat += 1;
                self.queued_bytes += sz;
                self.combat.push_back(pkt);
                EnqueueStatus::Queued
            }
            TrafficLane::ReliableEvent => {
                if self.reliable.len() >= MAX_RELIABLE_QUEUE {
                    self.stats.dropped_reliable += 1;
                    return EnqueueStatus::DroppedOverflow;
                }
                self.stats.enqueued_reliable += 1;
                self.queued_bytes += sz;
                self.reliable.push_back(pkt);
                EnqueueStatus::Queued
            }
            TrafficLane::SnapshotStream => {
                if let Some(existing) = self.snapshots.get_mut(&pkt.coalesce_key) {
                    self.queued_bytes = self.queued_bytes.saturating_sub(existing.payload.len());
                    self.queued_bytes += sz;
                    *existing = pkt;
                    self.stats.enqueued_snapshot += 1;
                    self.stats.coalesced_snapshots += 1;
                    EnqueueStatus::CoalescedInPlace
                } else {
                    if self.snapshots.len() >= MAX_SNAPSHOT_KEYS {
                        self.stats.dropped_snapshot += 1;
                        return EnqueueStatus::DroppedOverflow;
                    }
                    self.stats.enqueued_snapshot += 1;
                    self.queued_bytes += sz;
                    let key = pkt.coalesce_key;
                    self.snapshot_order.push_back(key);
                    self.snapshots.insert(key, pkt);
                    EnqueueStatus::Queued
                }
            }
        };

        let cur_len = self.len();
        if cur_len > self.stats.high_water_packets {
            self.stats.high_water_packets = cur_len;
        }
        if self.queued_bytes > self.stats.high_water_bytes {
            self.stats.high_water_bytes = self.queued_bytes;
        }
        status
    }

    /// Drain up to `max_packets` and `max_bytes` in strict priority order:
    /// `CriticalControl` -> `ReliableEvent` -> `SnapshotStream`.
    /// Always admits at least one packet if `max_packets > 0` and any queue is non-empty
    /// (so an oversized critical packet cannot starve the drain loop).
    pub fn drain_batch(&mut self, max_packets: usize, max_bytes: usize) -> Vec<RoutedPacket> {
        let mut out = Vec::new();
        if max_packets == 0 {
            return out;
        }
        let mut used_bytes = 0usize;

        while out.len() < max_packets {
            let next_sz = if let Some(p) = self.critical.front() {
                Some((TrafficLane::CriticalControl, p.payload.len()))
            } else if let Some(p) = self.combat.front() {
                Some((TrafficLane::CombatReliable, p.payload.len()))
            } else if let Some(p) = self.reliable.front() {
                Some((TrafficLane::ReliableEvent, p.payload.len()))
            } else if let Some(k) = self.snapshot_order.front() {
                self.snapshots
                    .get(k)
                    .map(|p| (TrafficLane::SnapshotStream, p.payload.len()))
            } else {
                None
            };

            let Some((lane, sz)) = next_sz else {
                break;
            };

            if !out.is_empty() && used_bytes.saturating_add(sz) > max_bytes {
                break;
            }

            let pkt = match lane {
                TrafficLane::CriticalControl => {
                    self.stats.drained_critical += 1;
                    self.critical.pop_front().expect("checked front")
                }
                TrafficLane::CombatReliable => {
                    self.stats.drained_combat += 1;
                    self.combat.pop_front().expect("checked front")
                }
                TrafficLane::ReliableEvent => {
                    self.stats.drained_reliable += 1;
                    self.reliable.pop_front().expect("checked front")
                }
                TrafficLane::SnapshotStream => {
                    self.stats.drained_snapshot += 1;
                    let key = self.snapshot_order.pop_front().expect("checked front");
                    self.snapshots.remove(&key).expect("snapshot key present")
                }
            };

            self.queued_bytes = self.queued_bytes.saturating_sub(pkt.payload.len());
            used_bytes += pkt.payload.len();
            out.push(pkt);
        }

        out
    }
}

// ============================================================================
// Part 2: Negotiated Room Manifest & Additive Combat Intent/Commit Arbiter
// ============================================================================

/// Negotiated capability & connection nonces (`docs/MC-013-next-damage-protocol.md` §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatHandshake {
    pub protocol_version: u16,
    pub schema_version: u16,
    pub local_nonce: u64,
    pub remote_nonce: u64,
}

/// Canonical room scope that must match before additive combat activates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatRoomKey {
    pub run_id: i32,
    pub map_node_gen: u32,
    pub room_x: i32,
    pub room_y: i32,
}

/// Authoritative actor entry in a room's spawn manifest (supports pooled enemy reuse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorManifestEntry {
    pub actor_guid: u64,
    /// Monotonic generation incremented when Unity's `ObjectPool.Spawn` recycles an actor.
    pub instance_gen: u32,
    /// Fixed-point HP in milli-units (e.g., 100.0 HP = 100_000) for exact determinism.
    pub max_hp_milli: i64,
    pub current_hp_milli: i64,
    /// Incremented on observed native phase transitions (including equal-max-HP phases).
    pub phase_epoch: u32,
    pub alive: bool,
}

/// Unique key for a single player hit intent (`MC-013` §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HitIntentKey {
    pub sender_nonce: u64,
    pub owner_term: u64,
    pub actor_guid: u64,
    pub phase_epoch: u32,
    pub sender_seq: u64,
}

/// Incoming hit intent submitted to the room owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitIntent {
    pub key: HitIntentKey,
    pub room: CombatRoomKey,
    pub attacker_peer: u32,
    pub damage_milli: i64,
}

/// Outcome of the room owner's real native `Health.DealDamage` evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeDealDamageResult {
    /// Native engine accepted the hit and applied `applied_damage_milli` (resulting in `new_hp_milli`).
    Accepted {
        applied_damage_milli: i64,
        new_hp_milli: i64,
        /// True ONLY if native engine actually transitioned the actor to dead (not a boss phase reset).
        native_died: bool,
    },
    /// Native engine rejected the hit (invincible, spawn-in, cutscene, immunity) — terminal for this intent.
    RejectedIneligible,
}

/// Disposition returned by `process_hit_intent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitIntentStatus {
    Committed,
    RejectedNativeIneligible,
    DuplicateInWindow,
    StaleBelowWindow,
    RejectedNotActiveOrPaused,
    RejectedNonceMismatch,
    RejectedRoomMismatch,
    RejectedTermMismatch,
    RejectedPhaseMismatch,
    NeedManifestReconcile,
    RejectedAlreadyDead,
    RejectedInvalidDamage,
}

/// Authoritative commit emitted by the room owner after an accepted hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatCommit {
    pub room: CombatRoomKey,
    pub owner_term: u64,
    pub actor_guid: u64,
    pub instance_gen: u32,
    pub phase_epoch: u32,
    pub commit_seq: u64,
    pub authoritative_hp_milli: i64,
    pub alive: bool,
    /// True strictly once per `(actor_guid, instance_gen)` on true native death.
    pub grant_death_reward: bool,
}

/// Result returned from `process_hit_intent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitIntentAck {
    pub key: HitIntentKey,
    pub status: HitIntentStatus,
    pub commit: Option<CombatCommit>,
}

/// Result returned by follower-side `apply_authoritative_commit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyCommitStatus {
    Applied,
    DroppedStaleCommitSeq,
    DroppedScopeOrTermMismatch,
    NeedManifestReconcile,
}

#[derive(Debug, Clone)]
struct ReplayWindow {
    highest_seq: u64,
    seen: BTreeSet<u64>,
}

impl ReplayWindow {
    fn new() -> Self {
        Self {
            highest_seq: 0,
            seen: BTreeSet::new(),
        }
    }

    fn check_and_insert(&mut self, seq: u64) -> Result<(), HitIntentStatus> {
        if seq == 0 {
            return Err(HitIntentStatus::StaleBelowWindow);
        }
        if self.seen.contains(&seq) {
            return Err(HitIntentStatus::DuplicateInWindow);
        }
        let min_allowed = self.highest_seq.saturating_sub(INTENT_REPLAY_WINDOW - 1);
        if self.highest_seq >= INTENT_REPLAY_WINDOW && seq < min_allowed {
            return Err(HitIntentStatus::StaleBelowWindow);
        }
        self.seen.insert(seq);
        if seq > self.highest_seq {
            self.highest_seq = seq;
            let cutoff = self.highest_seq.saturating_sub(INTENT_REPLAY_WINDOW - 1);
            self.seen.retain(|&s| s >= cutoff);
        }
        Ok(())
    }

    /// Returns (selective_ack_base, selective_ack_mask) covering the latest 64-seq window.
    fn selective_ack_window(&self) -> (u64, u64) {
        if self.highest_seq == 0 {
            return (0, 0);
        }
        let base = self.highest_seq.saturating_sub(INTENT_REPLAY_WINDOW - 1).max(1);
        let mut mask = 0u64;
        for &seq in &self.seen {
            if seq >= base {
                let offset = seq - base;
                if offset < 64 {
                    mask |= 1u64 << offset;
                }
            }
        }
        (base, mask)
    }
}

#[derive(Debug, Clone)]
struct ActorRuntime {
    entry: ActorManifestEntry,
    commit_seq: u64,
    death_reward_granted: bool,
    combat_flags: u32,
    protector_guid: Option<u64>,
    windows: BTreeMap<u64, ReplayWindow>,
}

/// Pure deterministic room-owner additive combat & pooled-safe manifest arbiter.
#[derive(Debug, Clone)]
pub struct AdditiveCombatArbiter {
    handshake: Option<CombatHandshake>,
    room: Option<CombatRoomKey>,
    owner_peer: u32,
    owner_term: u64,
    handoff_paused: bool,
    actors: BTreeMap<u64, ActorRuntime>,
}

impl AdditiveCombatArbiter {
    pub fn new() -> Self {
        Self {
            handshake: None,
            room: None,
            owner_peer: 0,
            owner_term: 0,
            handoff_paused: false,
            actors: BTreeMap::new(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.handshake.is_some()
            && self.room.is_some()
            && self.owner_term > 0
            && !self.handoff_paused
    }

    pub fn owner_peer(&self) -> u32 {
        self.owner_peer
    }

    pub fn owner_term(&self) -> u64 {
        self.owner_term
    }

    pub fn actor(&self, actor_guid: u64) -> Option<ActorManifestEntry> {
        self.actors.get(&actor_guid).map(|a| a.entry)
    }

    pub fn actor_combat_flags(&self, actor_guid: u64) -> Option<u32> {
        self.actors.get(&actor_guid).map(|a| a.combat_flags)
    }

    pub fn actor_protector(&self, actor_guid: u64) -> Option<u64> {
        self.actors.get(&actor_guid).and_then(|a| a.protector_guid)
    }

    /// Update native 1.5.26.1058 combat flags (HasShield, IsCharmedEnemy, Dormant,
    /// invincible, MinionProtector) for an actor so both peers stay converged on shield
    /// breaks, charmed enemies, dormant ambushes, and protector links.
    pub fn update_actor_combat_state(
        &mut self,
        actor_guid: u64,
        mut flags: u32,
        protector_guid: Option<u64>,
    ) -> bool {
        let Some(actor) = self.actors.get_mut(&actor_guid) else {
            return false;
        };
        if protector_guid.is_some() {
            flags |= ACTOR_FLAG_PROTECTED;
        } else {
            flags &= !ACTOR_FLAG_PROTECTED;
        }
        actor.combat_flags = flags;
        actor.protector_guid = protector_guid;
        true
    }

    fn unlink_dependents_of_protector(&mut self, protector_guid: u64) {
        for runtime in self.actors.values_mut() {
            if runtime.protector_guid == Some(protector_guid) {
                runtime.protector_guid = None;
                runtime.combat_flags &= !ACTOR_FLAG_PROTECTED;
            }
        }
    }

    /// Owner-authoritative downward HP commit for non-intent damage sources in 1.5.26.1058:
    /// Poison / Burn / Electrified DoT ticks, traps, bombs, or charmed-enemy friendly fire.
    /// Latches grant_death_reward strictly once per (actor_guid, instance_gen) and
    /// automatically unlinks any minions protected by this actor if it dies.
    pub fn commit_owner_environmental_or_dot_damage(
        &mut self,
        actor_guid: u64,
        new_hp_milli: i64,
        native_died: bool,
    ) -> Option<CombatCommit> {
        if !self.is_active() {
            return None;
        }
        let active_room = self.room?;
        let (commit, dead_guid) = {
            let actor = self.actors.get_mut(&actor_guid)?;
            if !actor.entry.alive {
                return None;
            }
            let clamped_hp = new_hp_milli.clamp(0, actor.entry.max_hp_milli);
            if !native_died && clamped_hp >= actor.entry.current_hp_milli {
                return None;
            }
            actor.entry.current_hp_milli = clamped_hp;
            if native_died {
                actor.entry.alive = false;
            }
            actor.commit_seq = actor.commit_seq.saturating_add(1);
            let grant_death_reward = if native_died && !actor.death_reward_granted {
                actor.death_reward_granted = true;
                true
            } else {
                false
            };
            (
                CombatCommit {
                    room: active_room,
                    owner_term: self.owner_term,
                    actor_guid: actor.entry.actor_guid,
                    instance_gen: actor.entry.instance_gen,
                    phase_epoch: actor.entry.phase_epoch,
                    commit_seq: actor.commit_seq,
                    authoritative_hp_milli: actor.entry.current_hp_milli,
                    alive: actor.entry.alive,
                    grant_death_reward,
                },
                actor.entry.actor_guid,
            )
        };
        if native_died {
            self.unlink_dependents_of_protector(dead_guid);
        }
        Some(commit)
    }

    /// Activate negotiated combat only when both peers agree on version, schema, nonces, and room.
    pub fn activate_room(
        &mut self,
        handshake: CombatHandshake,
        room: CombatRoomKey,
        owner_peer: u32,
        owner_term: u64,
    ) -> bool {
        if handshake.local_nonce == 0
            || handshake.remote_nonce == 0
            || owner_peer == 0
            || owner_term == 0
        {
            return false;
        }
        self.handshake = Some(handshake);
        self.room = Some(room);
        self.owner_peer = owner_peer;
        self.owner_term = owner_term;
        self.handoff_paused = false;
        self.actors.clear();
        true
    }

    /// Pause combat intents during an authority handoff (`MC-013` §2).
    pub fn begin_owner_handoff(&mut self) {
        self.handoff_paused = true;
    }

    /// Complete authority handoff with a strictly higher `new_term`, fencing all older terms.
    pub fn accept_owner_term(&mut self, new_owner_peer: u32, new_term: u64) -> bool {
        if new_owner_peer == 0 || new_term <= self.owner_term {
            return false;
        }
        self.owner_peer = new_owner_peer;
        self.owner_term = new_term;
        self.handoff_paused = false;
        true
    }

    /// Register or re-register an actor in the room manifest.
    /// If a pooled enemy is reused with a newer `instance_gen`, resets HP, death-reward latch,
    /// and replay windows cleanly so recycled enemies are immediately hittable.
    pub fn register_actor(&mut self, entry: ActorManifestEntry) -> bool {
        if entry.actor_guid == 0 || entry.max_hp_milli <= 0 {
            return false;
        }
        if let Some(existing) = self.actors.get_mut(&entry.actor_guid) {
            if entry.instance_gen > existing.entry.instance_gen {
                // Pooled enemy recycled in a new wave/room: fresh runtime state.
                *existing = ActorRuntime {
                    entry,
                    commit_seq: 0,
                    death_reward_granted: false,
                    combat_flags: 0,
                    protector_guid: None,
                    windows: BTreeMap::new(),
                };
                return true;
            }
            if entry.instance_gen < existing.entry.instance_gen {
                return false;
            }
            // Same instance_gen: allow monotonic phase transition updates (even at equal max HP).
            if entry.phase_epoch > existing.entry.phase_epoch {
                existing.entry = entry;
                return true;
            }
            return false;
        }

        if self.actors.len() >= MAX_TRACKED_ACTORS {
            return false;
        }
        self.actors.insert(
            entry.actor_guid,
            ActorRuntime {
                entry,
                commit_seq: 0,
                death_reward_granted: false,
                combat_flags: 0,
                protector_guid: None,
                windows: BTreeMap::new(),
            },
        );
        true
    }

    /// Advance an actor's native phase epoch (e.g., boss phase 2 with same or different max HP).
    pub fn advance_actor_phase(
        &mut self,
        actor_guid: u64,
        new_phase_epoch: u32,
        new_max_hp_milli: i64,
        new_hp_milli: i64,
    ) -> bool {
        let Some(actor) = self.actors.get_mut(&actor_guid) else {
            return false;
        };
        if new_phase_epoch <= actor.entry.phase_epoch || new_max_hp_milli <= 0 {
            return false;
        }
        actor.entry.phase_epoch = new_phase_epoch;
        actor.entry.max_hp_milli = new_max_hp_milli;
        actor.entry.current_hp_milli = new_hp_milli.clamp(0, new_max_hp_milli);
        actor.entry.alive = true;
        true
    }

    /// Authority-side processing of a single hit intent (local or guest) paired with
    /// the real native `DealDamage` evaluation callback.
    pub fn process_hit_intent<F>(&mut self, intent: HitIntent, eval_native: F) -> HitIntentAck
    where
        F: FnOnce(ActorManifestEntry, i64) -> NativeDealDamageResult,
    {
        let reject = |status: HitIntentStatus| HitIntentAck {
            key: intent.key,
            status,
            commit: None,
        };

        if !self.is_active() {
            return reject(HitIntentStatus::RejectedNotActiveOrPaused);
        }
        if intent.damage_milli <= 0 {
            return reject(HitIntentStatus::RejectedInvalidDamage);
        }

        let hs = self.handshake.expect("active");
        if intent.key.sender_nonce != hs.local_nonce && intent.key.sender_nonce != hs.remote_nonce {
            return reject(HitIntentStatus::RejectedNonceMismatch);
        }

        let active_room = self.room.expect("active");
        if intent.room != active_room {
            return reject(HitIntentStatus::RejectedRoomMismatch);
        }
        if intent.key.owner_term != self.owner_term {
            return reject(HitIntentStatus::RejectedTermMismatch);
        }

        let Some(actor) = self.actors.get_mut(&intent.key.actor_guid) else {
            return reject(HitIntentStatus::NeedManifestReconcile);
        };
        if intent.key.phase_epoch != actor.entry.phase_epoch {
            return reject(HitIntentStatus::RejectedPhaseMismatch);
        }
        if !actor.entry.alive {
            return reject(HitIntentStatus::RejectedAlreadyDead);
        }

        let win = actor
            .windows
            .entry(intent.key.sender_nonce)
            .or_insert_with(ReplayWindow::new);
        if let Err(dup_or_stale) = win.check_and_insert(intent.key.sender_seq) {
            return reject(dup_or_stale);
        }

        match eval_native(actor.entry, intent.damage_milli) {
            NativeDealDamageResult::RejectedIneligible => {
                // Terminal for this intent: already recorded in replay window, zero HP mutation.
                reject(HitIntentStatus::RejectedNativeIneligible)
            }
            NativeDealDamageResult::Accepted {
                applied_damage_milli: _,
                new_hp_milli,
                native_died,
            } => {
                actor.entry.current_hp_milli = new_hp_milli.clamp(0, actor.entry.max_hp_milli);
                if native_died {
                    actor.entry.alive = false;
                }
                actor.commit_seq += 1;

                let grant_death_reward = if native_died && !actor.death_reward_granted {
                    actor.death_reward_granted = true;
                    true
                } else {
                    false
                };

                let dead_guid = actor.entry.actor_guid;
                let commit = CombatCommit {
                    room: active_room,
                    owner_term: self.owner_term,
                    actor_guid: actor.entry.actor_guid,
                    instance_gen: actor.entry.instance_gen,
                    phase_epoch: actor.entry.phase_epoch,
                    commit_seq: actor.commit_seq,
                    authoritative_hp_milli: actor.entry.current_hp_milli,
                    alive: actor.entry.alive,
                    grant_death_reward,
                };
                if native_died {
                    self.unlink_dependents_of_protector(dead_guid);
                }

                HitIntentAck {
                    key: intent.key,
                    status: HitIntentStatus::Committed,
                    commit: Some(commit),
                }
            }
        }
    }

    /// Follower-side application of an authoritative commit: drops stale `commit_seq`
    /// so commit 1 arriving after commit 2 never reverts newer HP.
    pub fn apply_authoritative_commit(&mut self, commit: CombatCommit) -> ApplyCommitStatus {
        if !self.is_active() {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        if self.room != Some(commit.room) || commit.owner_term != self.owner_term {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        let Some(actor) = self.actors.get_mut(&commit.actor_guid) else {
            return ApplyCommitStatus::NeedManifestReconcile;
        };
        if commit.instance_gen != actor.entry.instance_gen
            || commit.phase_epoch < actor.entry.phase_epoch
        {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        if commit.commit_seq <= actor.commit_seq {
            return ApplyCommitStatus::DroppedStaleCommitSeq;
        }

        actor.commit_seq = commit.commit_seq;
        actor.entry.phase_epoch = commit.phase_epoch;
        actor.entry.current_hp_milli = commit.authoritative_hp_milli.clamp(0, actor.entry.max_hp_milli);
        actor.entry.alive = commit.alive;
        if commit.grant_death_reward {
            actor.death_reward_granted = true;
        }
        ApplyCommitStatus::Applied
    }

    /// Generic boss & enemy HP lifecycle reconciler: detects mid-setup 	otalHP scaling
    /// (e.g. Worm Boss *= 1.5f), multi-phase HP resets (HP = totalHP), or heals (Brogy/Dorry)
    /// without hardcoding boss names. Atomically advances phase_epoch and emits an authoritative
    /// commit so stale Phase 1 intents/commits can never overwrite Phase 2+.
    pub fn reconcile_observed_actor_hp(
        &mut self,
        actor_guid: u64,
        observed_max_hp_milli: i64,
        observed_hp_milli: i64,
        force_phase_advance: bool,
    ) -> Option<CombatCommit> {
        if !self.is_active() || observed_max_hp_milli <= 0 {
            return None;
        }
        let active_room = self.room?;
        let actor = self.actors.get_mut(&actor_guid)?;
        let clamped_hp = observed_hp_milli.clamp(0, observed_max_hp_milli);
        let max_hp_changed = observed_max_hp_milli != actor.entry.max_hp_milli;
        let hp_jumped_up = clamped_hp > actor.entry.current_hp_milli;
        if !force_phase_advance && !max_hp_changed && !hp_jumped_up {
            return None;
        }

        actor.entry.phase_epoch = actor.entry.phase_epoch.saturating_add(1);
        actor.entry.max_hp_milli = observed_max_hp_milli;
        actor.entry.current_hp_milli = clamped_hp;
        if clamped_hp > 0 {
            actor.entry.alive = true;
        }
        actor.commit_seq = actor.commit_seq.saturating_add(1);

        Some(CombatCommit {
            room: active_room,
            owner_term: self.owner_term,
            actor_guid: actor.entry.actor_guid,
            instance_gen: actor.entry.instance_gen,
            phase_epoch: actor.entry.phase_epoch,
            commit_seq: actor.commit_seq,
            authoritative_hp_milli: actor.entry.current_hp_milli,
            alive: actor.entry.alive,
            grant_death_reward: false,
        })
    }

    /// Direct multicult-protocol wire bridge for CombatIntentV2 -> (CombatIntentAck, Option<CombatCommitV2>).
    /// Enforces 1.5.26.1058 attack flag/type safety (rejecting ForceKill  x0800), 64-bit selective ACK mask,
    /// and single-shot death/loot authority flags.
    pub fn process_wire_intent<F>(
        &mut self,
        wire: &CombatIntentV2,
        owner_recv_ms: u64,
        owner_native_apply_ms: u64,
        eval_native: F,
    ) -> (CombatIntentAck, Option<CombatCommitV2>)
    where
        F: FnOnce(ActorManifestEntry, i64) -> NativeDealDamageResult,
    {
        let invalid_attack = (wire.attack_flags & ATTACK_FLAG_FORCE_KILL) != 0
            || (wire.attack_flags & !ATTACK_FLAGS_VALID_MASK) != 0
            || wire.attack_type > MAX_ATTACK_TYPE_VALUE
            || !wire.damage_delta.is_finite()
            || wire.damage_delta <= 0.0;

        let make_ack = |status: CombatIntentAckStatus,
                        commit_seq: u64,
                        base: u64,
                        mask: u64| CombatIntentAck {
            connection_nonce: wire.connection_nonce,
            room_scope: wire.room_scope,
            actor_entity_id: wire.actor_entity_id,
            phase_epoch: wire.phase_epoch,
            sender_peer_id: wire.sender_peer_id,
            intent_seq: wire.intent_seq,
            status,
            commit_seq,
            selective_ack_base: base,
            selective_ack_mask: mask,
            owner_recv_ms,
            owner_native_apply_ms,
        };

        if invalid_attack {
            return (make_ack(CombatIntentAckStatus::NativeRefused, 0, 0, 0), None);
        }

        let damage_milli = (wire.damage_delta as f64 * 1000.0).round() as i64;
        let intent = HitIntent {
            key: HitIntentKey {
                sender_nonce: wire.connection_nonce,
                owner_term: wire.room_scope.owner_epoch as u64,
                actor_guid: wire.actor_entity_id,
                phase_epoch: wire.phase_epoch,
                sender_seq: wire.intent_seq,
            },
            room: CombatRoomKey {
                run_id: wire.room_scope.run_id as i32,
                map_node_gen: wire.room_scope.room_gen,
                room_x: wire.room_scope.room_x as i32,
                room_y: wire.room_scope.room_y as i32,
            },
            attacker_peer: wire.sender_peer_id as u32,
            damage_milli,
        };

        let mut applied_milli_capture = 0i64;
        let ack = self.process_hit_intent(intent, |entry, dmg| {
            let res = eval_native(entry, dmg);
            if let NativeDealDamageResult::Accepted {
                applied_damage_milli,
                ..
            } = res
            {
                applied_milli_capture = applied_damage_milli;
            }
            res
        });

        let (sel_base, sel_mask) = self
            .actors
            .get(&wire.actor_entity_id)
            .and_then(|a| a.windows.get(&wire.connection_nonce))
            .map(ReplayWindow::selective_ack_window)
            .unwrap_or((0, 0));

        let wire_status = match ack.status {
            HitIntentStatus::Committed => CombatIntentAckStatus::Accepted,
            HitIntentStatus::DuplicateInWindow | HitIntentStatus::StaleBelowWindow => {
                CombatIntentAckStatus::Duplicate
            }
            HitIntentStatus::RejectedTermMismatch | HitIntentStatus::RejectedRoomMismatch => {
                CombatIntentAckStatus::StaleRoomTerm
            }
            HitIntentStatus::RejectedPhaseMismatch => CombatIntentAckStatus::StalePhaseEpoch,
            HitIntentStatus::NeedManifestReconcile => CombatIntentAckStatus::UnknownActor,
            HitIntentStatus::RejectedNativeIneligible
            | HitIntentStatus::RejectedAlreadyDead
            | HitIntentStatus::RejectedInvalidDamage => CombatIntentAckStatus::NativeRefused,
            HitIntentStatus::RejectedNonceMismatch => CombatIntentAckStatus::NonceMismatch,
            HitIntentStatus::RejectedNotActiveOrPaused => CombatIntentAckStatus::OwnerFrozen,
        };

        let (commit_seq, wire_commit) = if let Some(c) = ack.commit {
            let max_hp_milli = self
                .actors
                .get(&c.actor_guid)
                .map(|a| a.entry.max_hp_milli)
                .unwrap_or(c.authoritative_hp_milli.max(1));
            let mut flags = 0u8;
            if !c.alive {
                flags |= COMMIT_FLAG_NATIVE_DEATH;
            }
            if c.grant_death_reward {
                flags |= COMMIT_FLAG_LOOT_AUTHORITY;
            }
            let wc = CombatCommitV2 {
                connection_nonce: wire.connection_nonce,
                room_scope: wire.room_scope,
                actor_entity_id: c.actor_guid,
                actor_commit_seq: c.commit_seq,
                phase_epoch: c.phase_epoch,
                applied_damage: (applied_milli_capture as f32) / 1000.0,
                authoritative_hp: (c.authoritative_hp_milli as f32) / 1000.0,
                authoritative_max_hp: (max_hp_milli as f32) / 1000.0,
                commit_flags: flags,
                ref_sender_peer_id: wire.sender_peer_id,
                ref_intent_seq: wire.intent_seq,
                commit_time_ms: owner_native_apply_ms,
            };
            (c.commit_seq, Some(wc))
        } else {
            (0, None)
        };

        (make_ack(wire_status, commit_seq, sel_base, sel_mask), wire_commit)
    }

    /// Follower-side application of a wire CombatCommitV2, keeping max_hp_milli in lockstep
    /// across boss 	otalHP rescaling and COMMIT_FLAG_PHASE_ADVANCED transitions.
    pub fn apply_wire_commit(&mut self, wire: &CombatCommitV2) -> ApplyCommitStatus {
        if !self.is_active() {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        let room = CombatRoomKey {
            run_id: wire.room_scope.run_id as i32,
            map_node_gen: wire.room_scope.room_gen,
            room_x: wire.room_scope.room_x as i32,
            room_y: wire.room_scope.room_y as i32,
        };
        if self.room != Some(room) || (wire.room_scope.owner_epoch as u64) != self.owner_term {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        let Some(actor) = self.actors.get_mut(&wire.actor_entity_id) else {
            return ApplyCommitStatus::NeedManifestReconcile;
        };
        if wire.phase_epoch < actor.entry.phase_epoch {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        if wire.actor_commit_seq <= actor.commit_seq {
            return ApplyCommitStatus::DroppedStaleCommitSeq;
        }

        let new_max_milli = (wire.authoritative_max_hp as f64 * 1000.0).round() as i64;
        let new_hp_milli = (wire.authoritative_hp as f64 * 1000.0).round() as i64;
        if new_max_milli <= 0 {
            return ApplyCommitStatus::DroppedScopeOrTermMismatch;
        }
        if (wire.commit_flags & COMMIT_FLAG_PHASE_ADVANCED) != 0
            || wire.phase_epoch > actor.entry.phase_epoch
            || new_max_milli != actor.entry.max_hp_milli
        {
            actor.entry.max_hp_milli = new_max_milli;
        }
        actor.commit_seq = wire.actor_commit_seq;
        actor.entry.phase_epoch = wire.phase_epoch;
        actor.entry.current_hp_milli = new_hp_milli.clamp(0, actor.entry.max_hp_milli);
        actor.entry.alive = (wire.commit_flags & COMMIT_FLAG_NATIVE_DEATH) == 0;
        if (wire.commit_flags & COMMIT_FLAG_LOOT_AUTHORITY) != 0 {
            actor.death_reward_granted = true;
        }
        ApplyCommitStatus::Applied
    }
}

impl Default for AdditiveCombatArbiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HS: CombatHandshake = CombatHandshake {
        protocol_version: 2,
        schema_version: 1,
        local_nonce: 0xAA01,
        remote_nonce: 0xBB02,
    };

    const ROOM: CombatRoomKey = CombatRoomKey {
        run_id: -1078315589,
        map_node_gen: 3,
        room_x: 2,
        room_y: -2,
    };

    #[test]
    fn mc018_priority_router_preempts_snapshot_flood_and_coalesces_stale_poses() {
        let mut router = PriorityPacketRouter::new();

        // Flood 50 movement snapshots for 2 actors (coalesced down to 2 latest payloads).
        for i in 0..50u64 {
            let key = if i % 2 == 0 { 10 } else { 20 };
            let st = router.enqueue(RoutedPacket {
                lane: TrafficLane::SnapshotStream,
                coalesce_key: key,
                seq: i + 1,
                enqueued_ms: i,
                payload: vec![i as u8; 40],
            });
            if i < 2 {
                assert_eq!(st, EnqueueStatus::Queued);
            } else {
                assert_eq!(st, EnqueueStatus::CoalescedInPlace);
            }
        }
        assert_eq!(router.len(), 2);
        assert_eq!(router.stats().coalesced_snapshots, 48);

        // Enqueue a reliable combat hit and a critical enemy spawn manifest AFTER the flood.
        router.enqueue(RoutedPacket {
            lane: TrafficLane::ReliableEvent,
            coalesce_key: 0,
            seq: 1,
            enqueued_ms: 51,
            payload: vec![0xE1; 24],
        });
        router.enqueue(RoutedPacket {
            lane: TrafficLane::CriticalControl,
            coalesce_key: 0,
            seq: 1,
            enqueued_ms: 52,
            payload: vec![0xC1; 32],
        });

        // Drain with a tight byte budget: CriticalControl first, ReliableEvent second, SnapshotStream last.
        let batch = router.drain_batch(10, 1_000);
        assert_eq!(batch.len(), 4);
        assert_eq!(batch[0].lane, TrafficLane::CriticalControl);
        assert_eq!(batch[1].lane, TrafficLane::ReliableEvent);
        assert_eq!(batch[2].lane, TrafficLane::SnapshotStream);
        assert_eq!(batch[2].seq, 49); // latest for key 10
        assert_eq!(batch[3].lane, TrafficLane::SnapshotStream);
        assert_eq!(batch[3].seq, 50); // latest for key 20
        assert!(router.is_empty());
    }

    #[test]
    fn mc018_simultaneous_10_plus_10_additive_damage_and_out_of_order_commits() {
        let mut owner = AdditiveCombatArbiter::new();
        let mut follower = AdditiveCombatArbiter::new();
        assert!(owner.activate_room(HS, ROOM, 1, 1));
        assert!(follower.activate_room(HS, ROOM, 1, 1));

        let enemy = ActorManifestEntry {
            actor_guid: 9001,
            instance_gen: 1,
            max_hp_milli: 100_000,
            current_hp_milli: 100_000,
            phase_epoch: 1,
            alive: true,
        };
        assert!(owner.register_actor(enemy));
        assert!(follower.register_actor(enemy));

        // Host hits for 10, Guest simultaneously hits for 10 -> 100 -> 90 -> 80 (never 90!).
        let ack1 = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.local_nonce,
                    owner_term: 1,
                    actor_guid: 9001,
                    phase_epoch: 1,
                    sender_seq: 1,
                },
                room: ROOM,
                attacker_peer: 1,
                damage_milli: 10_000,
            },
            |e, dmg| NativeDealDamageResult::Accepted {
                applied_damage_milli: dmg,
                new_hp_milli: e.current_hp_milli - dmg,
                native_died: false,
            },
        );
        assert_eq!(ack1.status, HitIntentStatus::Committed);
        let c1 = ack1.commit.unwrap();
        assert_eq!(c1.authoritative_hp_milli, 90_000);
        assert_eq!(c1.commit_seq, 1);

        let ack2 = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 1,
                    actor_guid: 9001,
                    phase_epoch: 1,
                    sender_seq: 2, // intent 2 arrives before intent 1
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 10_000,
            },
            |e, dmg| NativeDealDamageResult::Accepted {
                applied_damage_milli: dmg,
                new_hp_milli: e.current_hp_milli - dmg,
                native_died: false,
            },
        );
        assert_eq!(ack2.status, HitIntentStatus::Committed);
        let c2 = ack2.commit.unwrap();
        assert_eq!(c2.authoritative_hp_milli, 80_000);
        assert_eq!(c2.commit_seq, 2);

        // Retransmit of guest seq 2 must not reapply damage.
        let dup = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 1,
                    actor_guid: 9001,
                    phase_epoch: 1,
                    sender_seq: 2,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 10_000,
            },
            |_, _| panic!("duplicate intent must not invoke native DealDamage"),
        );
        assert_eq!(dup.status, HitIntentStatus::DuplicateInWindow);

        // Out-of-order guest seq 1 still applies cleanly within selective replay window -> 70 HP.
        let ack3 = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 1,
                    actor_guid: 9001,
                    phase_epoch: 1,
                    sender_seq: 1,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 10_000,
            },
            |e, dmg| NativeDealDamageResult::Accepted {
                applied_damage_milli: dmg,
                new_hp_milli: e.current_hp_milli - dmg,
                native_died: false,
            },
        );
        assert_eq!(ack3.status, HitIntentStatus::Committed);
        assert_eq!(ack3.commit.unwrap().authoritative_hp_milli, 70_000);

        // Follower receives commit 2 BEFORE commit 1: final HP must remain 80, not revert to 90.
        assert_eq!(follower.apply_authoritative_commit(c2), ApplyCommitStatus::Applied);
        assert_eq!(
            follower.apply_authoritative_commit(c1),
            ApplyCommitStatus::DroppedStaleCommitSeq
        );
        assert_eq!(follower.actor(9001).unwrap().current_hp_milli, 80_000);
    }

    #[test]
    fn mc018_pooled_enemy_reuse_phase_epoch_and_owner_handoff_fencing() {
        let mut arb = AdditiveCombatArbiter::new();
        assert!(arb.activate_room(HS, ROOM, 2, 1)); // Guest (peer 2) is room owner!

        assert!(arb.register_actor(ActorManifestEntry {
            actor_guid: 7001,
            instance_gen: 1,
            max_hp_milli: 50_000,
            current_hp_milli: 50_000,
            phase_epoch: 1,
            alive: true,
        }));

        // Lethal hit kills gen 1 and grants death reward once.
        let kill = arb.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 1,
                    actor_guid: 7001,
                    phase_epoch: 1,
                    sender_seq: 1,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 50_000,
            },
            |_, dmg| NativeDealDamageResult::Accepted {
                applied_damage_milli: dmg,
                new_hp_milli: 0,
                native_died: true,
            },
        );
        assert!(kill.commit.unwrap().grant_death_reward);
        assert!(!arb.actor(7001).unwrap().alive);

        // Pooled enemy recycled with instance_gen = 2 -> immediately hittable again!
        assert!(arb.register_actor(ActorManifestEntry {
            actor_guid: 7001,
            instance_gen: 2,
            max_hp_milli: 50_000,
            current_hp_milli: 50_000,
            phase_epoch: 1,
            alive: true,
        }));

        // Equal-max-HP boss phase transition -> phase_epoch 2 rejects stale phase 1 hit.
        assert!(arb.advance_actor_phase(7001, 2, 50_000, 50_000));
        let stale_phase = arb.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.local_nonce,
                    owner_term: 1,
                    actor_guid: 7001,
                    phase_epoch: 1,
                    sender_seq: 1,
                },
                room: ROOM,
                attacker_peer: 1,
                damage_milli: 10_000,
            },
            |_, _| panic!("stale phase must be rejected before native eval"),
        );
        assert_eq!(stale_phase.status, HitIntentStatus::RejectedPhaseMismatch);

        // Authority handoff pauses intents until new term 2 is accepted, then fences term 1.
        arb.begin_owner_handoff();
        let paused = arb.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.local_nonce,
                    owner_term: 1,
                    actor_guid: 7001,
                    phase_epoch: 2,
                    sender_seq: 2,
                },
                room: ROOM,
                attacker_peer: 1,
                damage_milli: 10_000,
            },
            |_, _| panic!("paused handoff must not evaluate"),
        );
        assert_eq!(paused.status, HitIntentStatus::RejectedNotActiveOrPaused);

        assert!(arb.accept_owner_term(1, 2));
        let old_term = arb.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.local_nonce,
                    owner_term: 1,
                    actor_guid: 7001,
                    phase_epoch: 2,
                    sender_seq: 2,
                },
                room: ROOM,
                attacker_peer: 1,
                damage_milli: 10_000,
            },
            |_, _| panic!("old term must be fenced"),
        );
        assert_eq!(old_term.status, HitIntentStatus::RejectedTermMismatch);
    }

    #[test]
    fn mc018_four_tier_routing_maps_protocol_lanes_in_strict_order() {
        let mut router = PriorityPacketRouter::new();
        router.enqueue(RoutedPacket {
            lane: TrafficLane::from(RoutingLane::CoalescedSnapshot),
            coalesce_key: 7,
            seq: 1,
            enqueued_ms: 1,
            payload: vec![1; 16],
        });
        router.enqueue(RoutedPacket {
            lane: TrafficLane::from(RoutingLane::GeneralReliable),
            coalesce_key: 0,
            seq: 2,
            enqueued_ms: 2,
            payload: vec![2; 16],
        });
        router.enqueue(RoutedPacket {
            lane: TrafficLane::from(RoutingLane::CombatReliable),
            coalesce_key: 0,
            seq: 3,
            enqueued_ms: 3,
            payload: vec![3; 16],
        });
        router.enqueue(RoutedPacket {
            lane: TrafficLane::from(RoutingLane::CriticalControl),
            coalesce_key: 0,
            seq: 4,
            enqueued_ms: 4,
            payload: vec![4; 16],
        });

        let drained = router.drain_batch(10, 4096);
        assert_eq!(drained.len(), 4);
        assert_eq!(drained[0].lane, TrafficLane::CriticalControl);
        assert_eq!(drained[1].lane, TrafficLane::CombatReliable);
        assert_eq!(drained[2].lane, TrafficLane::ReliableEvent);
        assert_eq!(drained[3].lane, TrafficLane::SnapshotStream);
        assert_eq!(router.stats().drained_combat, 1);
    }

    #[test]
    fn mc018_generic_boss_rescale_heal_and_phase_reset_fences_stale_hits() {
        let mut owner = AdditiveCombatArbiter::new();
        assert!(owner.activate_room(HS, ROOM, 1, 5));
        assert!(owner.register_actor(ActorManifestEntry {
            actor_guid: 9001,
            instance_gen: 1,
            max_hp_milli: 200_000,
            current_hp_milli: 200_000,
            phase_epoch: 1,
            alive: true,
        }));

        // Mid-setup boss totalHP rescale (e.g. Worm Boss *= 1.5f) advances phase_epoch cleanly.
        let c1 = owner
            .reconcile_observed_actor_hp(9001, 300_000, 300_000, false)
            .expect("rescale emits commit");
        assert_eq!(c1.phase_epoch, 2);
        assert_eq!(c1.authoritative_hp_milli, 300_000);
        assert_eq!(owner.actor(9001).unwrap().max_hp_milli, 300_000);

        // Stale phase_epoch=1 hit is rejected.
        let stale = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 5,
                    actor_guid: 9001,
                    phase_epoch: 1,
                    sender_seq: 1,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 25_000,
            },
            |_, _| unreachable!(),
        );
        assert_eq!(stale.status, HitIntentStatus::RejectedPhaseMismatch);

        // Phase 2 hit drops HP to 180, then boss heals / resets to 300 -> advances phase_epoch=3.
        let hit = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 5,
                    actor_guid: 9001,
                    phase_epoch: 2,
                    sender_seq: 2,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 120_000,
            },
            |e, d| NativeDealDamageResult::Accepted {
                applied_damage_milli: d,
                new_hp_milli: e.current_hp_milli - d,
                native_died: false,
            },
        );
        assert_eq!(hit.status, HitIntentStatus::Committed);

        let c2 = owner
            .reconcile_observed_actor_hp(9001, 300_000, 300_000, false)
            .expect("heal/phase reset emits commit");
        assert_eq!(c2.phase_epoch, 3);
        assert_eq!(c2.authoritative_hp_milli, 300_000);
        assert!(!c2.grant_death_reward);
    }

    #[test]
    fn mc018_wire_bridge_rejects_forcekill_and_emits_selective_ack_mask() {
        let scope = multicult_protocol::RoomScope {
            session_id: 77,
            run_id: 1234,
            floor_index: 1,
            room_x: 2,
            room_y: -2,
            room_gen: 3,
            owner_epoch: 4,
        };
        let room_key = CombatRoomKey {
            run_id: scope.run_id as i32,
            map_node_gen: scope.room_gen,
            room_x: scope.room_x as i32,
            room_y: scope.room_y as i32,
        };

        let mut owner = AdditiveCombatArbiter::new();
        let mut follower = AdditiveCombatArbiter::new();
        assert!(owner.activate_room(HS, room_key, 1, 4));
        assert!(follower.activate_room(HS, room_key, 1, 4));
        let boss = ActorManifestEntry {
            actor_guid: 555,
            instance_gen: 1,
            max_hp_milli: 100_000,
            current_hp_milli: 100_000,
            phase_epoch: 1,
            alive: true,
        };
        assert!(owner.register_actor(boss));
        assert!(follower.register_actor(boss));

        // ForceKill (0x0800) must be refused before native callback runs.
        let bad_wire = CombatIntentV2 {
            connection_nonce: HS.remote_nonce,
            room_scope: scope,
            actor_entity_id: 555,
            phase_epoch: 1,
            sender_peer_id: 2,
            intent_seq: 1,
            attack_flags: ATTACK_FLAG_FORCE_KILL,
            attack_type: 0,
            damage_delta: 50.0,
            created_ms: 10,
            sent_ms: 11,
        };
        let (bad_ack, bad_commit) = owner.process_wire_intent(&bad_wire, 12, 13, |_, _| unreachable!());
        assert_eq!(bad_ack.status, CombatIntentAckStatus::NativeRefused);
        assert!(bad_commit.is_none());

        // Valid out-of-order seqs 1 and 3 produce selective ACK mask bits 0 and 2.
        for (seq, dmg) in [(1u64, 15.0f32), (3u64, 20.0f32)] {
            let wire = CombatIntentV2 {
                connection_nonce: HS.remote_nonce,
                room_scope: scope,
                actor_entity_id: 555,
                phase_epoch: 1,
                sender_peer_id: 2,
                intent_seq: seq,
                attack_flags: 0x0001,
                attack_type: 0,
                damage_delta: dmg,
                created_ms: 20,
                sent_ms: 21,
            };
            let (ack, commit) = owner.process_wire_intent(&wire, 22, 23, |e, d| {
                NativeDealDamageResult::Accepted {
                    applied_damage_milli: d,
                    new_hp_milli: e.current_hp_milli - d,
                    native_died: false,
                }
            });
            assert_eq!(ack.status, CombatIntentAckStatus::Accepted);
            let c = commit.expect("commit");
            assert_eq!(follower.apply_wire_commit(&c), ApplyCommitStatus::Applied);
            if seq == 3 {
                assert_eq!(ack.selective_ack_base, 1);
                assert_eq!(ack.selective_ack_mask, 0b101);
            }
        }
        assert_eq!(follower.actor(555).unwrap().current_hp_milli, 65_000);
    }

    #[test]
    fn mc018_sim_1526_charmed_shielded_protector_and_dot_convergence() {
        let mut owner = AdditiveCombatArbiter::new();
        let mut follower = AdditiveCombatArbiter::new();
        assert!(owner.activate_room(HS, ROOM, 1, 9));
        assert!(follower.activate_room(HS, ROOM, 1, 9));

        // Register protector (guid 101), protected+shielded minion (guid 102), and charmed enemy (guid 103).
        for (guid, hp) in [(101u64, 50_000i64), (102, 100_000), (103, 60_000)] {
            let e = ActorManifestEntry {
                actor_guid: guid,
                instance_gen: 1,
                max_hp_milli: hp,
                current_hp_milli: hp,
                phase_epoch: 1,
                alive: true,
            };
            assert!(owner.register_actor(e));
            assert!(follower.register_actor(e));
        }
        assert!(owner.update_actor_combat_state(102, ACTOR_FLAG_SHIELDED, Some(101)));
        assert!(owner.update_actor_combat_state(103, ACTOR_FLAG_CHARMED, None));
        assert_eq!(
            owner.actor_combat_flags(102),
            Some(ACTOR_FLAG_SHIELDED | ACTOR_FLAG_PROTECTED)
        );
        assert_eq!(owner.actor_protector(102), Some(101));

        // 1. Charmed enemy (Team.PlayerTeam + IsCharmedEnemy in 1.5.26.1058) still accepts combat hits & converges.
        let charm_hit = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 9,
                    actor_guid: 103,
                    phase_epoch: 1,
                    sender_seq: 1,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 25_000,
            },
            |e, d| NativeDealDamageResult::Accepted {
                applied_damage_milli: d,
                new_hp_milli: e.current_hp_milli - d,
                native_died: false,
            },
        );
        assert_eq!(charm_hit.status, HitIntentStatus::Committed);
        assert_eq!(
            follower.apply_authoritative_commit(charm_hit.commit.unwrap()),
            ApplyCommitStatus::Applied
        );
        assert_eq!(follower.actor(103).unwrap().current_hp_milli, 35_000);

        // 2. Protector (101) takes owner-authoritative Burn DoT tick (50 -> 20) then dies to Burn (20 -> 0).
        let dot1 = owner
            .commit_owner_environmental_or_dot_damage(101, 20_000, false)
            .expect("dot tick");
        assert!(!dot1.grant_death_reward);
        assert_eq!(
            follower.apply_authoritative_commit(dot1),
            ApplyCommitStatus::Applied
        );
        let dot_kill = owner
            .commit_owner_environmental_or_dot_damage(101, 0, true)
            .expect("dot kill");
        assert!(dot_kill.grant_death_reward);
        assert!(!dot_kill.alive);
        assert_eq!(
            follower.apply_authoritative_commit(dot_kill),
            ApplyCommitStatus::Applied
        );
        // Duplicate DoT after death is ignored (no double death reward).
        assert!(owner
            .commit_owner_environmental_or_dot_damage(101, 0, true)
            .is_none());

        // 3. Protector death automatically unlinked minion 102 (ACTOR_FLAG_PROTECTED cleared, shield still intact).
        assert_eq!(owner.actor_protector(102), None);
        assert_eq!(owner.actor_combat_flags(102), Some(ACTOR_FLAG_SHIELDED));

        // 4. Shield break clears ACTOR_FLAG_SHIELDED and follow-up hit deals full damage.
        assert!(owner.update_actor_combat_state(102, 0, None));
        let full_hit = owner.process_hit_intent(
            HitIntent {
                key: HitIntentKey {
                    sender_nonce: HS.remote_nonce,
                    owner_term: 9,
                    actor_guid: 102,
                    phase_epoch: 1,
                    sender_seq: 2,
                },
                room: ROOM,
                attacker_peer: 2,
                damage_milli: 40_000,
            },
            |e, d| NativeDealDamageResult::Accepted {
                applied_damage_milli: d,
                new_hp_milli: e.current_hp_milli - d,
                native_died: false,
            },
        );
        assert_eq!(full_hit.status, HitIntentStatus::Committed);
        assert_eq!(
            follower.apply_authoritative_commit(full_hit.commit.unwrap()),
            ApplyCommitStatus::Applied
        );
        assert_eq!(follower.actor(102).unwrap().current_hp_milli, 60_000);
    }
}