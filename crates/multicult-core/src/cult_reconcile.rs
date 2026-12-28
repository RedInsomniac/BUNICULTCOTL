//! MC-012: Host-authoritative cult structure/offering collection reconciliation
//! and bounded host-only manual ResyncCult state machine.
//!
//! Fixes bidirectional/asymmetric delayed offering-shrine convergence (e.g. stock
//! 7 / 11 staying stale on host or guest UI) via:
//! - Host-authoritative per-structure `(structure_id, structure_type, host_rev, stock)`.
//! - Exactly-once collection transaction IDs (`tx_id`, FIFO-bounded dedup ring).
//! - Event-triggered targeted `CultStructureSnapshot` with explicit `needs_ui_refresh`
//!   flag and bounded pending-ack timeout retry (zero per-frame flood).
//! - Host-only rate-limited manual `ResyncCult` that reconciles live structure state
//!   without overwriting save or replaying collectible rewards.
//!
//! Pure deterministic state machine: zero I/O, threads, wall-clock, Unity, or Steam deps.

use std::collections::{BTreeMap, VecDeque};

use crate::HOST_PEER_ID;

/// Maximum distinct item stacks per structure snapshot (`<= 64`).
pub const MAX_STOCK_ITEMS_PER_STRUCTURE: usize = 64;

/// Maximum deduplicated collection transaction IDs retained (FIFO bounded).
pub const MAX_CULT_TX_HISTORY: usize = 2_048;

/// Default interval between bounded unacked snapshot retries (ms).
pub const DEFAULT_ACK_RETRY_INTERVAL_MS: u64 = 500;

/// Default maximum retry attempts per unacked structure snapshot.
pub const DEFAULT_MAX_ACK_RETRIES: u8 = 6;

/// Default minimum cooldown between host-only manual resync requests (ms).
pub const DEFAULT_RESYNC_COOLDOWN_MS: u64 = 2_000;

/// One item stack inside a cult structure or canonical inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemStack {
    pub item_type: i32,
    pub qty: i32,
}

impl ItemStack {
    pub const fn new(item_type: i32, qty: i32) -> Self {
        Self { item_type, qty }
    }
}

/// Collection request status (`0x0606 CULT_STRUCTURE_SNAPSHOT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CultCollectStatus {
    Applied,
    Duplicate,
    Stale,
    Rejected,
}

/// Context-aware manual resync scope (`0x0607 RESYNC_REQUEST`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CultResyncScope {
    Cult,
    CombatRoom,
}

/// Reason a manual resync request was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResyncRejectReason {
    NotHost,
    CooldownActive,
}

/// Event-triggered collection intent (`0x0605 CULT_COLLECT_REQ`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CultCollectReq {
    pub tx_id: u64,
    pub actor_peer: u8,
    pub structure_id: i32,
    pub structure_type: i32,
    pub expected_rev: u64,
}

/// Targeted authoritative structure snapshot & collection ack (`0x0606 CULT_STRUCTURE_SNAPSHOT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CultStructureSnapshot {
    pub structure_id: i32,
    pub structure_type: i32,
    pub host_rev: u64,
    pub acked_tx_id: u64,
    pub status: CultCollectStatus,
    pub stock: Vec<ItemStack>,
    /// Items credited once to canonical inventory for this transaction (empty on Duplicate/Stale/Resync).
    pub granted_to_collector: Vec<ItemStack>,
    /// Explicit signal for Unity adapter to refresh native structure visual/stock UI.
    pub needs_ui_refresh: bool,
}

/// Bounded revisioned manual resync payload (`0x0608 RESYNC_COMMIT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CultResyncSnapshot {
    pub scope: CultResyncScope,
    pub cult_rev: u64,
    pub clock_day: u32,
    pub clock_minute: u32,
    pub structures: Vec<CultStructureSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StructureEntry {
    structure_id: i32,
    structure_type: i32,
    host_rev: u64,
    stock: Vec<ItemStack>,
}

