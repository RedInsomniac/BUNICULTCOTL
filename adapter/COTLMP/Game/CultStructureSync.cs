/*
 * PROJECT:     MultiCult (independent fork of Cult of the Lamb Multiplayer Mod)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     MC-012 bidirectional offering-shrine/collector sync, native visual refresh, and host-only manual Resync Cult
 * COPYRIGHT:   Copyright 2026 COTLMP / MultiCult contributors
 */

using HarmonyLib;
using MultiCult.Bridge;
using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using UnityEngine;

namespace COTLMP.Game
{
    /// <summary>
    /// Event-triggered authoritative structure stock/soul reconciliation and native UI refresh (MC-012).
    /// Eliminates stale offering-shrine/collector stock (e.g. 7/11) on both P1->P2 and P2->P1
    /// without per-frame network floods, save overwrites, or reward replays.
    /// </summary>
    [HarmonyPatch]
    internal static class CultStructureSync
    {
        internal const byte OpStructureCollectReq = 4;
        internal const byte OpStructureSnapshot = 5;
        internal const byte OpManualResyncCult = 6;

        private static CultReconcileArbiter _arbiter;
        private static bool _arbiterIsHost;
        private static bool _applyingRemote;
        private static bool _retryLoopStarted;
        private static int _logCount;
        private const int MaxSessionLogs = 240;

        /* Counters for offline/harness diagnostics */
        internal static int CollectReqsSent, SnapshotsSent, SnapshotsApplied, VisualRefreshes, ManualResyncsSent;

        private static bool IsHost => Plugin.GlobalsInternal.IsServerCreator;
        private static bool Sharing => CultSync.IsReady && (CultSync.Mirror || CultSync.Hosting);

        private static CultReconcileArbiter Arbiter
        {
            get
            {
                bool host = IsHost;
                if (_arbiter == null || _arbiterIsHost != host)
                {
                    _arbiter = new CultReconcileArbiter(host);
                    _arbiterIsHost = host;
                }
                return _arbiter;
            }
        }

        private static ulong NowMs => (ulong)(Time.realtimeSinceStartup * 1000.0f);

        private static void LogBounded(string Message)
        {
            if (_logCount >= MaxSessionLogs)
                return;
            ++_logCount;
            Plugin.Logger?.LogInfo($"[MC012] {Message}");
        }

        private static void EnsureRetryLoop()
        {
            if (_retryLoopStarted || Plugin.MonoInstance == null)
                return;
            _retryLoopStarted = true;
            Plugin.MonoInstance.StartCoroutine(RetryPendingLoop());
        }

        private static IEnumerator RetryPendingLoop()
        {
            var Wait = new WaitForSecondsRealtime(0.5f);
            while (true)
            {
                yield return Wait;
                if (!Sharing || IsHost)
                    continue;
                List<PendingGuestCollect> Due = Arbiter.CollectDueRetries(NowMs);
                for (int i = 0; i < Due.Count; i++)
                {
                    PendingGuestCollect Pending = Due[i];
                    SendCollectReq(Pending);
                    LogBounded($"retry tx={Pending.TxId} id={Pending.StructureId} type={Pending.StructureType} rev={Pending.ExpectedRevision} attempt={Pending.Retries}");
                }
            }
        }

        private static CultStockEntry[] CaptureStock(StructuresData Data)
        {
            if (Data?.Inventory == null || Data.Inventory.Count == 0)
                return Array.Empty<CultStockEntry>();
            int Count = Math.Min(Data.Inventory.Count, CultReconcileArbiter.MaxStockEntries);
            var Entries = new CultStockEntry[Count];
            for (int i = 0; i < Count; i++)
            {
                InventoryItem Item = Data.Inventory[i];
                Entries[i] = Item != null ? new CultStockEntry(Item.type, Item.quantity) : default;
            }
            return Entries;
        }

