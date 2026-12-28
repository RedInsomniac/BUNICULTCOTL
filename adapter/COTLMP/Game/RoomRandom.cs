/*
 * PROJECT:     Cult of the Lamb Multiplayer Mod
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Chests, podiums, tarot and other room events roll the same for both players
 * COPYRIGHT:	Copyright 2026 COTLMP contributors
 */

/* IMPORTS ********************************************************************/

using COTLMP.Debug;
using HarmonyLib;
using MMBiomeGeneration;
using System;
using System.Collections;
using System.Collections.Generic;
using System.Reflection;
using System.Runtime.CompilerServices;
using UnityEngine;

/* CLASSES & CODE *************************************************************/

namespace COTLMP.Game
{
    /// <summary>
    /// Makes a room's events come out the same in both games, while each player goes through
    /// them on their own.
    /// </summary>
    /// <remarks>
    /// Chest type and contents, weapon and relic podiums, tarot draws and whatever an interaction
    /// rolls when used all come from UnityEngine.Random, whose state differs between the two games.
    /// Right before each of those rolls the state is set from the room's seed, the run and what is
    /// being rolled (with a count, so the second draw differs from the first). Both players then
    /// get the same chest, the same weapons to choose from, the same cards, and each one opens,
    /// picks or skips in their own time. What a chest drops stays with whoever opened it: both
    /// open their own copy, so sharing those pickups would give everything twice.
    /// </remarks>
    internal static class RoomRandom
    {
        private static readonly Harmony Coroutines = new("cotlmp.roomrandom");
        private static readonly Dictionary<string, int> Counts = new();
        private static readonly ConditionalWeakTable<object, StrongBox<int>> Steps = new();

        /* Chest drops stay local, see SharedPickups */
        private static readonly HashSet<PickUp> ChestDrops = new();
        private static Vector3 ChestAt;
        private static float ChestOpenedAt = -100f;

        /* Counters for the test harness report */
        internal static int Seeded;

        public static void Initialize()
        {
            BiomeGenerator.OnBiomeChangeRoom += () =>
            {
                Counts.Clear();
                ChestDrops.Clear();
            };
            PatchChestCoroutines();
            PatchMissionaryCoroutine();
            PatchPickers();
        }

        private static int Hash(string Text)
        {
            unchecked
            {
                uint Value = 2166136261;
                foreach (char C in Text)
                    Value = (Value ^ C) * 16777619;
                return (int)Value;
            }
        }

        /// <summary>
        /// Sets UnityEngine.Random from the room and what is about to be rolled, the n-th time it is rolled here
        /// </summary>
        private static void Seed(string What, int? Step = null)
        {
            if (!CoopSync.InSession)
                return;
            BiomeRoom Room = BiomeGenerator.Instance?.CurrentRoom;
            if (Room == null)
                return;

            int Count;
            if (Step.HasValue)
            {
                Count = Step.Value;
            }
            else
            {
                Counts.TryGetValue(What, out Count);
                Counts[What] = Count + 1;
            }

            unchecked
            {
                UnityEngine.Random.InitState(Room.Seed * 31 + CoopSync.CurrentRun * 17 + Hash(What) * 7 + Count);
            }
            ++Seeded;
        }

        private static string At(Component Thing) =>
            $"{Mathf.RoundToInt(Thing.transform.position.x * 2f)},{Mathf.RoundToInt(Thing.transform.position.y * 2f)}";

        /// <summary>
        /// True for an item that came out of our own chest
        /// </summary>
        internal static bool IsChestDrop(PickUp Item) => Item != null && ChestDrops.Contains(Item);

        /// <summary>
        /// The chest's reward coroutines roll as they go: set the state on each step of each of them
        /// </summary>
        private static void PatchChestCoroutines()
        {
            try
            {
                HarmonyMethod Prefix = new(typeof(RoomRandom).GetMethod(nameof(ChestStep), BindingFlags.NonPublic | BindingFlags.Static));
                foreach (MethodInfo Method in typeof(Interaction_Chest).GetMethods(BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.DeclaredOnly))
                {
                    if (Method.ReturnType != typeof(IEnumerator) || !Method.Name.Contains("Reward"))
                        continue;
                    MethodInfo MoveNext = AccessTools.EnumeratorMoveNext(Method);
                    if (MoveNext != null)
                        Coroutines.Patch(MoveNext, prefix: Prefix);
                }
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning($"[COOP] Can't hook the chest rewards: {e.Message}");
            }
        }