#[derive(Debug, Clone)]
struct PendingAck {
    snapshot: CultStructureSnapshot,
    next_retry_ms: u64,
    retries_sent: u8,
}

/// Deterministic cult structure/offering reconciliation engine.
#[derive(Debug, Clone)]
pub struct CultReconcileEngine {
    is_host: bool,
    cult_rev: u64,
    retry_interval_ms: u64,
    max_retries: u8,
    resync_cooldown_ms: u64,
    last_resync_ms: Option<u64>,
    structures: BTreeMap<i32, StructureEntry>,
    canonical_inventory: BTreeMap<i32, i64>,
    seen_tx: BTreeMap<u64, CultStructureSnapshot>,
    tx_order: VecDeque<u64>,
    pending_acks: BTreeMap<(u8, i32), PendingAck>,
}

impl CultReconcileEngine {
    pub fn new(is_host: bool) -> Self {
        Self {
            is_host,
            cult_rev: 0,
            retry_interval_ms: DEFAULT_ACK_RETRY_INTERVAL_MS,
            max_retries: DEFAULT_MAX_ACK_RETRIES,
            resync_cooldown_ms: DEFAULT_RESYNC_COOLDOWN_MS,
            last_resync_ms: None,
            structures: BTreeMap::new(),
            canonical_inventory: BTreeMap::new(),
            seen_tx: BTreeMap::new(),
            tx_order: VecDeque::new(),
            pending_acks: BTreeMap::new(),
        }
    }

    pub fn is_host(&self) -> bool {
        self.is_host
    }

    pub fn cult_rev(&self) -> u64 {
        self.cult_rev
    }

    pub fn inventory_qty(&self, item_type: i32) -> i64 {
        self.canonical_inventory.get(&item_type).copied().unwrap_or(0)
    }

    pub fn structure_rev(&self, structure_id: i32) -> Option<u64> {
        self.structures.get(&structure_id).map(|s| s.host_rev)
    }

    pub fn structure_stock(&self, structure_id: i32) -> Option<&[ItemStack]> {
        self.structures.get(&structure_id).map(|s| s.stock.as_slice())
    }

    pub fn pending_ack_count(&self) -> usize {
        self.pending_acks.len()
    }

    /// Registers or resets a tracked structure's initial stock (bounded to `MAX_STOCK_ITEMS_PER_STRUCTURE`).
    pub fn register_structure(
        &mut self,
        structure_id: i32,
        structure_type: i32,
        initial_stock: Vec<ItemStack>,
    ) {
        let bounded: Vec<ItemStack> = initial_stock
            .into_iter()
            .filter(|s| s.qty > 0)
            .take(MAX_STOCK_ITEMS_PER_STRUCTURE)
            .collect();
        self.structures.insert(
            structure_id,
            StructureEntry {
                structure_id,
                structure_type,
                host_rev: 1,
                stock: bounded,
            },
        );
    }

