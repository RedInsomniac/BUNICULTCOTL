//! MC-014: Authoritative map progression and room-stop identity arbiter.
//!
//! Eliminates `MapSync.Stop` drift (e.g. host `Dungeon2#2.3.2@2,-2` vs guest
//! `Dungeon2#2.3.3@2,-2` on the same run) by replacing unconditional local
//! `AddNodeToPath` postfix increments with host-authoritative
//! `(run_id, layout_ver, layer, floor, path_step, node_x, node_y, node_seed)`.
//!
//! Preserves `path_step` (`Stop`) inside canonical room identity so resource
//! and follower stops sharing a floor remain distinct. Pure deterministic
//! state machine: zero I/O, threads, wall-clock, Unity, or Steam dependencies.

use std::collections::{BTreeMap, VecDeque};

use crate::HOST_PEER_ID;

/// Maximum deduplicated pick transaction IDs retained per arbiter (FIFO bounded).
pub const MAX_MAP_TX_HISTORY: usize = 256;

/// Maximum committed stop history entries retained for bounded memory.
pub const MAX_MAP_STOP_HISTORY: usize = 128;

/// Discrete node coordinate on the adventure map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MapNodeCoord {
    pub x: i16,
    pub y: i16,
}

impl MapNodeCoord {
    pub const fn new(x: i16, y: i16) -> Self {
        Self { x, y }
    }
}

/// Authoritative canonical map/room identity for a run stop.
///
/// Retains `path_step` (`Stop`) alongside `(layer, floor, node, node_seed)` so
/// distinct resource/follower stops on the same floor never alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MapCanonicalPlace {
    pub run_id: i32,
    pub layout_ver: u32,
    pub layer: u16,
    pub floor: u16,
    pub path_step: u16,
    pub node: MapNodeCoord,
    pub node_seed: u64,
}

impl MapCanonicalPlace {
    /// Formats the logical place key (`#<layer>.<floor>.<path_step>@<x>,<y>`).
    pub fn logical_key(&self) -> String {
        format!(
            "#{}.{}.{}@{},{}",
            self.layer, self.floor, self.path_step, self.node.x, self.node.y
        )
    }
}

/// Pick intent submitted by host or guest when selecting a map node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapPickReq {
    pub run_id: i32,
    pub layout_ver: u32,
    pub expected_step: u16,
    pub pick_tx_id: u64,
    pub actor_peer: u8,
    pub node: MapNodeCoord,
}

/// Outcome of host map-pick arbitration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapPickStatus {
    /// Pick committed and advanced `path_step` by 1.
    Committed,
    /// Duplicate `pick_tx_id`, no-op callback, or already-committed node; `path_step` unchanged.
    DuplicateIdempotent,
    /// Simultaneous or late conflicting pick; caller must reconcile to the winning commit.
    ConflictResolvedToWinner,
    /// Rejected because `run_id` does not match the active run.
    RejectedStaleRun,
    /// Rejected because `layout_ver` does not match the active map layout.
    RejectedStaleLayout,
    /// Rejected because `expected_step` is ahead of the authoritative step.
    RejectedFutureStep,
}

/// Host-authoritative pick commit broadcast to both peers (`0x0108 MAP_PICK_COMMIT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapPickCommit {
    pub run_id: i32,
    pub layout_ver: u32,
    pub layer: u16,
    pub floor: u16,
    pub new_step: u16,
    pub winner_tx_id: u64,
    pub winner_peer: u8,
    pub node: MapNodeCoord,
    pub node_seed: u64,
    pub status: MapPickStatus,
}

impl MapPickCommit {
    pub fn place(&self) -> MapCanonicalPlace {
        MapCanonicalPlace {
            run_id: self.run_id,
            layout_ver: self.layout_ver,
            layer: self.layer,
            floor: self.floor,
            path_step: self.new_step,
            node: self.node,
            node_seed: self.node_seed,
        }
    }
}

/// Reason two peers failed the pre-combat map/stop identity gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapDivergenceReason {
    RunMismatch,
    LayoutVersionMismatch,
    LayerOrFloorMismatch,
    PathStepMismatch,
    NodeCoordMismatch,
    NodeSeedMismatch,
}

/// Explicit reconciliation directive sent to a diverged peer (`0x010A MAP_DIVERGENCE_RECONCILE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapReconcileDirective {
    pub reason: MapDivergenceReason,
    pub authoritative: MapCanonicalPlace,
}