        private static int CountStock(StructuresData Data)
        {
            if (Data?.Inventory == null)
                return 0;
            int Total = 0;
            for (int i = 0; i < Data.Inventory.Count; i++)
            {
                if (Data.Inventory[i] != null)
                    Total += Data.Inventory[i].quantity;
            }
            return Total;
        }

        private static void ApplyStockToData(StructuresData Data, in CultStructureSnapshot Snap)
        {
            if (Data == null)
                return;
            Data.Inventory ??= new List<InventoryItem>();
            Data.Inventory.Clear();
            if (Snap.Stock != null)
            {
                for (int i = 0; i < Snap.Stock.Length; i++)
                {
                    if (Snap.Stock[i].Quantity > 0)
                        Data.Inventory.Add(new InventoryItem((InventoryItem.ITEM_TYPE)Snap.Stock[i].ItemType, Snap.Stock[i].Quantity));
                }
            }
            Data.SoulCount = Snap.SoulCount;
            Data.Fuel = Snap.Fuel;
            Data.Exhausted = Snap.Exhausted;
        }

        /// <summary>
        /// Refreshes the native Unity MonoBehaviour visual/stock indicators for a cult structure
        /// on the main thread using verified CultOfTheLamb.GameLibs APIs.
        /// </summary>
        internal static void RefreshStructureVisual(int StructureId)
        {
            bool Refreshed = false;
            try
            {
                if (Interaction_OfferingShrine.Shrines != null)
                {
                    for (int i = 0; i < Interaction_OfferingShrine.Shrines.Count; ++i)
                    {
                        Interaction_OfferingShrine Shrine = Interaction_OfferingShrine.Shrines[i];
                        if (Shrine != null && Shrine.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Shrine.ShowItem();
                            Refreshed = true;
                        }
                    }
                }

                if (Interaction_CollectResourceChest.Chests != null)
                {
                    for (int i = 0; i < Interaction_CollectResourceChest.Chests.Count; ++i)
                    {
                        Interaction_CollectResourceChest Chest = Interaction_CollectResourceChest.Chests[i];
                        if (Chest != null && Chest.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Chest.UpdateChest();
                            Refreshed = true;
                        }
                    }
                }

                if (LumberjackStation.LumberjackStations != null)
                {
                    for (int i = 0; i < LumberjackStation.LumberjackStations.Count; ++i)
                    {
                        LumberjackStation Station = LumberjackStation.LumberjackStations[i];
                        if (Station != null && Station.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Station.UpdateChest();
                            Refreshed = true;
                        }
                    }
                }

                if (BuildingShrine.Shrines != null)
                {
                    for (int i = 0; i < BuildingShrine.Shrines.Count; ++i)
                    {
                        BuildingShrine Shrine = BuildingShrine.Shrines[i];
                        if (Shrine != null && Shrine.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Shrine.UpdateBar();
                            Refreshed = true;
                        }
                    }
                }

                if (BuildingShrinePassive.Shrines != null)
                {
                    for (int i = 0; i < BuildingShrinePassive.Shrines.Count; ++i)
                    {
                        BuildingShrinePassive Shrine = BuildingShrinePassive.Shrines[i];
                        if (Shrine != null && Shrine.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Shrine.UpdateBar();
                            Refreshed = true;
                        }
                    }
                }

                if (Interaction_SiloSeeder.SiloSeeders != null)
                {
                    for (int i = 0; i < Interaction_SiloSeeder.SiloSeeders.Count; ++i)
                    {
                        Interaction_SiloSeeder Silo = Interaction_SiloSeeder.SiloSeeders[i];
                        if (Silo != null && Silo.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Silo.UpdateCapacityIndicators();
                            Refreshed = true;
                        }
                    }
                }

                if (Interaction_SiloFertilizer.SiloFertilizers != null)
                {
                    for (int i = 0; i < Interaction_SiloFertilizer.SiloFertilizers.Count; ++i)
                    {
                        Interaction_SiloFertilizer Silo = Interaction_SiloFertilizer.SiloFertilizers[i];
                        if (Silo != null && Silo.Structure?.Structure_Info?.ID == StructureId)
                        {
                            Silo.UpdateCapacityIndicators();
                            Refreshed = true;
                        }
                    }
                }
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning($"[MC012] RefreshStructureVisual({StructureId}) failed: {e.Message}");
            }

            if (Refreshed)
                ++VisualRefreshes;
        }

