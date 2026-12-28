/*
 * PROJECT:     Cult of the Lamb Multiplayer Mod
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     The tarot reader deals both players the same cards
 * COPYRIGHT:	Copyright 2026 COTLMP contributors
 */

/* IMPORTS ********************************************************************/

using HarmonyLib;
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.CompilerServices;
using UnityEngine;

/* CLASSES & CODE *************************************************************/

namespace COTLMP.Game
{
    /// <summary>
    /// Makes a tarot reading in a dungeon offer both players the same two cards.
    /// </summary>
    /// <remarks>
    /// A seeded roll isn't enough here: the cards come from what the player's save has found,
    /// minus what they hold or met this run, minus cards their fleece or the season rules out,
    /// and a save that never had a reading is dealt the Lovers first. So whoever draws first at
    /// a reader sends the cards, and the other player's reading deals those instead. A card the
    /// other player already holds is drawn again from their own deck.
    /// </remarks>
    internal static class SharedTarot
    {
        /* The cards dealt at each reader, by run, place, reader and card number */
        private static readonly Dictionary<string, (int Card, int Level)> Dealt = new();
        private static readonly ConditionalWeakTable<Interaction_Tarot, StrongBox<int>> Counts = new();

        /* Counters for the test harness report */
        internal static int Sent, Received, Applied;

        /* Per-run dedup for chest/boss tarot & relic drops */
        private static int UnlockDropRun = -1;
        private static readonly HashSet<int> SyncedTarotDrops = new();
        private static readonly HashSet<int> SyncedRelicDrops = new();
        private static bool SuppressUnlockDropRelay;

        private static void EnsureUnlockDropRun()
        {
            int run = CoopSync.CurrentRun;
            if (UnlockDropRun == run)
                return;
            UnlockDropRun = run;
            SyncedTarotDrops.Clear();
            SyncedRelicDrops.Clear();
        }

        internal static void OnUnlockDrop(BinaryReader Reader)
        {
            byte dropKind = Reader.ReadByte();
            int itemId = Reader.ReadInt32();
            if (!CoopSync.InSession || DataManager.Instance == null)
                return;

            EnsureUnlockDropRun();
            bool prev = SuppressUnlockDropRelay;
            SuppressUnlockDropRelay = true;
            try
            {
                if (dropKind == 1)
                {
                    var card = (TarotCards.Card)itemId;
                    SyncedTarotDrops.Add(itemId);
                    if (DataManager.Instance.PlayerFoundTrinkets != null && !DataManager.Instance.PlayerFoundTrinkets.Contains(card))
                        DataManager.Instance.PlayerFoundTrinkets.Add(card);
                    var player = PlayerFarming.Instance;
                    if (player != null && LocationManager.LocationIsDungeon(PlayerFarming.Location) &&
                        !PlayerFleeceManager.FleecePreventTarotCards() && !TrinketManager.HasTrinket(card, player))
                    {
                        TrinketManager.AddTrinket(new TarotCards.TarotCard(card, 0), player);
                    }
                    ++Applied;
                    Plugin.Logger?.LogInfo($"[COOP] Synced chest/boss tarot drop {card}");
                }
                else if (dropKind == 2)
                {
                    var relic = (RelicType)itemId;
                    SyncedRelicDrops.Add(itemId);
                    if (relic != RelicType.None && (DataManager.Instance.PlayerFoundRelics == null || !DataManager.Instance.PlayerFoundRelics.Contains(relic)))
                        DataManager.UnlockRelic(relic);
                    ++Applied;
                    Plugin.Logger?.LogInfo($"[COOP] Synced chest/boss relic unlock {relic}");
                }
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning($"[COOP] Syncing chest/boss unlock drop failed: {e.Message}");
            }
            finally
            {
                SuppressUnlockDropRelay = prev;
            }
        }

        /// <summary>
        /// Both players dealt the same cards at a reader (as before 0.3.6); off: each draws their own
        /// </summary>
        internal static bool SameCards = false;

        private static string Key(Interaction_Tarot Reader, int Number) =>
            $"{CoopSync.CurrentRun}|{CoopSync.CurrentPlace()}|{Mathf.RoundToInt(Reader.transform.position.x * 2f)},{Mathf.RoundToInt(Reader.transform.position.y * 2f)}|{Number}";

