//! MC-018 P0/P1 Non-Combat & Lifecycle State-Machine Guards.
//!
//! Pure, deterministic Rust state machines (zero threads, I/O, Unity, or Steam dependencies)
//! closing the six non-combat / reconnect / DLC races uncovered by diffing `adapter/COTLMP/`
//! against `1.5.26.1058` on `F:`:
//!   1. `RejoinHydrationGate`       (P0 — `Rejoin.cs:221–299` guest save-wipe race on >5s load)
//!   2. `CoopLifeArbiter`           (P0 — `CoopLife.cs:110–160` cross-run/reconnect `Life.Dead` & revive race)
//!   3. `RoomClearBarrier`          (P0 — `ClearedRooms.cs:85` premature door unlock across `EnemyRoundsBase` waves)
//!   4. `PickupDedupArbiter`        (P1 — `SharedPickups.cs` / `TarotCustomTarget` / `RelicCustomTarget` 2x drop dup)
//!   5. `AdditiveResourceHarvester` (P1 — `CultResources.cs:86–153` non-additive simultaneous tree/rock harvest loss)
//!   6. `SeasonWeatherAuthority`    (P1 — Woolhaven `SeasonsManager.cs` season/blizzard/winter severity sync)

use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_PICKUP_HISTORY: usize = 512;
pub const MAX_HARVEST_TX_HISTORY: usize = 256;
pub const MAX_REVIVE_TX_HISTORY: usize = 128;

// ============================================================================
// 1. P0: RejoinHydrationGate (prevents >5s slow-load guest save wipe)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejoinWriteDisposition {
    Accepted,
    RejectedAwaitingOnYouHydration,
    RejectedStaleIncarnation,
    RejectedStaleSnapshotRev,
}

/// Enforces incarnation-scoped `OnHostSave -> OnYou (Hydrated) -> TellCharacter` ordering.
/// Guest cannot emit `RejoinCharacter` until `OnYou` arrives for the active incarnation,
/// and Host rejects any un-hydrated or stale-incarnation `RejoinCharacter` write.
#[derive(Debug, Clone, Default)]
pub struct RejoinHydrationGate {
    active_incarnation: u32,
    host_snapshot_rev: u64,
    guest_hydrated: bool,
    last_accepted_guest_rev: u64,
}

impl RejoinHydrationGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called when `OnHostSave()` resets local guest fields for a new connection incarnation.
    pub fn begin_rejoin_incarnation(&mut self, incarnation: u32) -> bool {
        if incarnation == 0 || incarnation <= self.active_incarnation {
            return false;
        }
        self.active_incarnation = incarnation;
        self.host_snapshot_rev = 0;
        self.guest_hydrated = false;
        self.last_accepted_guest_rev = 0;
        true
    }

    /// Called when host sends (or guest receives) `OnYou` (`RejoinYou`) with authoritative `snapshot_rev`.
    pub fn mark_on_you_hydrated(&mut self, incarnation: u32, snapshot_rev: u64) -> bool {
        if incarnation != self.active_incarnation || snapshot_rev == 0 {
            return false;
        }
        if snapshot_rev < self.host_snapshot_rev {
            return false;
        }
        self.host_snapshot_rev = snapshot_rev;
        self.guest_hydrated = true;
        true
    }

    /// Guest-side guard before `TellCharacter()` emits its 5s heartbeat.
    pub fn can_guest_emit_character(&self, incarnation: u32) -> bool {
        self.guest_hydrated
            && incarnation == self.active_incarnation
            && self.host_snapshot_rev > 0
    }

    /// Host-side guard when receiving `RejoinCharacter` from a guest.
    pub fn validate_host_accept_character(
        &mut self,
        incarnation: u32,
        acked_snapshot_rev: u64,
    ) -> RejoinWriteDisposition {
        if incarnation != self.active_incarnation {
            return RejoinWriteDisposition::RejectedStaleIncarnation;
        }
        if !self.guest_hydrated || acked_snapshot_rev == 0 {
            return RejoinWriteDisposition::RejectedAwaitingOnYouHydration;
        }
        if acked_snapshot_rev < self.host_snapshot_rev
            || acked_snapshot_rev < self.last_accepted_guest_rev
        {
            return RejoinWriteDisposition::RejectedStaleSnapshotRev;
        }
        self.last_accepted_guest_rev = acked_snapshot_rev;
        RejoinWriteDisposition::Accepted
    }
}