    /// Host processes an offering/resource collection intent with exactly-once conservation.
    ///
    /// Tracks a bounded pending ack for `notify_remote_peer` (when `Some(peer_id)`) so
    /// both P2->P1 and P1->P2 collections converge reliably even under packet loss.
    pub fn submit_collection(
        &mut self,
        req: CultCollectReq,
        notify_remote_peer: Option<u8>,
        now_ms: u64,
    ) -> CultStructureSnapshot {
        // 1. Exact tx_id dedup: never double-credit.
        if let Some(prev) = self.seen_tx.get(&req.tx_id) {
            let mut dup = prev.clone();
            dup.status = CultCollectStatus::Duplicate;
            dup.granted_to_collector.clear();
            dup.needs_ui_refresh = true;
            return dup;
        }

        // 2. Validate structure existence & type.
        let Some(entry) = self.structures.get_mut(&req.structure_id) else {
            return CultStructureSnapshot {
                structure_id: req.structure_id,
                structure_type: req.structure_type,
                host_rev: 0,
                acked_tx_id: req.tx_id,
                status: CultCollectStatus::Rejected,
                stock: Vec::new(),
                granted_to_collector: Vec::new(),
                needs_ui_refresh: false,
            };
        };

        if entry.structure_type != req.structure_type {
            return CultStructureSnapshot {
                structure_id: entry.structure_id,
                structure_type: entry.structure_type,
                host_rev: entry.host_rev,
                acked_tx_id: req.tx_id,
                status: CultCollectStatus::Rejected,
                stock: entry.stock.clone(),
                granted_to_collector: Vec::new(),
                needs_ui_refresh: false,
            };
        }

        // 3. Revision check: reject stale/simultaneous losing collect without double-credit.
        if req.expected_rev != entry.host_rev {
            return CultStructureSnapshot {
                structure_id: entry.structure_id,
                structure_type: entry.structure_type,
                host_rev: entry.host_rev,
                acked_tx_id: req.tx_id,
                status: CultCollectStatus::Stale,
                stock: entry.stock.clone(),
                granted_to_collector: Vec::new(),
                needs_ui_refresh: true,
            };
        }

        // 4. Drain authoritative stock once and credit canonical inventory.
        let drained = std::mem::take(&mut entry.stock);
        for stack in &drained {
            *self.canonical_inventory.entry(stack.item_type).or_insert(0) += stack.qty as i64;
        }
        entry.host_rev = entry.host_rev.saturating_add(1);
        self.cult_rev = self.cult_rev.saturating_add(1);

        let snap = CultStructureSnapshot {
            structure_id: entry.structure_id,
            structure_type: entry.structure_type,
            host_rev: entry.host_rev,
            acked_tx_id: req.tx_id,
            status: CultCollectStatus::Applied,
            stock: entry.stock.clone(),
            granted_to_collector: drained,
            needs_ui_refresh: true,
        };

        self.record_tx(req.tx_id, snap.clone());

        if let Some(peer_id) = notify_remote_peer {
            let mut retry_snap = snap.clone();
            // Retries never re-grant rewards; they synchronize authoritative stock + UI only.
            retry_snap.granted_to_collector.clear();
            self.pending_acks.insert(
                (peer_id, snap.structure_id),
                PendingAck {
                    snapshot: retry_snap,
                    next_retry_ms: now_ms.saturating_add(self.retry_interval_ms),
                    retries_sent: 0,
                },
            );
        }

        snap
    }

    /// Host records that `peer_id` applied `structure_id` up through `acked_rev`.
    pub fn ack_snapshot(&mut self, peer_id: u8, structure_id: i32, acked_rev: u64) -> bool {
        if let Some(pending) = self.pending_acks.get(&(peer_id, structure_id)) {
            if acked_rev >= pending.snapshot.host_rev {
                self.pending_acks.remove(&(peer_id, structure_id));
                return true;
            }
        }
        false
    }

    /// Host polls bounded timeout retries for unacked structure snapshots.
    pub fn poll_retries(&mut self, now_ms: u64) -> Vec<(u8, CultStructureSnapshot)> {
        let mut due = Vec::new();
        let mut expired = Vec::new();

        for (&(peer_id, structure_id), pending) in self.pending_acks.iter_mut() {
            if now_ms >= pending.next_retry_ms {
                if pending.retries_sent >= self.max_retries {
                    expired.push((peer_id, structure_id));
                } else {
                    pending.retries_sent = pending.retries_sent.saturating_add(1);
                    pending.next_retry_ms = now_ms.saturating_add(self.retry_interval_ms);
                    due.push((peer_id, pending.snapshot.clone()));
                }
            }
        }

        for key in expired {
            self.pending_acks.remove(&key);
        }
        due
    }

