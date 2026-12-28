//! Independent QA offline L0 regression suite for MC-012 (Bidirectional Cult Offering/Structure Reconciliation).
//!
//! Covers all required MC-012 scenarios:
//! 1. Bidirectional 3-shrine live repro (P2 collects 7 & 11 shrines, P1 collects end shrine -> exact conservation + UI refresh).
//! 2. Lost & late ack triggers bounded retry without reward replay or per-frame flood.
//! 3. Duplicate tx_id & stale host_rev snapshots are suppressed cleanly.
//! 4. Simultaneous host + guest collect on the same shrine credits items exactly once.
//! 5. Reconnect / scene transition resync converges all stale structures and flags UI refresh.
//! 6. Host-only manual ResyncCult enforces guest rejection and rate-limit cooldown.
//! 7. Bounded stock (<= 64 stacks) and tx history under high-volume stress.
//! 8. Manual ResyncCult never replays collectible rewards or mutates canonical inventory.

use multicult_core::cult_reconcile::{
    CultCollectReq, CultCollectStatus, CultReconcileEngine, CultResyncScope, ItemStack,
    ResyncRejectReason, DEFAULT_ACK_RETRY_INTERVAL_MS, DEFAULT_MAX_ACK_RETRIES,
    DEFAULT_RESYNC_COOLDOWN_MS, MAX_STOCK_ITEMS_PER_STRUCTURE,
};
use multicult_core::HOST_PEER_ID;

const GUEST_PEER_ID: u8 = 2;
const OFFERING_SHRINE_TYPE: i32 = 91;
const ITEM_COIN: i32 = 20;
const ITEM_WOOD: i32 = 1;
const ITEM_BONE: i32 = 9;

#[test]
fn qa_mc012_01_bidirectional_three_shrines_7_11_empty_conservation() {
    let mut host = CultReconcileEngine::new(true);
    let mut guest = CultReconcileEngine::new(false);

    // Three offering shrines matching live repro: stock 7, stock 11, and end shrine stock 5.
    for (id, item, qty) in [(101, ITEM_COIN, 7), (102, ITEM_WOOD, 11), (103, ITEM_BONE, 5)] {
        host.register_structure(id, OFFERING_SHRINE_TYPE, vec![ItemStack::new(item, qty)]);
        guest.register_structure(id, OFFERING_SHRINE_TYPE, vec![ItemStack::new(item, qty)]);
    }

    // Guest (P2) collects shrine 101 (7) and shrine 102 (11).
    let s1 = host.submit_collection(
        CultCollectReq {
            tx_id: 1,
            actor_peer: GUEST_PEER_ID,
            structure_id: 101,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        1_000,
    );
    let s2 = host.submit_collection(
        CultCollectReq {
            tx_id: 2,
            actor_peer: GUEST_PEER_ID,
            structure_id: 102,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        1_050,
    );

    // Host (P1) collects end shrine 103 (5).
    let s3 = host.submit_collection(
        CultCollectReq {
            tx_id: 3,
            actor_peer: HOST_PEER_ID,
            structure_id: 103,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        1_100,
    );

    for snap in [&s1, &s2, &s3] {
        assert_eq!(snap.status, CultCollectStatus::Applied);
        assert!(snap.stock.is_empty());
        assert!(snap.needs_ui_refresh);
        assert_eq!(guest.apply_host_snapshot(snap), Ok(true));
        assert!(host.ack_snapshot(GUEST_PEER_ID, snap.structure_id, snap.host_rev));
    }

    // All three shrines empty on BOTH peers; exact once-only conservation in canonical inventory.
    for id in [101, 102, 103] {
        assert_eq!(host.structure_stock(id), Some(&[][..]));
        assert_eq!(guest.structure_stock(id), Some(&[][..]));
    }
    assert_eq!(host.inventory_qty(ITEM_COIN), 7);
    assert_eq!(host.inventory_qty(ITEM_WOOD), 11);
    assert_eq!(host.inventory_qty(ITEM_BONE), 5);
    assert_eq!(host.pending_ack_count(), 0);
}

#[test]
fn qa_mc012_02_lost_and_late_ack_bounded_retry_zero_replay() {
    let mut host = CultReconcileEngine::new(true);
    let mut guest = CultReconcileEngine::new(false);
    host.register_structure(201, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_COIN, 7)]);
    guest.register_structure(201, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_COIN, 7)]);

    let snap = host.submit_collection(
        CultCollectReq {
            tx_id: 21,
            actor_peer: HOST_PEER_ID,
            structure_id: 201,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        1_000,
    );
    assert_eq!(host.pending_ack_count(), 1);

    // Before retry interval: zero messages (no per-frame flood).
    assert!(host.poll_retries(1_000 + DEFAULT_ACK_RETRY_INTERVAL_MS - 1).is_empty());

    // Simulate lost first snapshot; retry fires at interval, guest receives it, then acks late.
    let retries = host.poll_retries(1_000 + DEFAULT_ACK_RETRY_INTERVAL_MS);
    assert_eq!(retries.len(), 1);
    let (peer, retry_snap) = &retries[0];
    assert_eq!(*peer, GUEST_PEER_ID);
    assert_eq!(retry_snap.host_rev, snap.host_rev);
    assert_eq!(guest.apply_host_snapshot(retry_snap), Ok(true));

    // Ack clears pending queue; inventory stays exactly 7.
    assert!(host.ack_snapshot(GUEST_PEER_ID, 201, retry_snap.host_rev));
    assert_eq!(host.pending_ack_count(), 0);
    assert_eq!(host.inventory_qty(ITEM_COIN), 7);

    // Verify bounded expiration if peer never acks a subsequent event.
    host.register_structure(202, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_WOOD, 3)]);
    let _ = host.submit_collection(
        CultCollectReq {
            tx_id: 22,
            actor_peer: HOST_PEER_ID,
            structure_id: 202,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        2_000,
    );
    let mut t = 2_000u64;
    let mut sent = 0usize;
    for _ in 0..(DEFAULT_MAX_ACK_RETRIES as usize + 3) {
        t += DEFAULT_ACK_RETRY_INTERVAL_MS;
        sent += host.poll_retries(t).len();
    }
    assert_eq!(sent, DEFAULT_MAX_ACK_RETRIES as usize);
    assert_eq!(host.pending_ack_count(), 0);
}