// ============================================================================
// 2. P0: CoopLifeArbiter (run- & incarnation-scoped death/revive transactions)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerLifeState {
    Alive,
    Downed,
    Dead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifeEventDisposition {
    Applied,
    RejectedStaleRunOrIncarnation,
    RejectedDuplicateReviveTx,
    RejectedInvalidTransition,
    RejectedCanceledByReviveOrStateChange,
}

#[derive(Debug, Clone)]
pub struct CoopLifeArbiter {
    run_id: i32,
    incarnation: u32,
    peer_states: BTreeMap<u32, PeerLifeState>,
    pending_death_epochs: BTreeMap<u32, u64>,
    next_death_epoch: u64,
    completed_revive_txs: BTreeSet<u64>,
    revive_tx_order: VecDeque<u64>,
}

impl CoopLifeArbiter {
    pub fn new(run_id: i32, incarnation: u32) -> Self {
        Self {
            run_id,
            incarnation,
            peer_states: BTreeMap::new(),
            pending_death_epochs: BTreeMap::new(),
            next_death_epoch: 1,
            completed_revive_txs: BTreeSet::new(),
            revive_tx_order: VecDeque::new(),
        }
    }

    pub fn start_run(&mut self, run_id: i32, incarnation: u32) {
        self.run_id = run_id;
        self.incarnation = incarnation;
        self.peer_states.clear();
        self.pending_death_epochs.clear();
        self.completed_revive_txs.clear();
        self.revive_tx_order.clear();
    }

    pub fn state_of(&self, peer_id: u32) -> PeerLifeState {
        self.peer_states
            .get(&peer_id)
            .copied()
            .unwrap_or(PeerLifeState::Alive)
    }

    pub fn apply_life_update(
        &mut self,
        run_id: i32,
        incarnation: u32,
        peer_id: u32,
        new_state: PeerLifeState,
    ) -> LifeEventDisposition {
        if run_id != self.run_id || incarnation != self.incarnation || peer_id == 0 {
            return LifeEventDisposition::RejectedStaleRunOrIncarnation;
        }
        self.peer_states.insert(peer_id, new_state);
        LifeEventDisposition::Applied
    }

    /// Commits a run- and incarnation-scoped revive transaction exactly once.
    /// Prevents double heart deduction or cross-run zombie revives when revive + knockout race.
    pub fn commit_revive(
        &mut self,
        run_id: i32,
        incarnation: u32,
        revive_tx_id: u64,
        target_peer_id: u32,
        reviver_peer_id: u32,
    ) -> LifeEventDisposition {
        if run_id != self.run_id || incarnation != self.incarnation {
            return LifeEventDisposition::RejectedStaleRunOrIncarnation;
        }
        if revive_tx_id == 0 || target_peer_id == 0 || reviver_peer_id == 0 {
            return LifeEventDisposition::RejectedInvalidTransition;
        }
        if self.completed_revive_txs.contains(&revive_tx_id) {
            return LifeEventDisposition::RejectedDuplicateReviveTx;
        }
        if self.state_of(reviver_peer_id) != PeerLifeState::Alive
            || self.state_of(target_peer_id) == PeerLifeState::Alive
        {
            return LifeEventDisposition::RejectedInvalidTransition;
        }

        self.peer_states.insert(target_peer_id, PeerLifeState::Alive);
        // Immediately cancel any armed 1.2s DieForReal() timer for the revived peer.
        self.pending_death_epochs.remove(&target_peer_id);
        self.completed_revive_txs.insert(revive_tx_id);
        self.revive_tx_order.push_back(revive_tx_id);
        while self.revive_tx_order.len() > MAX_REVIVE_TX_HISTORY {
            if let Some(old) = self.revive_tx_order.pop_front() {
                self.completed_revive_txs.remove(&old);
            }
        }
        LifeEventDisposition::Applied
    }

    /// Arms a bounded `DieForReal()` final-death timer (e.g. 1.2s grace) only while `Downed`.
    /// Returns the monotonic `death_epoch` token required to execute final death.
    pub fn schedule_pending_final_death(
        &mut self,
        run_id: i32,
        incarnation: u32,
        peer_id: u32,
    ) -> Option<u64> {
        if run_id != self.run_id
            || incarnation != self.incarnation
            || self.state_of(peer_id) != PeerLifeState::Downed
        {
            return None;
        }
        let epoch = self.next_death_epoch;
        self.next_death_epoch = self.next_death_epoch.saturating_add(1);
        self.pending_death_epochs.insert(peer_id, epoch);
        Some(epoch)
    }