    /// Guest applies an authoritative host `CultStructureSnapshot`.
    ///
    /// Rejects stale/reordered `host_rev` (< local rev). Returns `Ok(ui_refresh_needed)`.
    pub fn apply_host_snapshot(&mut self, snap: &CultStructureSnapshot) -> Result<bool, u64> {
        if let Some(existing) = self.structures.get_mut(&snap.structure_id) {
            if snap.host_rev < existing.host_rev {
                return Err(existing.host_rev);
            }
            let changed = existing.host_rev != snap.host_rev || existing.stock != snap.stock;
            existing.structure_type = snap.structure_type;
            existing.host_rev = snap.host_rev;
            existing.stock = snap
                .stock
                .iter()
                .copied()
                .filter(|s| s.qty > 0)
                .take(MAX_STOCK_ITEMS_PER_STRUCTURE)
                .collect();
            Ok(changed || snap.needs_ui_refresh)
        } else {
            self.structures.insert(
                snap.structure_id,
                StructureEntry {
                    structure_id: snap.structure_id,
                    structure_type: snap.structure_type,
                    host_rev: snap.host_rev,
                    stock: snap
                        .stock
                        .iter()
                        .copied()
                        .filter(|s| s.qty > 0)
                        .take(MAX_STOCK_ITEMS_PER_STRUCTURE)
                        .collect(),
                },
            );
            Ok(true)
        }
    }

    /// Host-only rate-limited manual `ResyncCult` request (`0x0607 -> 0x0608`).
    ///
    /// Reconciles live structure revisions and stock without mutating save or replaying
    /// any collectible rewards (`granted_to_collector` is always empty).
    pub fn request_manual_resync(
        &mut self,
        actor_peer: u8,
        scope: CultResyncScope,
        clock_day: u32,
        clock_minute: u32,
        now_ms: u64,
    ) -> Result<CultResyncSnapshot, ResyncRejectReason> {
        if !self.is_host || actor_peer != HOST_PEER_ID {
            return Err(ResyncRejectReason::NotHost);
        }
        if let Some(last) = self.last_resync_ms {
            if now_ms.saturating_sub(last) < self.resync_cooldown_ms {
                return Err(ResyncRejectReason::CooldownActive);
            }
        }
        self.last_resync_ms = Some(now_ms);

        let structures = self
            .structures
            .values()
            .map(|e| CultStructureSnapshot {
                structure_id: e.structure_id,
                structure_type: e.structure_type,
                host_rev: e.host_rev,
                acked_tx_id: 0,
                status: CultCollectStatus::Applied,
                stock: e.stock.clone(),
                granted_to_collector: Vec::new(),
                needs_ui_refresh: true,
            })
            .collect();

        Ok(CultResyncSnapshot {
            scope,
            cult_rev: self.cult_rev,
            clock_day,
            clock_minute,
            structures,
        })
    }

    /// Guest applies a full `CultResyncSnapshot`, returning how many structures needed UI refresh.
    pub fn apply_resync_snapshot(&mut self, resync: &CultResyncSnapshot) -> usize {
        let mut refreshed = 0usize;
        for snap in &resync.structures {
            if let Ok(true) = self.apply_host_snapshot(snap) {
                refreshed += 1;
            }
        }
        if resync.cult_rev > self.cult_rev {
            self.cult_rev = resync.cult_rev;
        }
        refreshed
    }