        private static void OnLocalStructureMutated(StructuresData Data, int BeforeStock, int BeforeSouls)
        {
            if (_applyingRemote || !Sharing || Data == null || Data.Location != FollowerLocation.Base)
                return;

            int AfterStock = CountStock(Data);
            int AfterSouls = Data.SoulCount;
            if (AfterStock == BeforeStock && AfterSouls == BeforeSouls)
                return;

            CultStockEntry[] StockAfter = CaptureStock(Data);
            if (IsHost)
            {
                CultStructureSnapshot Snap = Arbiter.CommitHostMutation(
                    Data.ID, (int)Data.Type, StockAfter, AfterSouls, Data.Fuel, Data.Exhausted);
                SendSnapshot(Snap);
                RefreshStructureVisual(Data.ID);
                LogBounded($"host_commit id={Data.ID} type={(int)Data.Type} stock={BeforeStock}->{AfterStock} souls={BeforeSouls}->{AfterSouls} rev={Snap.HostRevision}");
            }
            else
            {
                EnsureRetryLoop();
                PendingGuestCollect Pending = Arbiter.BeginGuestCollect(
                    Data.ID, (int)Data.Type, NowMs, StockAfter, AfterSouls, Data.Fuel, Data.Exhausted);
                SendCollectReq(Pending);
                RefreshStructureVisual(Data.ID);
                LogBounded($"guest_req id={Data.ID} type={(int)Data.Type} stock={BeforeStock}->{AfterStock} souls={BeforeSouls}->{AfterSouls} tx={Pending.TxId} exp_rev={Pending.ExpectedRevision}");
            }
        }

        /* HOST-ONLY MANUAL RESYNC CULT ***************************************/

        /// <summary>
        /// Host-only rate-limited manual Resync Cult button action.
        /// Reconciles live cult structure stock/visuals + inventory without overwriting saves or replaying rewards.
        /// </summary>
        internal static bool RequestManualResyncCult()
        {
            if (!IsHost || !Sharing || DataManager.Instance == null)
                return false;

            if (!Arbiter.TryBeginManualResync(NowMs, out ulong Seq))
            {
                LogBounded("manual_resync skipped (cooldown active)");
                return false;
            }

            List<StructuresData> BaseStructures = StructureManager.StructuresDataAtLocation(FollowerLocation.Base);
            int Sent = 0;
            if (BaseStructures != null)
            {
                foreach (StructuresData Data in BaseStructures)
                {
                    if (Data == null)
                        continue;
                    if ((Data.Inventory == null || Data.Inventory.Count == 0) && Data.SoulCount == 0 &&
                        Data.Type != StructureBrain.TYPES.OFFERING_STATUE &&
                        Data.Type != StructureBrain.TYPES.COLLECTED_RESOURCES_CHEST &&
                        Data.Type != StructureBrain.TYPES.LUMBERJACK_STATION &&
                        Data.Type != StructureBrain.TYPES.LUMBERJACK_STATION_2 &&
                        Data.Type != StructureBrain.TYPES.BLOODSTONE_MINE &&
                        Data.Type != StructureBrain.TYPES.BLOODSTONE_MINE_2 &&
                        Data.Type != StructureBrain.TYPES.SHRINE &&
                        Data.Type != StructureBrain.TYPES.SHRINE_PASSIVE &&
                        Data.Type != StructureBrain.TYPES.SHRINE_PASSIVE_II &&
                        Data.Type != StructureBrain.TYPES.SHRINE_PASSIVE_III)
                    {
                        continue;
                    }

                    CultStructureSnapshot Snap = Arbiter.CommitHostMutation(
                        Data.ID, (int)Data.Type, CaptureStock(Data), Data.SoulCount, Data.Fuel, Data.Exhausted);
                    SendSnapshot(Snap);
                    RefreshStructureVisual(Data.ID);
                    ++Sent;
                }
            }

            CoopSync.Send(CoopSync.Kind.CultData, Writer =>
            {
                Writer.Write(OpManualResyncCult);
                Writer.Write((byte)1); // Item.Structure
                Writer.Write(0);
                Writer.Write(Seq);
                Writer.Write(Sent);
            });

            ++ManualResyncsSent;
            LogBounded($"manual_resync_cult seq={Seq} structures_sent={Sent}");
            return true;
        }