    /// Validates whether a delayed `DieForReal()` callback may still kill `peer_id`.
    /// Rejects if a partner revive arrived during the 1.2s window, state is no longer `Downed`,
    /// or the run/incarnation/death_epoch changed.
    pub fn confirm_final_death(
        &mut self,
        run_id: i32,
        incarnation: u32,
        peer_id: u32,
        death_epoch: u64,
    ) -> LifeEventDisposition {
        if run_id != self.run_id || incarnation != self.incarnation {
            return LifeEventDisposition::RejectedStaleRunOrIncarnation;
        }
        let armed = self.pending_death_epochs.get(&peer_id).copied();
        if self.state_of(peer_id) != PeerLifeState::Downed || armed != Some(death_epoch) {
            return LifeEventDisposition::RejectedCanceledByReviveOrStateChange;
        }
        self.pending_death_epochs.remove(&peer_id);
        self.peer_states.insert(peer_id, PeerLifeState::Dead);
        LifeEventDisposition::Applied
    }
}

// ============================================================================
// 3. P0: RoomClearBarrier (prevents premature door unlock during waves)
// ============================================================================

/// Tracks ALL active combat `Health` entities (not filtered by `UnitObject`) AND active
/// `EnemyRoundsBase` wave spawners so `ClearedRooms.Unstick()` never pops doors open mid-fight.
#[derive(Debug, Clone, Default)]
pub struct RoomClearBarrier {
    room_gen: u32,
    active_enemies: BTreeSet<u64>,
    active_wave_spawners: BTreeSet<u64>,
    last_combat_activity_ms: u64,
}

impl RoomClearBarrier {
    pub fn new(room_gen: u32, now_ms: u64) -> Self {
        Self {
            room_gen,
            active_enemies: BTreeSet::new(),
            active_wave_spawners: BTreeSet::new(),
            last_combat_activity_ms: now_ms,
        }
    }

    pub fn reset_room(&mut self, room_gen: u32, now_ms: u64) {
        self.room_gen = room_gen;
        self.active_enemies.clear();
        self.active_wave_spawners.clear();
        self.last_combat_activity_ms = now_ms;
    }

    pub fn register_enemy(&mut self, enemy_guid: u64, now_ms: u64) {
        self.active_enemies.insert(enemy_guid);
        self.last_combat_activity_ms = now_ms;
    }

    pub fn mark_enemy_dead(&mut self, enemy_guid: u64, now_ms: u64) {
        self.active_enemies.remove(&enemy_guid);
        self.last_combat_activity_ms = now_ms;
    }

    pub fn set_wave_spawner_active(&mut self, spawner_id: u64, active: bool, now_ms: u64) {
        if active {
            self.active_wave_spawners.insert(spawner_id);
        } else {
            self.active_wave_spawners.remove(&spawner_id);
        }
        self.last_combat_activity_ms = now_ms;
    }

    /// True ONLY when zero combat `Health` enemies AND zero `EnemyRoundsBase` waves remain.
    pub fn can_unlock_doors(&self) -> bool {
        self.active_enemies.is_empty() && self.active_wave_spawners.is_empty()
    }

    /// Bounded unstick fallback: NEVER overrides an active enemy or active wave spawner.
    pub fn can_unstick(&self, now_ms: u64, grace_ms: u64) -> bool {
        self.can_unlock_doors() && now_ms.saturating_sub(self.last_combat_activity_ms) >= grace_ms
    }
}

// ============================================================================
// 4. P1: PickupDedupArbiter (SharedPickups / TarotCustomTarget / RelicCustomTarget)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PickupKey {
    pub room_gen: u32,
    pub pickup_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickupClaimResult {
    Granted { winner_peer: u32 },
    DuplicateAlreadyClaimed { winner_peer: u32 },
}

/// Single-winner pickup / chest Tarot / Relic claim arbiter eliminating 2x same-frame duplication.
#[derive(Debug, Clone, Default)]
pub struct PickupDedupArbiter {
    claimed: BTreeMap<PickupKey, u32>,
    order: VecDeque<PickupKey>,
}