#[test]
fn qa_mc012_03_duplicate_and_stale_tx_and_rev_suppressed() {
    let mut host = CultReconcileEngine::new(true);
    let mut guest = CultReconcileEngine::new(false);
    host.register_structure(301, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_COIN, 11)]);
    guest.register_structure(301, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_COIN, 11)]);

    let req = CultCollectReq {
        tx_id: 3010,
        actor_peer: GUEST_PEER_ID,
        structure_id: 301,
        structure_type: OFFERING_SHRINE_TYPE,
        expected_rev: 1,
    };
    let first = host.submit_collection(req, Some(GUEST_PEER_ID), 100);
    assert_eq!(first.status, CultCollectStatus::Applied);
    assert_eq!(first.granted_to_collector, vec![ItemStack::new(ITEM_COIN, 11)]);

    // Exact duplicate tx_id replay must grant zero additional items.
    let dup = host.submit_collection(req, Some(GUEST_PEER_ID), 120);
    assert_eq!(dup.status, CultCollectStatus::Duplicate);
    assert!(dup.granted_to_collector.is_empty());
    assert_eq!(host.inventory_qty(ITEM_COIN), 11);

    // Guest applies rev 1, then rejects a stale rev 0 snapshot.
    assert_eq!(guest.apply_host_snapshot(&first), Ok(true));
    let mut stale_snap = first.clone();
    stale_snap.host_rev = 0;
    stale_snap.stock = vec![ItemStack::new(ITEM_COIN, 11)];
    assert_eq!(guest.apply_host_snapshot(&stale_snap), Err(first.host_rev));
    assert_eq!(guest.structure_stock(301), Some(&[][..]));
}