        private static void PatchMissionaryCoroutine()
        {
            try
            {
                MethodInfo next = AccessTools.EnumeratorMoveNext(AccessTools.Method(typeof(Interaction_Chest), "SpawnMissionaryFollowerIE"));
                if (next == null)
                    throw new MissingMethodException("Interaction_Chest.SpawnMissionaryFollowerIE.MoveNext");
                Coroutines.Patch(next,
                    prefix: new HarmonyMethod(typeof(RoomRandom).GetMethod(nameof(MissionaryStep), BindingFlags.NonPublic | BindingFlags.Static)),
                    finalizer: new HarmonyMethod(typeof(RoomRandom).GetMethod(nameof(MissionaryEnd), BindingFlags.NonPublic | BindingFlags.Static)));
            }
            catch (Exception e) { Plugin.Logger?.LogWarning($"[MISSIONARY] Unable to hook native coroutine: {e.Message}"); }
        }

        private sealed class MissionaryScope
        {
            public UnityEngine.Random.State Previous;
            public int State, Run;
            public string Place, At;
        }

        private static void MissionaryStep(object __instance, out MissionaryScope __state)
        {
            __state = null;
            try
            {
                if (!CoopSync.InSession)
                    return;
                var traverse = Traverse.Create(__instance);
                int state = traverse.Field("<>1__state").GetValue<int>();
                string place = CoopSync.CurrentPlace();
                int run = CoopSync.CurrentRun;
                var room = BiomeGenerator.Instance?.CurrentRoom;
                if (room == null || !RescueEncounterPolicy.MissionaryRoll(true, place != null && place.Contains("#"), run, state))
                    return;
                if (!(traverse.Field("<>4__this").GetValue() is Interaction_Chest chest) || chest == null)
                    return;
                var position = chest.transform.position;
                int seed = RescueEncounterPolicy.MissionarySeed(room.Seed, run, Mathf.RoundToInt(position.x * 2f), Mathf.RoundToInt(position.y * 2f), state);
                __state = new MissionaryScope { Previous = UnityEngine.Random.state, State = state, Place = place, Run = run, At = At(chest) };
                UnityEngine.Random.InitState(seed);
            }
            catch (Exception e)
            {
                if (__state != null) UnityEngine.Random.state = __state.Previous;
                __state = null;
                Plugin.Logger?.LogWarning($"[MISSIONARY] Seed skipped: {e.Message}");
            }
        }

        private static Exception MissionaryEnd(object __instance, MissionaryScope __state, Exception __exception)
        {
            if (__state != null)
            {
                UnityEngine.Random.state = __state.Previous;
                try
                {
                    var traverse = Traverse.Create(__instance);
                    var follower = traverse.Field("<followerInfo>5__2").GetValue<FollowerInfo>();
                    var ids = DataManager.Instance?.Followers_OnMissionary_IDs;
                    var convo = MMTools.MMConversation.CURRENT_CONVERSATION;
                    string first = convo?.Entries != null && convo.Entries.Count > 0 ? convo.Entries[0]?.TermToSpeak : null;
                    Plugin.Logger?.LogInfo($"[MISSIONARY] run={__state.Run} place={__state.Place} chest={__state.At} stage={__state.State} pool-count={ids?.Count ?? 0} chosen-id={follower?.ID} chosen-skin={follower?.SkinName} term={first ?? "-"} error={__exception?.GetType().Name ?? "-"}");
                }
                catch (Exception e) { Plugin.Logger?.LogWarning($"[MISSIONARY] diagnostics: {e.Message}"); }
            }
            return __exception;
        }
        /* What a room's grass, bushes and decorations come up as, picked by each spot as the room comes up */
        private static readonly (Type Type, string Method)[] Pickers =
        {
            (typeof(RandomBushPicker), "UpdateObject"),
            (typeof(RandomGrassPicker), "UpdateGrass"),
            (typeof(RandomChildPickerWeighted), "SelectObejct"),
            (typeof(RandomInstantiator), "Start"),
            (typeof(randomChildPicker), "Start"),
            (typeof(DecorationPercentageSelector), "Start"),
        };