impl PickupDedupArbiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn claim(&mut self, key: PickupKey, peer_id: u32) -> PickupClaimResult {
        if let Some(&winner_peer) = self.claimed.get(&key) {
            return PickupClaimResult::DuplicateAlreadyClaimed { winner_peer };
        }
        self.claimed.insert(key, peer_id);
        self.order.push_back(key);
        while self.order.len() > MAX_PICKUP_HISTORY {
            if let Some(old) = self.order.pop_front() {
                self.claimed.remove(&old);
            }
        }
        PickupClaimResult::Granted {
            winner_peer: peer_id,
        }
    }
}

// ============================================================================
// 5. P1: AdditiveResourceHarvester (CultResources simultaneous chop/mine)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarvestCommit {
    pub structure_id: u64,
    pub progress_milli: i64,
    pub depleted: bool,
    pub grant_depletion_drop: bool,
}

#[derive(Debug, Clone)]
struct ResourceNode {
    max_progress_milli: i64,
    progress_milli: i64,
    depleted: bool,
    drop_granted: bool,
    seen_txs: BTreeSet<(u32, u64)>,
    tx_order: VecDeque<(u32, u64)>,
}

/// Additive idempotent tree/rock/lumber/mine harvester: simultaneous swings stack cleanly
/// instead of losing progress to `Progress - Brain.Data.Progress <= 0`.
#[derive(Debug, Clone, Default)]
pub struct AdditiveResourceHarvester {
    nodes: BTreeMap<u64, ResourceNode>,
}

impl AdditiveResourceHarvester {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_node(&mut self, structure_id: u64, max_progress_milli: i64) -> bool {
        if structure_id == 0 || max_progress_milli <= 0 {
            return false;
        }
        self.nodes.insert(
            structure_id,
            ResourceNode {
                max_progress_milli,
                progress_milli: 0,
                depleted: false,
                drop_granted: false,
                seen_txs: BTreeSet::new(),
                tx_order: VecDeque::new(),
            },
        );
        true
    }

    pub fn apply_harvest_hit(
        &mut self,
        structure_id: u64,
        peer_id: u32,
        harvest_seq: u64,
        delta_milli: i64,
    ) -> Option<HarvestCommit> {
        if peer_id == 0 || harvest_seq == 0 || delta_milli <= 0 {
            return None;
        }
        let node = self.nodes.get_mut(&structure_id)?;
        let tx = (peer_id, harvest_seq);
        if node.seen_txs.contains(&tx) || node.depleted {
            return None;
        }
        node.seen_txs.insert(tx);
        node.tx_order.push_back(tx);
        while node.tx_order.len() > MAX_HARVEST_TX_HISTORY {
            if let Some(old) = node.tx_order.pop_front() {
                node.seen_txs.remove(&old);
            }
        }

        node.progress_milli = (node.progress_milli + delta_milli).min(node.max_progress_milli);
        let depleted = node.progress_milli >= node.max_progress_milli;
        node.depleted = depleted;
        let grant_depletion_drop = if depleted && !node.drop_granted {
            node.drop_granted = true;
            true
        } else {
            false
        };

        Some(HarvestCommit {
            structure_id,
            progress_milli: node.progress_milli,
            depleted,
            grant_depletion_drop,
        })
    }
}

// ============================================================================
// 6. P1: SeasonWeatherAuthority (Woolhaven SeasonsManager sync)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeasonWeatherSnapshot {
    pub season_rev: u64,
    pub season_id: u8,
    pub weather_event_id: u8,
    pub winter_severity_milli: i32,
    pub season_timestamp_ms: u64,
}

/// Host-authoritative monotonic Woolhaven season & weather state (Blizzard/Heatwave/WinterSeverity).
#[derive(Debug, Clone, Default)]
pub struct SeasonWeatherAuthority {
    current: SeasonWeatherSnapshot,
}

impl SeasonWeatherAuthority {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> SeasonWeatherSnapshot {
        self.current
    }

    /// Host publishes a new season/weather state, incrementing `season_rev`.
    pub fn host_publish(
        &mut self,
        season_id: u8,
        weather_event_id: u8,
        winter_severity_milli: i32,
        season_timestamp_ms: u64,
    ) -> SeasonWeatherSnapshot {
        self.current = SeasonWeatherSnapshot {
            season_rev: self.current.season_rev.saturating_add(1),
            season_id,
            weather_event_id,
            winter_severity_milli,
            season_timestamp_ms,
        };
        self.current
    }

