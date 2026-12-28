/*
 * PROJECT:     MultiCult (independent fork of Cult of the Lamb Multiplayer Mod)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     MC-012 host-authoritative cult structure/offering reconciliation arbiter
 * COPYRIGHT:   Copyright 2026 COTLMP / MultiCult contributors
 */

using System;
using System.Collections.Generic;

namespace MultiCult.Bridge
{
    public enum CultCollectStatus : byte
    {
        Applied = 1,
        Duplicate = 2,
        Stale = 3,
        Rejected = 4
    }

    public struct CultStockEntry : IEquatable<CultStockEntry>
    {
        public int ItemType;
        public int Quantity;

        public CultStockEntry(int itemType, int quantity)
        {
            ItemType = itemType;
            Quantity = quantity;
        }

        public bool Equals(CultStockEntry other) => ItemType == other.ItemType && Quantity == other.Quantity;
        public override bool Equals(object obj) => obj is CultStockEntry o && Equals(o);
        public override int GetHashCode() => unchecked((ItemType * 397) ^ Quantity);
    }

    public struct CultStructureSnapshot
    {
        public int StructureId;
        public int StructureType;
        public ulong HostRevision;
        public ulong AckedTxId;
        public CultCollectStatus Status;
        public int SoulCount;
        public int Fuel;
        public bool Exhausted;
        public CultStockEntry[] Stock;

        public int TotalStockCount()
        {
            if (Stock == null)
                return 0;
            int total = 0;
            for (int i = 0; i < Stock.Length; i++)
                total += Stock[i].Quantity;
            return total;
        }
    }

    public struct PendingGuestCollect
    {
        public ulong TxId;
        public int StructureId;
        public int StructureType;
        public ulong ExpectedRevision;
        public int Retries;
        public ulong LastSentMs;
        public int SoulCount;
        public int Fuel;
        public bool Exhausted;
        public CultStockEntry[] Stock;
    }

    /// <summary>
    /// Deterministic host-authoritative cult offering/structure state machine (MC-012).
    /// Enforces host revisions, exactly-once tx_id dedup, bounded guest ack/retry,
    /// native UI refresh flags, and host-only rate-limited manual Resync Cult.
    /// </summary>
    public sealed class CultReconcileArbiter
    {
        public const int MaxStockEntries = 64;
        public const int MaxPendingRetries = 5;
        public const ulong RetryIntervalMs = 500UL;
        public const ulong ManualResyncCooldownMs = 5000UL;

        private readonly bool _isHost;
        private readonly Dictionary<int, CultStructureSnapshot> _structures = new();
        private readonly Dictionary<ulong, CultStructureSnapshot> _ackedByTx = new();
        private readonly Dictionary<int, PendingGuestCollect> _pendingByStructure = new();

        private ulong _nextTxSeq = 1;
        private ulong _manualResyncSeq;
        private ulong _lastManualResyncMs;
        private bool _hasManualResync;

        public CultReconcileArbiter(bool isHost)
        {
            _isHost = isHost;
        }

        public bool IsHost => _isHost;
        public int PendingAckCount => _pendingByStructure.Count;
        public ulong ManualResyncSeq => _manualResyncSeq;

        public bool TryGetSnapshot(int structureId, out CultStructureSnapshot snapshot) =>
            _structures.TryGetValue(structureId, out snapshot);

        public void SeedStructure(
            int structureId,
            int structureType,
            ulong revision,
            CultStockEntry[] stock,
            int soulCount = 0,
            int fuel = 0,
            bool exhausted = false)
        {
            _structures[structureId] = new CultStructureSnapshot
            {
                StructureId = structureId,
                StructureType = structureType,
                HostRevision = revision,
                AckedTxId = 0,
                Status = CultCollectStatus.Applied,
                SoulCount = soulCount,
                Fuel = fuel,
                Exhausted = exhausted,
                Stock = CloneBounded(stock)
            };
        }