        /* WIRE ***************************************************************/

        private static void SendCollectReq(PendingGuestCollect Req)
        {
            CoopSync.Send(CoopSync.Kind.CultData, Writer =>
            {
                Writer.Write(OpStructureCollectReq);
                Writer.Write((byte)1); // Item.Structure
                Writer.Write(Req.StructureId);
                Writer.Write(Req.StructureType);
                Writer.Write(Req.TxId);
                Writer.Write(Req.ExpectedRevision);
                Writer.Write(Req.SoulCount);
                Writer.Write(Req.Fuel);
                Writer.Write(Req.Exhausted);
                int Count = Req.Stock?.Length ?? 0;
                Writer.Write((byte)Count);
                for (int i = 0; i < Count; i++)
                {
                    Writer.Write(Req.Stock[i].ItemType);
                    Writer.Write(Req.Stock[i].Quantity);
                }
            });
            ++CollectReqsSent;
        }

        private static void SendSnapshot(CultStructureSnapshot Snap)
        {
            CoopSync.Send(CoopSync.Kind.CultData, Writer =>
            {
                Writer.Write(OpStructureSnapshot);
                Writer.Write((byte)1); // Item.Structure
                Writer.Write(Snap.StructureId);
                Writer.Write(Snap.StructureType);
                Writer.Write(Snap.HostRevision);
                Writer.Write(Snap.AckedTxId);
                Writer.Write((byte)Snap.Status);
                Writer.Write(Snap.SoulCount);
                Writer.Write(Snap.Fuel);
                Writer.Write(Snap.Exhausted);
                int Count = Snap.Stock?.Length ?? 0;
                Writer.Write((byte)Count);
                for (int i = 0; i < Count; i++)
                {
                    Writer.Write(Snap.Stock[i].ItemType);
                    Writer.Write(Snap.Stock[i].Quantity);
                }
            });
            ++SnapshotsSent;
        }