    /// Guest applies a host-authoritative snapshot; drops stale/reordered revisions or non-host sources.
    pub fn apply_host_snapshot(
        &mut self,
        from_host: bool,
        snap: SeasonWeatherSnapshot,
    ) -> bool {
        if !from_host || snap.season_rev <= self.current.season_rev {
            return false;
        }
        self.current = snap;
        true
    }
}


// ============================================================================
// Direct `multicult-protocol` (0x010E, 0x0309-0x030A, 0x060B-0x060D) Wire Bridges
// ============================================================================

impl RejoinHydrationGate {
    /// Applies a `RejoinCharacterAck` (`0x010E`) directly from `multicult-protocol`.
    pub fn apply_wire_ack(&mut self, ack: &multicult_protocol::RejoinCharacterAck) -> bool {
        let rev = ack.character_rev.max(1);
        self.mark_on_you_hydrated(ack.rejoin_incarnation, rev)
    }
}

impl CoopLifeArbiter {
    /// Applies a `CoopLifeEvt` (`0x0309`) directly from `multicult-protocol`.
    pub fn apply_wire_event(
        &mut self,
        evt: &multicult_protocol::CoopLifeEvt,
    ) -> LifeEventDisposition {
        use multicult_protocol::CoopLifeKind;
        let actor = evt.actor_peer_id as u32;
        match evt.life_kind {
            CoopLifeKind::Alive => {
                let d = self.apply_life_update(
                    evt.run_id,
                    evt.rejoin_incarnation,
                    actor,
                    PeerLifeState::Alive,
                );
                if d == LifeEventDisposition::Applied {
                    self.pending_death_epochs.remove(&actor);
                }
                d
            }
            CoopLifeKind::Down => self.apply_life_update(
                evt.run_id,
                evt.rejoin_incarnation,
                actor,
                PeerLifeState::Downed,
            ),
            CoopLifeKind::Dead => self.apply_life_update(
                evt.run_id,
                evt.rejoin_incarnation,
                actor,
                PeerLifeState::Dead,
            ),
            CoopLifeKind::ReviveIntent | CoopLifeKind::ReviveCommit => self.commit_revive(
                evt.run_id,
                evt.rejoin_incarnation,
                evt.revive_tx_id,
                actor,
                evt.reviver_peer_id as u32,
            ),
            CoopLifeKind::ReviveRejected => LifeEventDisposition::RejectedInvalidTransition,
        }
    }
}

impl RoomClearBarrier {
    /// Emits a wire-invariant-preserving `RoomClearBarrier` (`0x030A`).
    /// Guarantees `doors_unlocked` is true ONLY when `remaining_actors == 0 && wave_index == wave_total`.
    pub fn to_wire_barrier(
        &self,
        room_scope: multicult_protocol::RoomScope,
        authority_epoch: u32,
        wave_index: u16,
        wave_total: u16,
    ) -> multicult_protocol::RoomClearBarrier {
        let remaining_actors = self.active_enemies.len().min(u16::MAX as usize) as u16;
        let waves_complete = wave_index == wave_total && self.active_wave_spawners.is_empty();
        let doors_unlocked = remaining_actors == 0 && waves_complete;
        multicult_protocol::RoomClearBarrier {
            room_scope,
            authority_epoch,
            wave_index,
            wave_total,
            remaining_actors,
            doors_unlocked,
        }
    }
}