        /// <summary>
        /// The same grass, bushes and decorations in both games: each spot rolls from the room and where it is
        /// </summary>
        private static void PatchPickers()
        {
            HarmonyMethod Prefix = new(typeof(RoomRandom).GetMethod(nameof(PickerRoll), BindingFlags.NonPublic | BindingFlags.Static));
            foreach (var (Type, Name) in Pickers)
            {
                try
                {
                    MethodInfo Method = AccessTools.Method(Type, Name);
                    if (Method == null)
                        Plugin.Logger?.LogWarning($"[COOP] No {Type.Name}.{Name} to seed");
                    else
                        Coroutines.Patch(Method, prefix: Prefix);
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogWarning($"[COOP] Can't seed {Type.Name}.{Name}: {e.Message}");
                }
            }
            try
            {
                /* Rolls after its first frame */
                MethodInfo MoveNext = AccessTools.EnumeratorMoveNext(AccessTools.Method(typeof(DungeonObjectInstantiator), "Spawn"));
                if (MoveNext != null)
                    Coroutines.Patch(MoveNext, prefix: new HarmonyMethod(typeof(RoomRandom).GetMethod(nameof(InstantiatorStep), BindingFlags.NonPublic | BindingFlags.Static)));
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning($"[COOP] Can't seed the dungeon decorations: {e.Message}");
            }
        }

        private static void PickerRoll(Component __instance)
        {
            if (__instance != null)
                Seed(__instance.GetType().Name + "@" + At(__instance), 0);
        }

        private static void InstantiatorStep(object __instance)
        {
            if (Traverse.Create(__instance).Field("<>4__this").GetValue() is Component Owner && Owner != null)
                Seed("DungeonObjectInstantiator@" + At(Owner), 0);
        }

        private static void ChestStep(object __instance)
        {
            StrongBox<int> Step = Steps.GetOrCreateValue(__instance);
            Seed("chest-step:" + __instance.GetType().Name, Step.Value++);
        }

        [HarmonyPatch]
        private static class RoomRandomPatches
        {
            // Both native recruit info and displayed villager info are generated synchronously in Start.
            // Scope the random state to this actor, not the rest of the room; never change follower IDs.
            [HarmonyPatch(typeof(Interaction_Follower), "Start")]
            [HarmonyPrefix]
            private static void RescueStart(Interaction_Follower __instance, out UnityEngine.Random.State? __state)
            {
                __state = null;
                try
                {
                    if (__instance == null || !CoopSync.InSession)
                        return;
                    BiomeGenerator generator = BiomeGenerator.Instance;
                    BiomeRoom room = generator?.CurrentRoom;
                    string place = CoopSync.CurrentPlace();
                    if (room == null || place == null || !place.Contains("#"))
                        return;
                    bool quest = false;
                    // The native Start selects the first matching find-follower objective by dungeon location.
                    foreach (ObjectivesData objective in DataManager.Instance.Objectives)
                        if (objective is Objectives_FindFollower find && find.TargetLocation == generator.DungeonLocation)
                            quest = true;
                    if (!RescueEncounterPolicy.CanSeed(true, true, CoopSync.CurrentRun, __instance.ForceSpecificSkin, quest))
                        return;
                    int index = Traverse.Create(__instance).Field("index").GetValue<int>();
                    Vector3 at = __instance.transform.position;
                    int seed = RescueEncounterPolicy.Seed(room.Seed, CoopSync.CurrentRun,
                        Mathf.RoundToInt(at.x * 2f), Mathf.RoundToInt(at.y * 2f), index);
                    __state = UnityEngine.Random.state;
                    UnityEngine.Random.InitState(seed);
                }
                catch (Exception e)
                {
                    if (__state.HasValue)
                        UnityEngine.Random.state = __state.Value;
                    __state = null;
                    Plugin.Logger?.LogWarning($"[RESCUE] generation seed skipped: {e.Message}");
                }
            }