        internal static void OnRelay(byte Op, int StructureId, BinaryReader Reader)
        {
            if (Op == OpStructureCollectReq)
            {
                int StructureType = Reader.ReadInt32();
                ulong TxId = Reader.ReadUInt64();
                ulong ExpectedRev = Reader.ReadUInt64();
                int SoulCount = Reader.ReadInt32();
                int Fuel = Reader.ReadInt32();
                bool Exhausted = Reader.ReadBoolean();
                int Count = Reader.ReadByte();
                var Stock = new CultStockEntry[Count];
                for (int i = 0; i < Count; i++)
                    Stock[i] = new CultStockEntry(Reader.ReadInt32(), Reader.ReadInt32());

                if (!IsHost || !Sharing)
                    return;

                /* Seed host arbiter with live structure stock if not yet tracked */
                if (!Arbiter.TryGetSnapshot(StructureId, out _) &&
                    StructureBrain.TryFindBrainByID(StructureId, out StructureBrain LiveBrain) &&
                    LiveBrain?.Data != null)
                {
                    Arbiter.SeedStructure(StructureId, (int)LiveBrain.Data.Type, 0, CaptureStock(LiveBrain.Data), LiveBrain.Data.SoulCount, LiveBrain.Data.Fuel, LiveBrain.Data.Exhausted);
                }

                CultStructureSnapshot Result = Arbiter.SubmitGuestCollect(
                    TxId, StructureId, StructureType, ExpectedRev, Stock, SoulCount, Fuel, Exhausted);

                if (Result.Status == CultCollectStatus.Applied &&
                    StructureBrain.TryFindBrainByID(StructureId, out StructureBrain Brain) &&
                    Brain?.Data != null)
                {
                    int Before = CountStock(Brain.Data);
                    _applyingRemote = true;
                    try
                    {
                        ApplyStockToData(Brain.Data, in Result);
                    }
                    finally
                    {
                        _applyingRemote = false;
                    }
                    RefreshStructureVisual(StructureId);
                    LogBounded($"host_apply_guest id={StructureId} type={StructureType} stock={Before}->{Result.TotalStockCount()} rev={Result.HostRevision} tx={TxId}");
                }
                else
                {
                    LogBounded($"host_reply_guest id={StructureId} status={Result.Status} rev={Result.HostRevision} tx={TxId}");
                }

                SendSnapshot(Result);
            }
            else if (Op == OpStructureSnapshot)
            {
                int StructureType = Reader.ReadInt32();
                ulong HostRev = Reader.ReadUInt64();
                ulong AckedTxId = Reader.ReadUInt64();
                var Status = (CultCollectStatus)Reader.ReadByte();
                int SoulCount = Reader.ReadInt32();
                int Fuel = Reader.ReadInt32();
                bool Exhausted = Reader.ReadBoolean();
                int Count = Reader.ReadByte();
                var Stock = new CultStockEntry[Count];
                for (int i = 0; i < Count; i++)
                    Stock[i] = new CultStockEntry(Reader.ReadInt32(), Reader.ReadInt32());

                if (IsHost || !Sharing)
                    return;

                var Snap = new CultStructureSnapshot
                {
                    StructureId = StructureId,
                    StructureType = StructureType,
                    HostRevision = HostRev,
                    AckedTxId = AckedTxId,
                    Status = Status,
                    SoulCount = SoulCount,
                    Fuel = Fuel,
                    Exhausted = Exhausted,
                    Stock = Stock
                };

                if (!Arbiter.ApplyHostSnapshotOnGuest(in Snap, out bool Applied, out bool NeedsUi) || !Applied)
                    return;

                if (StructureBrain.TryFindBrainByID(StructureId, out StructureBrain Brain) && Brain?.Data != null)
                {
                    int Before = CountStock(Brain.Data);
                    _applyingRemote = true;
                    try
                    {
                        ApplyStockToData(Brain.Data, in Snap);
                    }
                    finally
                    {
                        _applyingRemote = false;
                    }
                    if (NeedsUi)
                        RefreshStructureVisual(StructureId);
                    ++SnapshotsApplied;
                    LogBounded($"guest_apply id={StructureId} type={StructureType} stock={Before}->{Snap.TotalStockCount()} rev={HostRev} ack_tx={AckedTxId}");
                }
            }
            else if (Op == OpManualResyncCult)
            {
                ulong Seq = Reader.ReadUInt64();
                int Count = Reader.ReadInt32();
                if (!IsHost && Sharing)
                    LogBounded($"guest_manual_resync_ack seq={Seq} structures={Count}");
            }
        }

        /* EVENT-TRIGGERED HARMONY HOOKS (ZERO PER-FRAME FLOOD) ***************/

        [HarmonyPatch(typeof(Structures_OfferingShrine), nameof(Structures_OfferingShrine.CollectOffering))]
        [HarmonyPrefix]
        private static void OfferingShrinePrefix(Structures_OfferingShrine __instance, out (int Stock, int Souls) __state)
        {
            __state = (CountStock(__instance?.Data), __instance?.Data?.SoulCount ?? 0);
        }