impl PickupDedupArbiter {
    /// Processes a `PickupClaimIntent` (`0x060C`) and returns an authoritative `PickupClaimCommit` (`0x060D`).
    /// Rejects stale rooms (`expected_room_gen`) and deduplicates simultaneous claims by `(room_gen, claim_tx_id)`.
    pub fn process_wire_intent(
        &mut self,
        expected_room_gen: u32,
        intent: &multicult_protocol::PickupClaimIntent,
    ) -> multicult_protocol::PickupClaimCommit {
        use multicult_protocol::{PickupClaimCommit, PickupClaimStatus};
        if intent.room_scope.room_gen != expected_room_gen {
            return PickupClaimCommit {
                room_scope: intent.room_scope.clone(),
                claim_tx_id: intent.claim_tx_id,
                winner_peer_id: 0,
                source_kind: intent.source_kind,
                item_type: intent.item_type,
                quantity: 0,
                status: PickupClaimStatus::StaleRoomRejected,
            };
        }
        let key = PickupKey {
            room_gen: intent.room_scope.room_gen,
            pickup_id: intent.claim_tx_id,
        };
        match self.claim(key, intent.claimant_peer_id as u32) {
            PickupClaimResult::Granted { winner_peer } => PickupClaimCommit {
                room_scope: intent.room_scope.clone(),
                claim_tx_id: intent.claim_tx_id,
                winner_peer_id: winner_peer as u8,
                source_kind: intent.source_kind,
                item_type: intent.item_type,
                quantity: intent.quantity,
                status: PickupClaimStatus::Granted,
            },
            PickupClaimResult::DuplicateAlreadyClaimed { winner_peer } => {
                let status = if winner_peer == intent.claimant_peer_id as u32 {
                    PickupClaimStatus::DuplicateRejected
                } else {
                    PickupClaimStatus::AlreadyClaimed
                };
                PickupClaimCommit {
                    room_scope: intent.room_scope.clone(),
                    claim_tx_id: intent.claim_tx_id,
                    winner_peer_id: winner_peer as u8,
                    source_kind: intent.source_kind,
                    item_type: intent.item_type,
                    quantity: 0,
                    status,
                }
            }
        }
    }
}