    fn record_tx(&mut self, tx_id: u64, snap: CultStructureSnapshot) {
        if self.seen_tx.contains_key(&tx_id) {
            return;
        }
        if self.tx_order.len() >= MAX_CULT_TX_HISTORY {
            if let Some(oldest) = self.tx_order.pop_front() {
                self.seen_tx.remove(&oldest);
            }
        }
        self.tx_order.push_back(tx_id);
        self.seen_tx.insert(tx_id, snap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHRINE_TYPE: i32 = 42;
    const ITEM_GOLD: i32 = 20;

    #[test]
    fn mc012_live_repro_shrines_7_11_empty_bidirectional_conservation() {
        let mut host = CultReconcileEngine::new(true);
        let mut guest = CultReconcileEngine::new(false);

        // Setup 3 shrines matching live repro: stock 7, 11, and end shrine 5.
        for &(id, qty) in &[(10, 7), (11, 11), (12, 5)] {
            host.register_structure(id, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, qty)]);
            guest.register_structure(id, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, qty)]);
        }

        // Direction 1 (P2 -> P1): Guest collects shrines 10 (stock 7) and 11 (stock 11).
        let s10 = host.submit_collection(
            CultCollectReq {
                tx_id: 1,
                actor_peer: 2,
                structure_id: 10,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            1_000,
        );
        let s11 = host.submit_collection(
            CultCollectReq {
                tx_id: 2,
                actor_peer: 2,
                structure_id: 11,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            1_050,
        );
        assert_eq!(s10.status, CultCollectStatus::Applied);
        assert_eq!(s11.status, CultCollectStatus::Applied);
        assert!(s10.needs_ui_refresh && s11.needs_ui_refresh);
        assert_eq!(host.inventory_qty(ITEM_GOLD), 18);
        assert!(host.structure_stock(10).unwrap().is_empty());
        assert!(host.structure_stock(11).unwrap().is_empty());

        // Guest applies both snapshots and acks.
        assert_eq!(guest.apply_host_snapshot(&s10), Ok(true));
        assert_eq!(guest.apply_host_snapshot(&s11), Ok(true));
        assert!(host.ack_snapshot(2, 10, s10.host_rev));
        assert!(host.ack_snapshot(2, 11, s11.host_rev));

        // Direction 2 (P1 -> P2): Host collects end shrine 12 (stock 5) — must update guest too!
        let s12 = host.submit_collection(
            CultCollectReq {
                tx_id: 3,
                actor_peer: HOST_PEER_ID,
                structure_id: 12,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            1_200,
        );
        assert_eq!(s12.status, CultCollectStatus::Applied);
        assert_eq!(host.inventory_qty(ITEM_GOLD), 23);
        assert_eq!(guest.apply_host_snapshot(&s12), Ok(true));
        assert!(guest.structure_stock(12).unwrap().is_empty());
        assert!(host.ack_snapshot(2, 12, s12.host_rev));
        assert_eq!(host.pending_ack_count(), 0);
    }

    #[test]
    fn mc012_lost_and_late_ack_bounded_retry_converges_without_replay() {
        let mut host = CultReconcileEngine::new(true);
        let mut guest = CultReconcileEngine::new(false);
        host.register_structure(12, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, 9)]);
        guest.register_structure(12, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, 9)]);

        // Host collects shrine 12, initial snapshot to guest is dropped in transit.
        let _dropped = host.submit_collection(
            CultCollectReq {
                tx_id: 10,
                actor_peer: HOST_PEER_ID,
                structure_id: 12,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            1_000,
        );
        assert_eq!(host.inventory_qty(ITEM_GOLD), 9);

        // Before retry window: zero flood.
        assert!(host.poll_retries(1_400).is_empty());

        // At retry window: one targeted retry emitted with empty granted_to_collector.
        let retries = host.poll_retries(1_500);
        assert_eq!(retries.len(), 1);
        assert_eq!(retries[0].0, 2);
        assert!(retries[0].1.granted_to_collector.is_empty());
        assert!(retries[0].1.needs_ui_refresh);

        // Guest applies retry & sends ack -> pending retries clear.
        assert_eq!(guest.apply_host_snapshot(&retries[0].1), Ok(true));
        assert!(guest.structure_stock(12).unwrap().is_empty());
        assert!(host.ack_snapshot(2, 12, retries[0].1.host_rev));
        assert!(host.poll_retries(2_500).is_empty());
        assert_eq!(host.inventory_qty(ITEM_GOLD), 9);
    }

    #[test]
    fn mc012_simultaneous_collect_and_duplicate_tx_exactly_once_conservation() {
        let mut host = CultReconcileEngine::new(true);
        host.register_structure(20, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, 7)]);

        // Host and guest both submit collect against expected_rev == 1.
        let first = host.submit_collection(
            CultCollectReq {
                tx_id: 50,
                actor_peer: 2,
                structure_id: 20,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            2_000,
        );
        let second = host.submit_collection(
            CultCollectReq {
                tx_id: 51,
                actor_peer: HOST_PEER_ID,
                structure_id: 20,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            2_005,
        );

        assert_eq!(first.status, CultCollectStatus::Applied);
        assert_eq!(first.granted_to_collector, vec![ItemStack::new(ITEM_GOLD, 7)]);
        assert_eq!(second.status, CultCollectStatus::Stale);
        assert!(second.granted_to_collector.is_empty());
        assert!(second.needs_ui_refresh);
        assert_eq!(host.inventory_qty(ITEM_GOLD), 7);

        // Retransmitted tx_id=50 -> Duplicate, zero extra credit.
        let dup = host.submit_collection(
            CultCollectReq {
                tx_id: 50,
                actor_peer: 2,
                structure_id: 20,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            Some(2),
            2_100,
        );
        assert_eq!(dup.status, CultCollectStatus::Duplicate);
        assert!(dup.granted_to_collector.is_empty());
        assert_eq!(host.inventory_qty(ITEM_GOLD), 7);
    }

    #[test]
    fn mc012_reordered_stale_snapshot_rejected_and_host_only_resync_cooldown() {
        let mut host = CultReconcileEngine::new(true);
        let mut guest = CultReconcileEngine::new(false);

        host.register_structure(30, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, 11)]);
        guest.register_structure(30, SHRINE_TYPE, vec![ItemStack::new(ITEM_GOLD, 11)]);

        // Guest rejects a manual resync attempt (host-only).
        assert_eq!(
            host.request_manual_resync(2, CultResyncScope::Cult, 3, 1105, 5_000),
            Err(ResyncRejectReason::NotHost)
        );

        // Host collects shrine 30 -> host_rev = 2.
        let snap_v2 = host.submit_collection(
            CultCollectReq {
                tx_id: 99,
                actor_peer: HOST_PEER_ID,
                structure_id: 30,
                structure_type: SHRINE_TYPE,
                expected_rev: 1,
            },
            None,
            5_100,
        );
        assert_eq!(snap_v2.host_rev, 2);

        // Host triggers manual ResyncCult -> guest reconciles cleanly with zero reward replay.
        let resync = host
            .request_manual_resync(HOST_PEER_ID, CultResyncScope::Cult, 3, 1110, 5_200)
            .expect("host manual resync");
        assert_eq!(resync.structures.len(), 1);
        assert!(resync.structures[0].granted_to_collector.is_empty());
        assert_eq!(guest.apply_resync_snapshot(&resync), 1);
        assert!(guest.structure_stock(30).unwrap().is_empty());
        assert_eq!(guest.structure_rev(30), Some(2));

        // Cooldown blocks immediate spam.
        assert_eq!(
            host.request_manual_resync(HOST_PEER_ID, CultResyncScope::Cult, 3, 1111, 5_500),
            Err(ResyncRejectReason::CooldownActive)
        );

        // Late/reordered rev 1 snapshot arriving after rev 2 is rejected by guest.
        let stale_v1 = CultStructureSnapshot {
            structure_id: 30,
            structure_type: SHRINE_TYPE,
            host_rev: 1,
            acked_tx_id: 0,
            status: CultCollectStatus::Applied,
            stock: vec![ItemStack::new(ITEM_GOLD, 11)],
            granted_to_collector: Vec::new(),
            needs_ui_refresh: true,
        };
        assert_eq!(guest.apply_host_snapshot(&stale_v1), Err(2));
        assert!(guest.structure_stock(30).unwrap().is_empty());
    }
}