        /// <summary>
        /// Host-side commit when host directly collects or mutates a cult structure (P1 -> P2).
        /// </summary>
        public CultStructureSnapshot CommitHostMutation(
            int structureId,
            int structureType,
            CultStockEntry[] stockAfter,
            int soulCountAfter = 0,
            int fuelAfter = 0,
            bool exhaustedAfter = false)
        {
            if (!_isHost)
                throw new InvalidOperationException("Only host may commit authoritative cult revisions.");

            ulong nextRev = _structures.TryGetValue(structureId, out CultStructureSnapshot prev)
                ? prev.HostRevision + 1UL
                : 1UL;

            var snap = new CultStructureSnapshot
            {
                StructureId = structureId,
                StructureType = structureType,
                HostRevision = nextRev,
                AckedTxId = 0,
                Status = CultCollectStatus.Applied,
                SoulCount = soulCountAfter,
                Fuel = fuelAfter,
                Exhausted = exhaustedAfter,
                Stock = CloneBounded(stockAfter)
            };

            _structures[structureId] = snap;
            return snap;
        }

        /// <summary>
        /// Host-side handling of a guest collection request (P2 -> P1) with exactly-once tx_id dedup
        /// and revision check so simultaneous collect never double-grants or leaves stale stock.
        /// </summary>
        public CultStructureSnapshot SubmitGuestCollect(
            ulong txId,
            int structureId,
            int structureType,
            ulong expectedRevision,
            CultStockEntry[] stockAfter,
            int soulCountAfter = 0,
            int fuelAfter = 0,
            bool exhaustedAfter = false)
        {
            if (!_isHost)
                throw new InvalidOperationException("Only host may arbitrate guest cult collections.");

            if (txId == 0)
            {
                return new CultStructureSnapshot
                {
                    StructureId = structureId,
                    StructureType = structureType,
                    HostRevision = _structures.TryGetValue(structureId, out CultStructureSnapshot c) ? c.HostRevision : 0,
                    AckedTxId = 0,
                    Status = CultCollectStatus.Rejected,
                    Stock = Array.Empty<CultStockEntry>()
                };
            }

            if (_ackedByTx.TryGetValue(txId, out CultStructureSnapshot prior))
            {
                prior.Status = CultCollectStatus.Duplicate;
                return prior;
            }

            bool exists = _structures.TryGetValue(structureId, out CultStructureSnapshot current);
            ulong currentRev = exists ? current.HostRevision : 0UL;

            if (exists && expectedRevision < currentRev)
            {
                current.AckedTxId = txId;
                current.Status = CultCollectStatus.Stale;
                _ackedByTx[txId] = current;
                return current;
            }

            // Conservation guard: if already empty/collected on host, do not replay rewards
            bool alreadyEmpty = exists && current.TotalStockCount() == 0 && current.SoulCount == 0 &&
                                TotalCount(stockAfter) == 0 && soulCountAfter == 0;
            if (alreadyEmpty)
            {
                current.AckedTxId = txId;
                current.Status = CultCollectStatus.Duplicate;
                _ackedByTx[txId] = current;
                return current;
            }

            var committed = new CultStructureSnapshot
            {
                StructureId = structureId,
                StructureType = structureType,
                HostRevision = currentRev + 1UL,
                AckedTxId = txId,
                Status = CultCollectStatus.Applied,
                SoulCount = soulCountAfter,
                Fuel = fuelAfter,
                Exhausted = exhaustedAfter,
                Stock = CloneBounded(stockAfter)
            };

            _structures[structureId] = committed;
            _ackedByTx[txId] = committed;
            return committed;
        }

        /// <summary>
        /// Guest-side staging of an event-triggered collection request awaiting host ack.
        /// </summary>
        public PendingGuestCollect BeginGuestCollect(
            int structureId,
            int structureType,
            ulong nowMs,
            CultStockEntry[] stockAfter,
            int soulCountAfter = 0,
            int fuelAfter = 0,
            bool exhaustedAfter = false)
        {
            ulong expectedRev = _structures.TryGetValue(structureId, out CultStructureSnapshot cur)
                ? cur.HostRevision
                : 0UL;

            ulong txId = ((ulong)(uint)structureId << 32) | (_nextTxSeq++ & 0xFFFFFFFFUL);
            var pending = new PendingGuestCollect
            {
                TxId = txId,
                StructureId = structureId,
                StructureType = structureType,
                ExpectedRevision = expectedRev,
                Retries = 0,
                LastSentMs = nowMs,
                SoulCount = soulCountAfter,
                Fuel = fuelAfter,
                Exhausted = exhaustedAfter,
                Stock = CloneBounded(stockAfter)
            };

            _pendingByStructure[structureId] = pending;
            return pending;
        }