        [HarmonyPatch(typeof(Structures_OfferingShrine), nameof(Structures_OfferingShrine.CollectOffering))]
        [HarmonyPostfix]
        private static void OfferingShrinePostfix(Structures_OfferingShrine __instance, (int Stock, int Souls) __state)
        {
            OnLocalStructureMutated(__instance?.Data, __state.Stock, __state.Souls);
        }

        [HarmonyPatch(typeof(Interaction_CollectResourceChest), nameof(Interaction_CollectResourceChest.GiveItem))]
        [HarmonyPrefix]
        private static void ResourceChestGivePrefix(Interaction_CollectResourceChest __instance, out (int Stock, int Souls) __state)
        {
            StructuresData Data = __instance?.Structure?.Structure_Info;
            __state = (CountStock(Data), Data?.SoulCount ?? 0);
        }

        [HarmonyPatch(typeof(Interaction_CollectResourceChest), nameof(Interaction_CollectResourceChest.GiveItem))]
        [HarmonyPostfix]
        private static void ResourceChestGivePostfix(Interaction_CollectResourceChest __instance, (int Stock, int Souls) __state)
        {
            OnLocalStructureMutated(__instance?.Structure?.Structure_Info, __state.Stock, __state.Souls);
        }

        [HarmonyPatch(typeof(LumberjackStation), nameof(LumberjackStation.GiveItem))]
        [HarmonyPrefix]
        private static void LumberjackGivePrefix(LumberjackStation __instance, out (int Stock, int Souls) __state)
        {
            StructuresData Data = __instance?.Structure?.Structure_Info;
            __state = (CountStock(Data), Data?.SoulCount ?? 0);
        }

        [HarmonyPatch(typeof(LumberjackStation), nameof(LumberjackStation.GiveItem))]
        [HarmonyPostfix]
        private static void LumberjackGivePostfix(LumberjackStation __instance, (int Stock, int Souls) __state)
        {
            OnLocalStructureMutated(__instance?.Structure?.Structure_Info, __state.Stock, __state.Souls);
        }

        [HarmonyPatch(typeof(BuildingShrine), nameof(BuildingShrine.GivePlayerSoul))]
        [HarmonyPrefix]
        private static void BuildingShrinePrefix(BuildingShrine __instance, out (int Stock, int Souls) __state)
        {
            StructuresData Data = __instance?.Structure?.Structure_Info;
            __state = (CountStock(Data), Data?.SoulCount ?? 0);
        }

        [HarmonyPatch(typeof(BuildingShrine), nameof(BuildingShrine.GivePlayerSoul))]
        [HarmonyPostfix]
        private static void BuildingShrinePostfix(BuildingShrine __instance, (int Stock, int Souls) __state)
        {
            OnLocalStructureMutated(__instance?.Structure?.Structure_Info, __state.Stock, __state.Souls);
        }

        [HarmonyPatch(typeof(BuildingShrinePassive), nameof(BuildingShrinePassive.GivePlayerSoul))]
        [HarmonyPrefix]
        private static void PassiveShrinePrefix(BuildingShrinePassive __instance, out (int Stock, int Souls) __state)
        {
            StructuresData Data = __instance?.Structure?.Structure_Info;
            __state = (CountStock(Data), Data?.SoulCount ?? 0);
        }

        [HarmonyPatch(typeof(BuildingShrinePassive), nameof(BuildingShrinePassive.GivePlayerSoul))]
        [HarmonyPostfix]
        private static void PassiveShrinePostfix(BuildingShrinePassive __instance, (int Stock, int Souls) __state)
        {
            OnLocalStructureMutated(__instance?.Structure?.Structure_Info, __state.Stock, __state.Souls);
        }
    }
}