/// Result of checking whether a peer is aligned before shared combat starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapGateCheck {
    Aligned,
    Diverged(MapReconcileDirective),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingPick {
    req: MapPickReq,
    node_seed: u64,
    submitted_ms: u64,
}

/// Deterministic map-progression arbiter for host and guest peers.
#[derive(Debug, Clone)]
pub struct MapPathArbiter {
    is_host: bool,
    current: MapCanonicalPlace,
    last_winner_tx_id: u64,
    last_winner_peer: u8,
    pending: Option<PendingPick>,
    seen_tx: BTreeMap<u64, MapPickCommit>,
    tx_order: VecDeque<u64>,
    stop_history: VecDeque<MapCanonicalPlace>,
}

impl MapPathArbiter {
    /// Creates a new arbiter anchored at the initial run/floor map state.
    pub fn new(is_host: bool, initial: MapCanonicalPlace) -> Self {
        let mut stop_history = VecDeque::with_capacity(16);
        stop_history.push_back(initial);
        Self {
            is_host,
            current: initial,
            last_winner_tx_id: 0,
            last_winner_peer: HOST_PEER_ID,
            pending: None,
            seen_tx: BTreeMap::new(),
            tx_order: VecDeque::new(),
            stop_history,
        }
    }

    pub fn current_place(&self) -> MapCanonicalPlace {
        self.current
    }

    pub fn is_host(&self) -> bool {
        self.is_host
    }

    pub fn stop_history(&self) -> &VecDeque<MapCanonicalPlace> {
        &self.stop_history
    }

    pub fn has_pending_pick(&self) -> bool {
        self.pending.is_some()
    }

    /// Host advances to a new dungeon floor/layer with a fresh `layout_ver` and resets `path_step` to 0.
    pub fn advance_floor(
        &mut self,
        layer: u16,
        floor: u16,
        new_layout_ver: u32,
        start_node: MapNodeCoord,
        start_seed: u64,
    ) -> MapCanonicalPlace {
        self.current = MapCanonicalPlace {
            run_id: self.current.run_id,
            layout_ver: new_layout_ver,
            layer,
            floor,
            path_step: 0,
            node: start_node,
            node_seed: start_seed,
        };
        self.pending = None;
        self.record_history(self.current);
        self.current
    }

    /// Host stages a pending pick when arbitrating a simultaneous pick window.
    ///
    /// At most one pending pick is active for `current.path_step`. If a guest pick
    /// is pending and a host pick arrives for the same step, the host pick wins
    /// deterministically; otherwise the first valid pending pick is retained.
    pub fn stage_pending_pick(
        &mut self,
        req: MapPickReq,
        node_seed: u64,
        now_ms: u64,
    ) -> Result<(), MapPickCommit> {
        if let Some(early) = self.validate_preconditions(&req, true) {
            return Err(early);
        }
        match self.pending {
            None => {
                self.pending = Some(PendingPick {
                    req,
                    node_seed,
                    submitted_ms: now_ms,
                });
                Ok(())
            }
            Some(existing) if existing.req.pick_tx_id == req.pick_tx_id => Ok(()),
            Some(existing) => {
                // Deterministic single-pick conflict resolution: host wins simultaneous tie.
                if req.actor_peer == HOST_PEER_ID && existing.req.actor_peer != HOST_PEER_ID {
                    self.pending = Some(PendingPick {
                        req,
                        node_seed,
                        submitted_ms: now_ms,
                    });
                    Ok(())
                } else {
                    Err(MapPickCommit {
                        run_id: self.current.run_id,
                        layout_ver: self.current.layout_ver,
                        layer: self.current.layer,
                        floor: self.current.floor,
                        new_step: self.current.path_step,
                        winner_tx_id: existing.req.pick_tx_id,
                        winner_peer: existing.req.actor_peer,
                        node: existing.req.node,
                        node_seed: existing.node_seed,
                        status: MapPickStatus::ConflictResolvedToWinner,
                    })
                }
            }
        }
    }

    /// Host commits the currently staged pending pick (if `mutated_actual_path` is true).
    pub fn commit_pending_pick(&mut self, mutated_actual_path: bool) -> Option<MapPickCommit> {
        let pending = self.pending.take()?;
        let _ = pending.submitted_ms;
        Some(self.submit_pick(pending.req, mutated_actual_path, pending.node_seed))
    }