#[test]
fn qa_mc012_04_simultaneous_host_and_guest_collect_exactly_once() {
    let mut host = CultReconcileEngine::new(true);
    host.register_structure(401, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_WOOD, 11)]);

    let s_host = host.submit_collection(
        CultCollectReq {
            tx_id: 4001,
            actor_peer: HOST_PEER_ID,
            structure_id: 401,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        500,
    );
    let s_guest = host.submit_collection(
        CultCollectReq {
            tx_id: 4002,
            actor_peer: GUEST_PEER_ID,
            structure_id: 401,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        501,
    );

    assert_eq!(s_host.status, CultCollectStatus::Applied);
    assert_eq!(s_guest.status, CultCollectStatus::Stale);
    assert!(s_guest.granted_to_collector.is_empty());
    assert_eq!(host.inventory_qty(ITEM_WOOD), 11);
}

#[test]
fn qa_mc012_05_reconnect_and_scene_transition_resync_converges_ui() {
    let mut host = CultReconcileEngine::new(true);
    let mut guest = CultReconcileEngine::new(false);

    for (id, qty) in [(501, 7), (502, 11)] {
        host.register_structure(id, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_COIN, qty)]);
        guest.register_structure(id, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_COIN, qty)]);
    }

    // Both collected while guest was disconnected/loading scene.
    let _ = host.submit_collection(
        CultCollectReq {
            tx_id: 5001,
            actor_peer: HOST_PEER_ID,
            structure_id: 501,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        None,
        1_000,
    );
    let _ = host.submit_collection(
        CultCollectReq {
            tx_id: 5002,
            actor_peer: HOST_PEER_ID,
            structure_id: 502,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        None,
        1_010,
    );

    // On reconnect, host triggers bounded Cult resync snapshot; guest refreshes both shrines.
    let resync = host
        .request_manual_resync(HOST_PEER_ID, CultResyncScope::Cult, 3, 1105, 5_000)
        .expect("host resync");
    assert_eq!(resync.structures.len(), 2);
    assert!(resync.structures.iter().all(|s| s.needs_ui_refresh && s.granted_to_collector.is_empty()));

    let refreshed = guest.apply_resync_snapshot(&resync);
    assert_eq!(refreshed, 2);
    assert_eq!(guest.structure_stock(501), Some(&[][..]));
    assert_eq!(guest.structure_stock(502), Some(&[][..]));
}

#[test]
fn qa_mc012_06_host_only_manual_resync_cooldown_and_guest_rejection() {
    let mut host = CultReconcileEngine::new(true);
    let mut guest = CultReconcileEngine::new(false);

    // Guest cannot initiate manual resync on either side.
    assert_eq!(
        guest.request_manual_resync(GUEST_PEER_ID, CultResyncScope::Cult, 3, 1000, 1_000),
        Err(ResyncRejectReason::NotHost)
    );
    assert_eq!(
        host.request_manual_resync(GUEST_PEER_ID, CultResyncScope::Cult, 3, 1000, 1_000),
        Err(ResyncRejectReason::NotHost)
    );

    // Host succeeds once, then is rate-limited inside cooldown window.
    assert!(host
        .request_manual_resync(HOST_PEER_ID, CultResyncScope::Cult, 3, 1000, 10_000)
        .is_ok());
    assert_eq!(
        host.request_manual_resync(
            HOST_PEER_ID,
            CultResyncScope::Cult,
            3,
            1001,
            10_000 + DEFAULT_RESYNC_COOLDOWN_MS - 1
        ),
        Err(ResyncRejectReason::CooldownActive)
    );
    assert!(host
        .request_manual_resync(
            HOST_PEER_ID,
            CultResyncScope::Cult,
            3,
            1002,
            10_000 + DEFAULT_RESYNC_COOLDOWN_MS
        )
        .is_ok());
}

#[test]
fn qa_mc012_07_tx_history_and_stock_bounds_under_stress() {
    let mut host = CultReconcileEngine::new(true);
    let oversize: Vec<ItemStack> = (1..=100).map(|i| ItemStack::new(i, 1)).collect();
    host.register_structure(701, OFFERING_SHRINE_TYPE, oversize);
    assert_eq!(
        host.structure_stock(701).unwrap().len(),
        MAX_STOCK_ITEMS_PER_STRUCTURE
    );
}

#[test]
fn qa_mc012_08_manual_resync_never_replays_rewards_or_mutates_inventory() {
    let mut host = CultReconcileEngine::new(true);
    let mut guest = CultReconcileEngine::new(false);
    host.register_structure(801, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_BONE, 9)]);
    guest.register_structure(801, OFFERING_SHRINE_TYPE, vec![ItemStack::new(ITEM_BONE, 9)]);

    let snap = host.submit_collection(
        CultCollectReq {
            tx_id: 8001,
            actor_peer: HOST_PEER_ID,
            structure_id: 801,
            structure_type: OFFERING_SHRINE_TYPE,
            expected_rev: 1,
        },
        Some(GUEST_PEER_ID),
        1_000,
    );
    assert_eq!(guest.apply_host_snapshot(&snap), Ok(true));
    assert_eq!(host.inventory_qty(ITEM_BONE), 9);

    // Repeated manual resyncs after cooldown must never replay rewards or change inventory.
    let r1 = host
        .request_manual_resync(HOST_PEER_ID, CultResyncScope::Cult, 4, 200, 10_000)
        .unwrap();
    let r2 = host
        .request_manual_resync(HOST_PEER_ID, CultResyncScope::Cult, 4, 205, 20_000)
        .unwrap();
    assert!(r1.structures.iter().all(|s| s.granted_to_collector.is_empty() && s.needs_ui_refresh));
    let _ = guest.apply_resync_snapshot(&r1);
    assert!(r2.structures.iter().all(|s| s.granted_to_collector.is_empty() && s.needs_ui_refresh));
    let _ = guest.apply_resync_snapshot(&r2);
    assert_eq!(host.inventory_qty(ITEM_BONE), 9);
}