            [HarmonyPatch(typeof(Interaction_Follower), "Start")]
            [HarmonyFinalizer]
            private static Exception RescueEnd(Interaction_Follower __instance, UnityEngine.Random.State? __state, Exception __exception)
            {
                if (__state.HasValue)
                    UnityEngine.Random.state = __state.Value;
                if (__instance != null && CoopSync.InSession && __exception == null)
                {
                    try
                    {
                        var display = Traverse.Create(__instance).Field("v_i").GetValue<Villager_Info>();
                        var recruit = __instance.followerInfo;
                        Plugin.Logger?.LogInfo($"[RESCUE] run={CoopSync.CurrentRun} place={CoopSync.CurrentPlace()} index={Traverse.Create(__instance).Field("index").GetValue<int>()} at={At(__instance)} scoped={__state.HasValue} display={display?.SkinName}/{display?.SkinVariation}/{display?.SkinColour} recruit={recruit?.SkinName}/{recruit?.SkinVariation}/{recruit?.SkinColour} id={recruit?.ID}");
                    }
                    catch (Exception e) { Plugin.Logger?.LogWarning($"[RESCUE] diagnostics: {e.Message}"); }
                }
                return __exception;
            }
            [HarmonyPatch(typeof(Interaction_Chest), "SetTypeOfChest")]
            [HarmonyPrefix]
            private static void ChestType() => Seed("chest-type");

            [HarmonyPatch(typeof(Interaction_Chest), nameof(Interaction_Chest.Reveal))]
            [HarmonyPrefix]
            private static void ChestReveal(Interaction_Chest __instance)
            {
                Seed("chest-reveal");
                ChestAt = __instance.transform.position;
                ChestOpenedAt = Time.time;
            }

            [HarmonyPatch(typeof(Interaction_Chest), "SelectReward")]
            [HarmonyPrefix]
            private static void ChestReward() => Seed("chest-reward");

            [HarmonyPatch(typeof(Interaction_Chest), "SelectReward")]
            [HarmonyPostfix]
            private static void ChestRewardPicked(Interaction_Chest __instance)
            {
                if (CoopSync.InSession)
                    Plugin.Logger?.LogInfo($"[COOP] Chest in {CoopSync.CurrentPlace()}: {Traverse.Create(__instance).Field("TypeOfChest").GetValue()} with {Traverse.Create(__instance).Field("pickedReward").GetValue()}");
            }

            [HarmonyPatch(typeof(Interaction_WeaponSelectionPodium), nameof(Interaction_WeaponSelectionPodium.OnEnableInteraction))]
            [HarmonyPrefix]
            private static void Podium(Interaction_WeaponSelectionPodium __instance) => Seed("podium@" + At(__instance));

            [HarmonyPatch(typeof(TarotCards), nameof(TarotCards.DrawRandomCard))]
            [HarmonyPrefix]
            private static void Tarot() => Seed(Plugin.GlobalsInternal.IsServerCreator ? "tarot" : "tarot-friend");

            /// <summary>
            /// A breakable decoration is one of several (barrel, crate, bone pile), picked once per
            /// kind in each room: the same one in both games, else they break different things
            /// </summary>
            [HarmonyPatch(typeof(BreakableDecorationObject), "Start")]
            [HarmonyPrefix]
            private static void Decoration(BreakableDecorationObject __instance)
            {
                if (__instance.DestructableAsset != null)
                    Seed("decoration:" + __instance.DestructableAsset.name, 0);
            }

            [HarmonyPatch(typeof(RandomObjectPicker), "Start")]
            [HarmonyPrefix]
            private static void Picker(RandomObjectPicker __instance) => Seed("picker@" + At(__instance));

            [HarmonyPatch(typeof(Interaction), nameof(Interaction.OnInteract))]
            [HarmonyPrefix]
            private static void Interact(Interaction __instance)
            {
                if (__instance != null)
                    Seed("interact:" + __instance.GetType().Name + "@" + At(__instance));
            }

            /// <summary>
            /// What lands next to our chest while it gives out its reward is the chest's
            /// </summary>
            [HarmonyPatch(typeof(InventoryItem), nameof(InventoryItem.Spawn), new[] { typeof(InventoryItem.ITEM_TYPE), typeof(int), typeof(Vector3), typeof(float), typeof(Action<PickUp>) })]
            [HarmonyPostfix]
            private static void Spawned(PickUp __result, Vector3 position)
            {
                if (__result == null || Time.time - ChestOpenedAt > 15f)
                    return;
                Vector3 Gap = position - ChestAt;
                Gap.z = 0f;
                if (Gap.magnitude < 2.5f && ChestDrops.Add(__result) && CoopSync.InSession)
                    Plugin.Logger?.LogInfo($"[COOP] Chest drop {__result.type} x{__result.Quantity}");
            }
        }
    }
}

/* EOF */