    /// Host-authoritative pick arbitration and idempotent step commit.
    ///
    /// - `mutated_actual_path == false` (no-op `AddNodeToPath` callback) NEVER increments `path_step`.
    /// - Duplicate `pick_tx_id` or repeated pick of the already-current `(step, node)` NEVER increments `path_step`.
    /// - Stale `expected_step < current.path_step` (late or losing simultaneous pick) returns
    ///   `ConflictResolvedToWinner` carrying the canonical host commit so the peer reconciles.
    pub fn submit_pick(
        &mut self,
        req: MapPickReq,
        mutated_actual_path: bool,
        node_seed: u64,
    ) -> MapPickCommit {
        if let Some(early) = self.validate_preconditions(&req, mutated_actual_path) {
            return early;
        }

        // Valid real path mutation at expected_step == current.path_step:
        self.pending = None;
        let next_step = self.current.path_step.saturating_add(1);
        self.current = MapCanonicalPlace {
            run_id: self.current.run_id,
            layout_ver: self.current.layout_ver,
            layer: self.current.layer,
            floor: self.current.floor,
            path_step: next_step,
            node: req.node,
            node_seed,
        };
        self.last_winner_tx_id = req.pick_tx_id;
        self.last_winner_peer = req.actor_peer;
        self.record_history(self.current);

        let commit = MapPickCommit {
            run_id: self.current.run_id,
            layout_ver: self.current.layout_ver,
            layer: self.current.layer,
            floor: self.current.floor,
            new_step: self.current.path_step,
            winner_tx_id: req.pick_tx_id,
            winner_peer: req.actor_peer,
            node: self.current.node,
            node_seed: self.current.node_seed,
            status: MapPickStatus::Committed,
        };
        self.record_tx(req.pick_tx_id, commit);
        commit
    }

    /// Resolves two simultaneous conflicting picks deterministically on the host.
    ///
    /// Returns `(winner_commit, loser_reconcile_commit)`. Host pick wins a tie;
    /// if both are from the same role, lower `pick_tx_id` wins.
    pub fn resolve_simultaneous_picks(
        &mut self,
        first: MapPickReq,
        first_seed: u64,
        second: MapPickReq,
        second_seed: u64,
    ) -> (MapPickCommit, MapPickCommit) {
        let first_wins = match (first.actor_peer == HOST_PEER_ID, second.actor_peer == HOST_PEER_ID) {
            (true, false) => true,
            (false, true) => false,
            _ => first.pick_tx_id <= second.pick_tx_id,
        };
        if first_wins {
            let win = self.submit_pick(first, true, first_seed);
            let lose = self.submit_pick(second, true, second_seed);
            (win, lose)
        } else {
            let win = self.submit_pick(second, true, second_seed);
            let lose = self.submit_pick(first, true, first_seed);
            (win, lose)
        }
    }

    /// Guest (or reconnecting peer) applies an authoritative `MapPickCommit` from host.
    ///
    /// Never locally increments `path_step` on its own; strictly adopts host's
    /// `(layout_ver, layer, floor, new_step, node, node_seed)`. Returns `Ok(true)` if
    /// local state changed, `Ok(false)` if idempotent duplicate, or `Err(reason)` if stale.
    pub fn apply_host_commit(&mut self, commit: &MapPickCommit) -> Result<bool, MapDivergenceReason> {
        if commit.run_id != self.current.run_id {
            return Err(MapDivergenceReason::RunMismatch);
        }
        if commit.layout_ver < self.current.layout_ver {
            return Err(MapDivergenceReason::LayoutVersionMismatch);
        }
        let target = commit.place();
        if target == self.current {
            return Ok(false);
        }
        if commit.layout_ver == self.current.layout_ver && commit.new_step < self.current.path_step {
            return Err(MapDivergenceReason::PathStepMismatch);
        }
        self.current = target;
        self.last_winner_tx_id = commit.winner_tx_id;
        self.last_winner_peer = commit.winner_peer;
        self.pending = None;
        self.record_history(self.current);
        Ok(true)
    }

    /// Reconciles a diverged guest unconditionally to the host's verified `MapReconcileDirective`.
    pub fn apply_reconcile_directive(&mut self, directive: &MapReconcileDirective) {
        self.current = directive.authoritative;
        self.pending = None;
        self.record_history(self.current);
    }

