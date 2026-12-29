using HarmonyLib;
using MMTools;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.CompilerServices;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace COTLMP.Game
{
    // Native doctrine stones are interactions, not ordinary inventory pickups.
    // Relay only a verified native collection and replay it against the exact local
    // spawned stone. No synthetic inventory or fragment changes on receipt.
    [HarmonyPatch]
    internal static class DoctrineStoneSync
    {
        private sealed class Stone
        {
            internal string Key;
            internal int Run;
            internal string Place;
            internal bool Collected;
        }
        private sealed class Collection
        {
            internal Stone Stone;
            internal int Total;
            internal long PeerEpoch;
        }
        private static readonly ConditionalWeakTable<Interaction_DoctrineStone, Stone> Stones = new();
        private static bool replaying;
        private static readonly System.Reflection.FieldInfo NativeCollectRoutine =
            AccessTools.Field(typeof(PlayerDoctrineStone), "collectRoutine");
        private static readonly System.Reflection.FieldInfo NativeIncrementFinished =
            AccessTools.Field(typeof(PlayerDoctrineStone), "increamentCountSequenceFinished");
        private static float pendingUntil;
        private static DataManager currentData;
        private static long peerEpoch = -1;
        private static readonly HashSet<string> Accepted = new();
        private static int acceptedRun;
        private sealed class Pending
        {
            internal int Run, Prior;
            internal string Place, Key;
            internal float At;
            internal long Epoch;
            internal uint From;
        }
        private static readonly Dictionary<string, Pending> PendingEvents = new();

        internal static bool NativeBusy
        {
            get
            {
                if (currentData != DataManager.Instance) return false;
                if (Time.realtimeSinceStartup < pendingUntil) return true;
                var display = PlayerFarming.Instance?.PlayerDoctrineStone;
                return display != null && ((NativeCollectRoutine?.GetValue(display) is Coroutine) ||
                    (NativeIncrementFinished?.GetValue(display) is bool finished && !finished));
            }
        }

        private static bool Session()
            => CoopSync.InSession && CultSync.IsReady && VersionCheck.IsPartnerCompatible();

        private static void Scope(int run)
        {
            if (VersionCheck.PartnerEpoch != peerEpoch || acceptedRun != run || currentData != DataManager.Instance)
            {
                Accepted.Clear();
                PendingEvents.Clear();
                peerEpoch = VersionCheck.PartnerEpoch;
                acceptedRun = run;
                if (currentData != DataManager.Instance) pendingUntil = 0f;
                currentData = DataManager.Instance;
            }
        }

        private static string MakeKey(Interaction_DoctrineStone stone, int run, string place)
        {
            // Capture the spawn position, before a magnet moves the object. The
            // quantized key is checked for uniqueness against actual local native
            // candidates. If layouts diverge, fail closed instead of granting a stone.
            Vector3 at = stone.transform.position;
            if (!CombatRoomPolicy.Finite(at.x, at.y) || Mathf.Abs(at.x) > 10000f || Mathf.Abs(at.y) > 10000f ||
                run == 0 || string.IsNullOrEmpty(place) || !place.Contains("#") || place.Length > 160)
                return null;
            return place + "|" + Mathf.RoundToInt(at.x * 8f) + "," + Mathf.RoundToInt(at.y * 8f);
        }

        [HarmonyPatch(typeof(Interaction_DoctrineStone), "Start")]
        [HarmonyPostfix]
        private static void Spawn(Interaction_DoctrineStone __instance)
        {
            if (!CoopSync.InSession || __instance == null) return;
            int run = CoopSync.CurrentRun;
            string place = CoopSync.CurrentPlace();
            string key = MakeKey(__instance, run, place);
            if (key != null)
                Stones.GetValue(__instance, _ => new Stone { Key = key, Run = run, Place = place });
        }

        [HarmonyPatch(typeof(Interaction_DoctrineStone), "Collect")]
        [HarmonyPrefix]
        private static bool BeforeCollect(Interaction_DoctrineStone __instance, out Collection __state)
        {
            __state = null;
            if (!Session()) return true;
            if (__instance == null || DataManager.Instance == null) return true;
            // Only the native local player's state may consume an interaction.
            // A magnet callback may run without Interaction.OnInteract setting state.
            // Bind it back to the local collector rather than letting a remote puppet
            // increment the counter without the native doctrine callback.
            var local = PlayerFarming.Instance;
            if (local == null || local.state == null || !PlayerFarming.players.Contains(local)) return true;
            var magnet = __instance.GetComponent<PickUp>();
            bool localState = __instance.state == local.state;
            bool localMagnet = magnet != null && magnet.Player == local.gameObject;
            if (!replaying && magnet != null && magnet.MagnetToPlayer && magnet.Player != null &&
                magnet.Player != local.gameObject) return false;
            bool localNearby = (local.transform.position - __instance.transform.position).sqrMagnitude < 4f;
            if (!replaying && !ProgressionPolicy.NativeStoneActor(localState, localMagnet, __instance.state == null, localNearby))
                return false;
            __instance.state = local.state;
            __instance.playerFarming = local;
            int run = CoopSync.CurrentRun;
            Scope(run);
            Stone record = Stones.GetValue(__instance, _ => new Stone());
            if (record.Collected) return false; // one native object, one native collection
            record.Collected = true;
            int total = DataManager.Instance.DoctrineStoneTotalCount;
            if (record.Key != null && record.Run == run && record.Place == CoopSync.CurrentPlace())
                Accepted.Add(record.Key + "|" + total);
            pendingUntil = Time.realtimeSinceStartup + 8f;
            if (!replaying && Session() && record.Key != null && record.Run == run && record.Place == CoopSync.CurrentPlace())
                __state = new Collection { Stone = record, Total = total, PeerEpoch = peerEpoch };
            return true;
        }

        [HarmonyPatch(typeof(Interaction_DoctrineStone), "Collect")]
        [HarmonyPostfix]
        private static void AfterCollect(Collection __state)
        {
            if (__state == null || DataManager.Instance == null || !Session() || __state.PeerEpoch != VersionCheck.PartnerEpoch ||
                DataManager.Instance.DoctrineStoneTotalCount != __state.Total + 1) return;
            CoopSync.Send(CoopSync.Kind.DoctrineStone, writer =>
            {
                writer.Write(__state.Stone.Run);
                writer.Write(__state.Stone.Place);
                writer.Write(__state.Stone.Key);
                writer.Write(__state.Total);
            });
        }

        internal static void OnRelay(uint from, BinaryReader reader)
        {
            int run = reader.ReadInt32();
            string place = reader.ReadString();
            string key = reader.ReadString();
            int prior = reader.ReadInt32();
            if (reader.BaseStream.Position != reader.BaseStream.Length || key.Length > 192 ||
                string.IsNullOrEmpty(place) || place.Length > 160 ||
                !key.StartsWith(place + "|", StringComparison.Ordinal) || !Session() ||
                from != VersionCheck.PartnerPeerId || DataManager.Instance == null ||
                run == 0 || run != CoopSync.CurrentRun || prior < 0) return;
            Scope(run);
            string id = key + "|" + prior;
            if (Accepted.Contains(id) || PendingEvents.ContainsKey(id) || PendingEvents.Count >= 32) return;
            PendingEvents.Add(id, new Pending { Run = run, Place = place, Key = key, Prior = prior,
                At = Time.realtimeSinceStartup, From = from, Epoch = peerEpoch });
            Tick();
        }

        internal static void Tick()
        {
            Scope(CoopSync.CurrentRun);
            if (!Session() || DataManager.Instance == null)
            {
                PendingEvents.Clear();
                return;
            }
            string actualPlace = CoopSync.CurrentPlace();
            foreach (var pair in PendingEvents.ToArray())
            {
                var pending = pair.Value;
                if (!ProgressionPolicy.PendingStoneLive(Accepted.Contains(pair.Key), pending.Epoch, peerEpoch,
                    pending.From, VersionCheck.PartnerPeerId, pending.Run, CoopSync.CurrentRun,
                    Time.realtimeSinceStartup - pending.At, pending.Prior, DataManager.Instance.DoctrineStoneTotalCount))
                {
                    PendingEvents.Remove(pair.Key);
                    continue;
                }
                if (pending.Place != actualPlace || RoomSync.NativeSceneBusy || MMConversation.isPlaying ||
                    NativeBusy || DataManager.Instance.DoctrineStoneTotalCount != pending.Prior) continue;

                // Require exact observed spawn identity and an unconsumed native object.
                // Never fabricate a missing or ambiguous pickup.
                var candidates = Interaction_DoctrineStone.DoctrineStones.Where(x => x != null &&
                    x.gameObject.activeInHierarchy && x.gameObject.scene == SceneManager.GetActiveScene() &&
                    Stones.TryGetValue(x, out var s) && !s.Collected && s.Run == pending.Run &&
                    s.Place == pending.Place && s.Key == pending.Key).Take(2).ToArray();
                if (!ProgressionPolicy.StoneEventScope(true, true, pending.Run, CoopSync.CurrentRun,
                    pending.Place, actualPlace, pending.Prior, DataManager.Instance.DoctrineStoneTotalCount, candidates.Length))
                    continue;
                var local = PlayerFarming.Instance;
                if (local == null || local.state == null || local.PlayerDoctrineStone == null ||
                    local.health == null || local.health.HP <= 0f || !PlayerFarming.players.Contains(local)) continue;
                if (local.state.CURRENT_STATE != StateMachine.State.Idle &&
                    local.state.CURRENT_STATE != StateMachine.State.Moving) continue;
                // Remove before invoking the native callback, even if it throws.
                PendingEvents.Remove(pair.Key);
                replaying = true;
                try
                {
                    candidates[0].OnInteract(local.state);
                    if (DataManager.Instance.DoctrineStoneTotalCount == pending.Prior + 1)
                        Plugin.Logger?.LogInfo("[MC021] Replayed matched native doctrine stone interaction.");
                }
                catch (Exception e) { Plugin.Logger?.LogWarning("[MC021] Native stone replay failed: " + e.Message); }
                finally { replaying = false; }
                break; // allow the native collection animation to settle first
            }
        }
    }
}