impl SeasonWeatherAuthority {
    /// Applies a host-authoritative `SeasonWeatherSync` (`0x060B`) directly from `multicult-protocol`.
    pub fn apply_wire_sync(
        &mut self,
        from_host: bool,
        sync: &multicult_protocol::SeasonWeatherSync,
    ) -> bool {
        if !sync.season_timestamp.is_finite() || !sync.weather_end_timestamp.is_finite() {
            return false;
        }
        let season_id = (sync.season as i8).wrapping_add(1) as u8;
        let snap = SeasonWeatherSnapshot {
            season_rev: sync.cult_epoch as u64,
            season_id,
            weather_event_id: sync.weather_event as u8,
            winter_severity_milli: sync.winter_severity.saturating_mul(1000),
            season_timestamp_ms: (sync.season_timestamp.max(0.0) * 1000.0) as u64,
        };
        self.apply_host_snapshot(from_host, snap)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p0_rejoin_slow_load_over_5s_cannot_wipe_guest_character_stats() {
        let mut guest_gate = RejoinHydrationGate::new();
        let mut host_gate = RejoinHydrationGate::new();

        assert!(guest_gate.begin_rejoin_incarnation(2));
        assert!(host_gate.begin_rejoin_incarnation(2));

        // At t=5s, OnYou has NOT arrived yet: guest must not emit zeroed CharacterFields,
        // and even if a rogue packet arrived, host rejects it.
        assert!(!guest_gate.can_guest_emit_character(2));
        assert_eq!(
            host_gate.validate_host_accept_character(2, 0),
            RejoinWriteDisposition::RejectedAwaitingOnYouHydration
        );

        // OnYou arrives with snapshot_rev=14 -> both sides hydrated, TellCharacter now allowed.
        assert!(host_gate.mark_on_you_hydrated(2, 14));
        assert!(guest_gate.mark_on_you_hydrated(2, 14));
        assert!(guest_gate.can_guest_emit_character(2));
        assert_eq!(
            host_gate.validate_host_accept_character(2, 14),
            RejoinWriteDisposition::Accepted
        );
        // Stale incarnation 1 packet arriving late is fenced.
        assert_eq!(
            host_gate.validate_host_accept_character(1, 14),
            RejoinWriteDisposition::RejectedStaleIncarnation
        );
    }

    #[test]
    fn p0_coop_life_fences_late_cross_run_death_and_dedups_revive_tx() {
        let mut life = CoopLifeArbiter::new(42, 3);
        assert_eq!(
            life.apply_life_update(42, 3, 2, PeerLifeState::Downed),
            LifeEventDisposition::Applied
        );

        // Late Life.Dead from previous run (41) or incarnation (2) is dropped.
        assert_eq!(
            life.apply_life_update(41, 3, 1, PeerLifeState::Dead),
            LifeEventDisposition::RejectedStaleRunOrIncarnation
        );
        assert_eq!(
            life.apply_life_update(42, 2, 1, PeerLifeState::Dead),
            LifeEventDisposition::RejectedStaleRunOrIncarnation
        );
        assert_eq!(life.state_of(1), PeerLifeState::Alive);

        // Revive tx commits once; duplicate replay is rejected cleanly.
        assert_eq!(
            life.commit_revive(42, 3, 900, 2, 1),
            LifeEventDisposition::Applied
        );
        assert_eq!(life.state_of(2), PeerLifeState::Alive);
        assert_eq!(
            life.commit_revive(42, 3, 900, 2, 1),
            LifeEventDisposition::RejectedDuplicateReviveTx
        );

        // Reproduce CoopLife.cs:172-195 bug: peer 2 goes Downed, StartDying() arms 1.2s DieForReal(),
        // partner revives peer 2 before 1.2s elapses -> delayed DieForReal() MUST be canceled!
        assert_eq!(
            life.apply_life_update(42, 3, 2, PeerLifeState::Downed),
            LifeEventDisposition::Applied
        );
        let death_epoch = life.schedule_pending_final_death(42, 3, 2).unwrap();
        assert_eq!(
            life.commit_revive(42, 3, 901, 2, 1),
            LifeEventDisposition::Applied
        );
        assert_eq!(
            life.confirm_final_death(42, 3, 2, death_epoch),
            LifeEventDisposition::RejectedCanceledByReviveOrStateChange
        );
        assert_eq!(life.state_of(2), PeerLifeState::Alive);
    }

    #[test]
    fn p0_room_clear_barrier_holds_doors_closed_across_10s_wave_gap_and_non_unitobject_enemy() {
        let mut barrier = RoomClearBarrier::new(7, 1_000);
        barrier.set_wave_spawner_active(1, true, 1_000);
        barrier.register_enemy(500, 1_000);

        // Wave 1 enemy dies, leaving 0 live enemies during a 10s wave gap -> doors MUST stay locked!
        barrier.mark_enemy_dead(500, 2_000);
        assert!(!barrier.can_unlock_doors());
        assert!(!barrier.can_unstick(12_000, 8_000));

        // Wave 2 spawns a non-UnitObject child-hitbox enemy, wave spawner finishes, enemy still alive.
        barrier.register_enemy(501, 12_500);
        barrier.set_wave_spawner_active(1, false, 12_500);
        assert!(!barrier.can_unlock_doors());

        // Final enemy dies -> room unlocks immediately.
        barrier.mark_enemy_dead(501, 14_000);
        assert!(barrier.can_unlock_doors());
        assert!(barrier.can_unstick(22_000, 8_000));
    }

    #[test]
    fn p1_same_frame_pickup_and_simultaneous_harvest_and_woolhaven_blizzard() {
        // 1. Same-frame floor drop / chest Tarot / Relic claim grants strictly once.
        let mut pickups = PickupDedupArbiter::new();
        let drop_key = PickupKey {
            room_gen: 3,
            pickup_id: 777,
        };
        assert_eq!(
            pickups.claim(drop_key, 1),
            PickupClaimResult::Granted { winner_peer: 1 }
        );
        assert_eq!(
            pickups.claim(drop_key, 2),
            PickupClaimResult::DuplicateAlreadyClaimed { winner_peer: 1 }
        );

        // 2. Simultaneous tree-chopping swings (40 + 40 + 30 on 100) stack cleanly with single drop.
        let mut harvester = AdditiveResourceHarvester::new();
        assert!(harvester.register_node(88, 100_000));
        let h1 = harvester.apply_harvest_hit(88, 1, 1, 40_000).unwrap();
        let h2 = harvester.apply_harvest_hit(88, 2, 1, 40_000).unwrap();
        assert_eq!(h1.progress_milli, 40_000);
        assert_eq!(h2.progress_milli, 80_000);
        assert!(!h2.depleted);
        // Duplicate seq replay ignored.
        assert!(harvester.apply_harvest_hit(88, 2, 1, 40_000).is_none());
        let h3 = harvester.apply_harvest_hit(88, 1, 2, 30_000).unwrap();
        assert!(h3.depleted);
        assert!(h3.grant_depletion_drop);
        // Further swings after depletion do not double-grant drops.
        assert!(harvester.apply_harvest_hit(88, 2, 2, 30_000).is_none());

        // 3. Woolhaven season & blizzard sync rejects guest spoofing and stale revisions.
        let mut host_weather = SeasonWeatherAuthority::new();
        let mut guest_weather = SeasonWeatherAuthority::new();
        let s1 = host_weather.host_publish(3, 1, 2_500, 50_000); // Winter + Blizzard
        let s2 = host_weather.host_publish(3, 2, 4_000, 90_000); // Severe Blizzard
        assert!(!guest_weather.apply_host_snapshot(false, s1));
        assert!(guest_weather.apply_host_snapshot(true, s2));
        assert!(!guest_weather.apply_host_snapshot(true, s1)); // Stale s1 dropped
        assert_eq!(guest_weather.current(), s2);
    }

    #[test]
    fn mc018_wire_bridges_cover_0x010e_0x0309_0x030a_0x060b_0x060c_0x060d() {
        use multicult_protocol::{
            CoopLifeEvt, CoopLifeKind, PickupClaimIntent, PickupClaimStatus, PickupSourceKind,
            RejoinCharacterAck, RoomScope, SeasonWeatherSync, WoolhavenSeason,
            WoolhavenWeatherEvent,
        };

        let mut gate = RejoinHydrationGate::new();
        assert!(gate.begin_rejoin_incarnation(4));
        assert!(gate.apply_wire_ack(&RejoinCharacterAck {
            session_id: 99,
            guest_peer_id: 2,
            rejoin_incarnation: 4,
            has_existing_character: true,
            character_rev: 21,
        }));
        assert!(gate.can_guest_emit_character(4));

        let mut life = CoopLifeArbiter::new(55, 4);
        assert_eq!(
            life.apply_wire_event(&CoopLifeEvt {
                run_id: 55,
                actor_peer_id: 2,
                rejoin_incarnation: 4,
                life_kind: CoopLifeKind::Down,
                revive_tx_id: 0,
                reviver_peer_id: 0,
                hearts_paid: 0,
            }),
            LifeEventDisposition::Applied
        );
        let death_epoch = life.schedule_pending_final_death(55, 4, 2).unwrap();
        assert_eq!(
            life.apply_wire_event(&CoopLifeEvt {
                run_id: 55,
                actor_peer_id: 2,
                rejoin_incarnation: 4,
                life_kind: CoopLifeKind::ReviveCommit,
                revive_tx_id: 700,
                reviver_peer_id: 1,
                hearts_paid: 1,
            }),
            LifeEventDisposition::Applied
        );
        assert_eq!(
            life.confirm_final_death(55, 4, 2, death_epoch),
            LifeEventDisposition::RejectedCanceledByReviveOrStateChange
        );

        let scope = RoomScope {
            session_id: 99,
            run_id: 55,
            floor_index: 1,
            room_x: 2,
            room_y: -1,
            room_gen: 9,
            owner_epoch: 3,
        };
        let mut barrier = RoomClearBarrier::new(9, 100);
        barrier.set_wave_spawner_active(1, true, 100);
        let locked = barrier.to_wire_barrier(scope.clone(), 3, 1, 2);
        assert!(!locked.doors_unlocked);
        barrier.set_wave_spawner_active(1, false, 200);
        let unlocked = barrier.to_wire_barrier(scope.clone(), 3, 2, 2);
        assert!(unlocked.doors_unlocked);

        let mut pickups = PickupDedupArbiter::new();
        let intent = PickupClaimIntent {
            room_scope: scope.clone(),
            claimant_peer_id: 1,
            claim_tx_id: 808,
            source_kind: PickupSourceKind::TarotCustomTarget,
            item_type: 12,
            quantity: 1,
            pos_x: 1.0,
            pos_y: 2.0,
        };
        let c1 = pickups.process_wire_intent(9, &intent);
        assert_eq!(c1.status, PickupClaimStatus::Granted);
        let mut intent2 = intent.clone();
        intent2.claimant_peer_id = 2;
        let c2 = pickups.process_wire_intent(9, &intent2);
        assert_eq!(c2.status, PickupClaimStatus::AlreadyClaimed);
        assert_eq!(c2.winner_peer_id, 1);

        let mut weather = SeasonWeatherAuthority::new();
        assert!(weather.apply_wire_sync(
            true,
            &SeasonWeatherSync {
                session_id: 99,
                cult_epoch: 5,
                season: WoolhavenSeason::Winter,
                weather_event: WoolhavenWeatherEvent::Blizzard,
                season_timestamp: 42.5,
                weather_end_timestamp: 90.0,
                winter_severity: 3,
            }
        ));
        assert_eq!(weather.current().season_rev, 5);
    }
}