    /// Hard pre-combat gate: verifies that `peer_place` matches the host's canonical
    /// `(run_id, layout_ver, layer, floor, path_step, node, node_seed)` before shared combat starts.
    ///
    /// Never silently treats `#2.3.2@2,-2` and `#2.3.3@2,-2` (or same coords with different
    /// generation/seed) as the same room.
    pub fn check_combat_gate(&self, peer_place: &MapCanonicalPlace) -> MapGateCheck {
        let reason = if peer_place.run_id != self.current.run_id {
            Some(MapDivergenceReason::RunMismatch)
        } else if peer_place.layout_ver != self.current.layout_ver {
            Some(MapDivergenceReason::LayoutVersionMismatch)
        } else if peer_place.layer != self.current.layer || peer_place.floor != self.current.floor {
            Some(MapDivergenceReason::LayerOrFloorMismatch)
        } else if peer_place.path_step != self.current.path_step {
            Some(MapDivergenceReason::PathStepMismatch)
        } else if peer_place.node != self.current.node {
            Some(MapDivergenceReason::NodeCoordMismatch)
        } else if peer_place.node_seed != self.current.node_seed {
            Some(MapDivergenceReason::NodeSeedMismatch)
        } else {
            None
        };

        match reason {
            None => MapGateCheck::Aligned,
            Some(reason) => MapGateCheck::Diverged(MapReconcileDirective {
                reason,
                authoritative: self.current,
            }),
        }
    }

    fn validate_preconditions(
        &self,
        req: &MapPickReq,
        mutated_actual_path: bool,
    ) -> Option<MapPickCommit> {
        if req.run_id != self.current.run_id {
            return Some(self.snapshot_commit(MapPickStatus::RejectedStaleRun));
        }
        if req.layout_ver != self.current.layout_ver {
            return Some(self.snapshot_commit(MapPickStatus::RejectedStaleLayout));
        }
        if let Some(prev) = self.seen_tx.get(&req.pick_tx_id) {
            let mut dup = *prev;
            dup.status = MapPickStatus::DuplicateIdempotent;
            return Some(dup);
        }
        if !mutated_actual_path {
            return Some(self.snapshot_commit(MapPickStatus::DuplicateIdempotent));
        }
        if req.expected_step == self.current.path_step && req.node == self.current.node {
            return Some(self.snapshot_commit(MapPickStatus::DuplicateIdempotent));
        }
        if req.expected_step < self.current.path_step {
            return Some(self.snapshot_commit(MapPickStatus::ConflictResolvedToWinner));
        }
        if req.expected_step > self.current.path_step {
            return Some(self.snapshot_commit(MapPickStatus::RejectedFutureStep));
        }
        None
    }

    fn snapshot_commit(&self, status: MapPickStatus) -> MapPickCommit {
        MapPickCommit {
            run_id: self.current.run_id,
            layout_ver: self.current.layout_ver,
            layer: self.current.layer,
            floor: self.current.floor,
            new_step: self.current.path_step,
            winner_tx_id: self.last_winner_tx_id,
            winner_peer: self.last_winner_peer,
            node: self.current.node,
            node_seed: self.current.node_seed,
            status,
        }
    }

    fn record_tx(&mut self, tx_id: u64, commit: MapPickCommit) {
        if self.seen_tx.contains_key(&tx_id) {
            return;
        }
        if self.tx_order.len() >= MAX_MAP_TX_HISTORY {
            if let Some(oldest) = self.tx_order.pop_front() {
                self.seen_tx.remove(&oldest);
            }
        }
        self.tx_order.push_back(tx_id);
        self.seen_tx.insert(tx_id, commit);
    }