        /// <summary>
        /// The partner's cards at a reader.
        /// </summary>
        public static void OnRelay(BinaryReader Reader)
        {
            string Id = Reader.ReadString();
            int Card = Reader.ReadInt32(), Level = Reader.ReadInt32();
            ++Received;
            if (!Dealt.ContainsKey(Id))
                Dealt[Id] = (Card, Level);
            Plugin.Logger?.LogInfo($"[COOP] The partner was dealt {(TarotCards.Card)Card} {Level} at {Id}");
        }

        [HarmonyPatch]
        private static class SharedTarotPatches
        {
            [HarmonyPatch(typeof(Interaction_Tarot), "GetCard")]
            [HarmonyPrefix]
            private static bool GetCard(Interaction_Tarot __instance, ref TarotCards.TarotCard __result, out string __state)
            {
                __state = null;
                /* Each player builds their own: their own cards from their own deck */
                if (!SameCards || !CoopSync.InSession || CoopSync.CurrentRun == 0)
                    return true;

                StrongBox<int> Count = Counts.GetOrCreateValue(__instance);
                string Id = Key(__instance, Count.Value++);
                __state = Id;
                if (!Dealt.TryGetValue(Id, out var Card))
                    return true;

                PlayerFarming Player = __instance.playerFarming;
                TarotCards.TarotCard Shared = new((TarotCards.Card)Card.Card, Card.Level);
                if (Player != null && TrinketManager.HasTrinket(Shared.CardType, Player))
                {
                    Plugin.Logger?.LogInfo($"[COOP] We already hold {Shared.CardType}, drawing our own");
                    return true;
                }

                if (Player != null)
                    TrinketManager.AddEncounteredTrinket(Shared, Player);
                /* Our first reading is this one: no Lovers later */
                DataManager.Instance.FirstTarot = true;
                __result = Shared;
                ++Applied;
                Plugin.Logger?.LogInfo($"[COOP] Dealt the partner's {Shared.CardType} {Shared.UpgradeIndex} at {Id}");
                return false;
            }

            [HarmonyPatch(typeof(Interaction_Tarot), "GetCard")]
            [HarmonyPostfix]
            private static void GotCard(TarotCards.TarotCard __result, string __state)
            {
                if (__state == null || __result == null || Dealt.ContainsKey(__state))
                    return;
                Dealt[__state] = ((int)__result.CardType, __result.UpgradeIndex);
                try
                {
                    CoopSync.Send(CoopSync.Kind.TarotDraw, Writer =>
                    {
                        Writer.Write(__state);
                        Writer.Write((int)__result.CardType);
                        Writer.Write(__result.UpgradeIndex);
                    });
                    ++Sent;
                    Plugin.Logger?.LogInfo($"[COOP] Dealt {__result.CardType} {__result.UpgradeIndex} at {__state}, sent to the partner");
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogWarning($"[COOP] Sending the tarot cards failed: {e.Message}");
                }
            }

            [HarmonyPatch(typeof(TarotCustomTarget), nameof(TarotCustomTarget.Create))]
            [HarmonyPostfix]
            private static void OnTarotCustomTargetCreate(TarotCards.Card CardType)
            {
                if (!CoopSync.InSession || SuppressUnlockDropRelay)
                    return;
                EnsureUnlockDropRun();
                int id = (int)CardType;
                if (!SyncedTarotDrops.Add(id))
                    return;
                CoopSync.Send(CoopSync.Kind.UnlockDrop, Writer =>
                {
                    Writer.Write((byte)1);
                    Writer.Write(id);
                });
                ++Sent;
            }

            [HarmonyPatch(typeof(RelicCustomTarget), nameof(RelicCustomTarget.Create))]
            [HarmonyPostfix]
            private static void OnRelicCustomTargetCreate(RelicType relicType)
            {
                if (!CoopSync.InSession || SuppressUnlockDropRelay || relicType == RelicType.None)
                    return;
                EnsureUnlockDropRun();
                int id = (int)relicType;
                if (!SyncedRelicDrops.Add(id))
                    return;
                CoopSync.Send(CoopSync.Kind.UnlockDrop, Writer =>
                {
                    Writer.Write((byte)2);
                    Writer.Write(id);
                });
                ++Sent;
            }
        }
    }
}

/* EOF */