        /// <summary>
        /// Guest-side bounded retry scanner for lost/delayed host acks.
        /// </summary>
        public List<PendingGuestCollect> CollectDueRetries(ulong nowMs)
        {
            var due = new List<PendingGuestCollect>();
            if (_pendingByStructure.Count == 0)
                return due;

            var keys = new List<int>(_pendingByStructure.Keys);
            for (int i = 0; i < keys.Count; i++)
            {
                int id = keys[i];
                PendingGuestCollect p = _pendingByStructure[id];
                if (p.Retries >= MaxPendingRetries)
                {
                    _pendingByStructure.Remove(id);
                    continue;
                }
                if (nowMs >= p.LastSentMs + RetryIntervalMs)
                {
                    p.Retries++;
                    p.LastSentMs = nowMs;
                    _pendingByStructure[id] = p;
                    due.Add(p);
                }
            }
            return due;
        }

        /// <summary>
        /// Guest-side application of a host-authoritative structure snapshot / ack.
        /// Rejects stale revisions, clears matching pending acks, and flags UI refresh.
        /// </summary>
        public bool ApplyHostSnapshotOnGuest(
            in CultStructureSnapshot snapshot,
            out bool applied,
            out bool needsUiRefresh)
        {
            applied = false;
            needsUiRefresh = false;

            if (_structures.TryGetValue(snapshot.StructureId, out CultStructureSnapshot local))
            {
                if (snapshot.HostRevision < local.HostRevision)
                    return false;
            }

            bool stockChanged = !StockEquals(local.Stock, snapshot.Stock) ||
                                local.SoulCount != snapshot.SoulCount ||
                                local.Fuel != snapshot.Fuel ||
                                local.Exhausted != snapshot.Exhausted;

            _structures[snapshot.StructureId] = new CultStructureSnapshot
            {
                StructureId = snapshot.StructureId,
                StructureType = snapshot.StructureType,
                HostRevision = snapshot.HostRevision,
                AckedTxId = snapshot.AckedTxId,
                Status = snapshot.Status,
                SoulCount = snapshot.SoulCount,
                Fuel = snapshot.Fuel,
                Exhausted = snapshot.Exhausted,
                Stock = CloneBounded(snapshot.Stock)
            };

            if (_pendingByStructure.TryGetValue(snapshot.StructureId, out PendingGuestCollect pending) &&
                (snapshot.AckedTxId == pending.TxId || snapshot.HostRevision > pending.ExpectedRevision))
            {
                _pendingByStructure.Remove(snapshot.StructureId);
            }

            applied = true;
            needsUiRefresh = stockChanged || snapshot.AckedTxId != 0;
            return true;
        }

        /// <summary>
        /// Host-only rate-limited manual Resync Cult gate. Never overwrites save or replays rewards.
        /// </summary>
        public bool TryBeginManualResync(ulong nowMs, out ulong resyncSeq)
        {
            resyncSeq = 0;
            if (!_isHost)
                return false;
            if (_hasManualResync && nowMs < _lastManualResyncMs + ManualResyncCooldownMs)
                return false;

            _hasManualResync = true;
            _lastManualResyncMs = nowMs;
            _manualResyncSeq++;
            resyncSeq = _manualResyncSeq;
            return true;
        }

        private static CultStockEntry[] CloneBounded(CultStockEntry[] src)
        {
            if (src == null || src.Length == 0)
                return Array.Empty<CultStockEntry>();
            int len = Math.Min(src.Length, MaxStockEntries);
            var copy = new CultStockEntry[len];
            Array.Copy(src, copy, len);
            return copy;
        }

        private static int TotalCount(CultStockEntry[] src)
        {
            if (src == null)
                return 0;
            int total = 0;
            for (int i = 0; i < src.Length; i++)
                total += src[i].Quantity;
            return total;
        }

        private static bool StockEquals(CultStockEntry[] a, CultStockEntry[] b)
        {
            int la = a?.Length ?? 0;
            int lb = b?.Length ?? 0;
            if (la != lb)
                return false;
            for (int i = 0; i < la; i++)
            {
                if (!a[i].Equals(b[i]))
                    return false;
            }
            return true;
        }
    }
}