    fn record_history(&mut self, place: MapCanonicalPlace) {
        if self.stop_history.back() == Some(&place) {
            return;
        }
        if self.stop_history.len() >= MAX_MAP_STOP_HISTORY {
            self.stop_history.pop_front();
        }
        self.stop_history.push_back(place);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_place(path_step: u16, x: i16, y: i16, seed: u64) -> MapCanonicalPlace {
        MapCanonicalPlace {
            run_id: -1078315589,
            layout_ver: 1,
            layer: 2,
            floor: 3,
            path_step,
            node: MapNodeCoord::new(x, y),
            node_seed: seed,
        }
    }

    #[test]
    fn mc014_duplicate_and_noop_callbacks_never_increment_stop() {
        let mut host = MapPathArbiter::new(true, base_place(1, 3, 1, 0xA1));
        let req = MapPickReq {
            run_id: -1078315589,
            layout_ver: 1,
            expected_step: 1,
            pick_tx_id: 101,
            actor_peer: HOST_PEER_ID,
            node: MapNodeCoord::new(3, 2),
        };

        // No-op AddNodeToPath callback (path.Count did not change) must NOT increment path_step.
        let noop = host.submit_pick(req, false, 0xA2);
        assert_eq!(noop.status, MapPickStatus::DuplicateIdempotent);
        assert_eq!(host.current_place().path_step, 1);

        // Real mutation commits once -> step 2.
        let ok = host.submit_pick(req, true, 0xA2);
        assert_eq!(ok.status, MapPickStatus::Committed);
        assert_eq!(ok.new_step, 2);
        assert_eq!(host.current_place().logical_key(), "#2.3.2@3,2");

        // Exact duplicate tx_id is idempotent -> still step 2.
        let dup_tx = host.submit_pick(req, true, 0xA2);
        assert_eq!(dup_tx.status, MapPickStatus::DuplicateIdempotent);
        assert_eq!(host.current_place().path_step, 2);

        // Duplicate callback with new tx_id for the already-committed node -> still step 2.
        let dup_node = host.submit_pick(
            MapPickReq {
                expected_step: 2,
                pick_tx_id: 102,
                ..req
            },
            true,
            0xA2,
        );
        assert_eq!(dup_node.status, MapPickStatus::DuplicateIdempotent);
        assert_eq!(host.current_place().path_step, 2);
    }

    #[test]
    fn mc014_simultaneous_conflicting_picks_resolve_to_single_winner() {
        let initial = base_place(1, 3, 1, 0x100);
        let mut host = MapPathArbiter::new(true, initial);
        let mut guest = MapPathArbiter::new(false, initial);

        let host_pick = MapPickReq {
            run_id: initial.run_id,
            layout_ver: 1,
            expected_step: 1,
            pick_tx_id: 201,
            actor_peer: HOST_PEER_ID,
            node: MapNodeCoord::new(3, 2),
        };
        let guest_pick = MapPickReq {
            run_id: initial.run_id,
            layout_ver: 1,
            expected_step: 1,
            pick_tx_id: 202,
            actor_peer: 2,
            node: MapNodeCoord::new(1, 3),
        };

        let (win, lose) = host.resolve_simultaneous_picks(guest_pick, 0x222, host_pick, 0x111);
        assert_eq!(win.status, MapPickStatus::Committed);
        assert_eq!(win.winner_peer, HOST_PEER_ID);
        assert_eq!(win.node, MapNodeCoord::new(3, 2));
        assert_eq!(win.new_step, 2);

        assert_eq!(lose.status, MapPickStatus::ConflictResolvedToWinner);
        assert_eq!(lose.winner_tx_id, 201);
        assert_eq!(lose.node, MapNodeCoord::new(3, 2));
        assert_eq!(lose.new_step, 2);

        // Guest applies the authoritative commit and aligns before combat.
        assert_eq!(guest.apply_host_commit(&lose), Ok(true));
        assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
    }

    #[test]
    fn mc014_live_repro_step_2_vs_step_3_same_coords_rejected_and_reconciled() {
        // Exact live repro from 2026-12-27 22:11 ET:
        // Host Dungeon2#2.3.2@2,-2 vs Guest Dungeon2#2.3.3@2,-2 on run -1078315589.
        let host_place = base_place(2, 2, -2, 0xBEEF);
        let guest_drifted = base_place(3, 2, -2, 0xBEEF);
        let host = MapPathArbiter::new(true, host_place);
        let mut guest = MapPathArbiter::new(false, guest_drifted);

        // Hard gate MUST reject silent shared combat.
        let gate = host.check_combat_gate(&guest.current_place());
        let directive = match gate {
            MapGateCheck::Diverged(d) => d,
            MapGateCheck::Aligned => panic!("expected PathStepMismatch divergence"),
        };
        assert_eq!(directive.reason, MapDivergenceReason::PathStepMismatch);
        assert_eq!(directive.authoritative.logical_key(), "#2.3.2@2,-2");

        // After applying reconcile directive, both peers align for genuine dual combat.
        guest.apply_reconcile_directive(&directive);
        assert_eq!(guest.current_place().logical_key(), "#2.3.2@2,-2");
        assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
    }

    #[test]
    fn mc014_resource_and_follower_stops_on_same_floor_stay_distinct() {
        let mut host = MapPathArbiter::new(true, base_place(0, 0, 0, 0x10));
        let stop1 = host.submit_pick(
            MapPickReq {
                run_id: -1078315589,
                layout_ver: 1,
                expected_step: 0,
                pick_tx_id: 301,
                actor_peer: HOST_PEER_ID,
                node: MapNodeCoord::new(1, 1), // resource stop
            },
            true,
            0x11,
        );
        let stop2 = host.submit_pick(
            MapPickReq {
                run_id: -1078315589,
                layout_ver: 1,
                expected_step: 1,
                pick_tx_id: 302,
                actor_peer: 2,
                node: MapNodeCoord::new(1, 2), // follower stop on same floor
            },
            true,
            0x12,
        );
        assert_eq!(stop1.new_step, 1);
        assert_eq!(stop2.new_step, 2);
        assert_ne!(stop1.place().logical_key(), stop2.place().logical_key());
        assert_eq!(host.stop_history().len(), 3);
    }

    #[test]
    fn mc014_same_coord_different_generation_and_floor_progression_reconnect() {
        let mut host = MapPathArbiter::new(true, base_place(2, 2, -2, 0xAAA1));
        let guest_diff_gen = base_place(2, 2, -2, 0xBBB2);

        // Same coords & step, different generation/seed -> must NOT align.
        match host.check_combat_gate(&guest_diff_gen) {
            MapGateCheck::Diverged(d) => assert_eq!(d.reason, MapDivergenceReason::NodeSeedMismatch),
            MapGateCheck::Aligned => panic!("expected NodeSeedMismatch"),
        }

        // Floor progression bumps layout_ver and resets path_step to 0.
        let floor4 = host.advance_floor(2, 4, 2, MapNodeCoord::new(0, 0), 0xF004);
        assert_eq!(floor4.path_step, 0);
        assert_eq!(floor4.layout_ver, 2);

        // Reconnecting guest still on old floor/layout_ver gets explicit LayoutVersionMismatch -> reconciles.
        let mut guest = MapPathArbiter::new(false, base_place(2, 2, -2, 0xAAA1));
        let directive = match host.check_combat_gate(&guest.current_place()) {
            MapGateCheck::Diverged(d) => {
                assert_eq!(d.reason, MapDivergenceReason::LayoutVersionMismatch);
                d
            }
            MapGateCheck::Aligned => panic!("expected LayoutVersionMismatch"),
        };
        guest.apply_reconcile_directive(&directive);
        assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
    }

    #[test]
    fn mc014_staged_pending_pick_preempted_by_host_and_guest_arrives_late() {
        let initial = base_place(0, 0, 0, 0x50);
        let mut host = MapPathArbiter::new(true, initial);
        let mut guest = MapPathArbiter::new(false, initial);

        let guest_req = MapPickReq {
            run_id: initial.run_id,
            layout_ver: 1,
            expected_step: 0,
            pick_tx_id: 401,
            actor_peer: 2,
            node: MapNodeCoord::new(2, 1),
        };
        let host_req = MapPickReq {
            run_id: initial.run_id,
            layout_ver: 1,
            expected_step: 0,
            pick_tx_id: 402,
            actor_peer: HOST_PEER_ID,
            node: MapNodeCoord::new(1, 1),
        };

        assert!(host.stage_pending_pick(guest_req, 0x51, 100).is_ok());
        assert!(host.has_pending_pick());
        // Host pick arrives while guest pick is still pending -> host preempts deterministically.
        assert!(host.stage_pending_pick(host_req, 0x52, 105).is_ok());
        let commit = host.commit_pending_pick(true).expect("pending commit");
        assert_eq!(commit.winner_peer, HOST_PEER_ID);
        assert_eq!(commit.node, MapNodeCoord::new(1, 1));
        assert_eq!(commit.new_step, 1);

        // Guest arrives late with stale commit/apply check.
        assert_eq!(guest.apply_host_commit(&commit), Ok(true));
        assert_eq!(guest.apply_host_commit(&commit), Ok(false)); // idempotent replay
        assert_eq!(host.check_combat_gate(&guest.current_place()), MapGateCheck::Aligned);
    }
}