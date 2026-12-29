/*
 * PROJECT:     Cult of the Lamb Multiplayer Mod
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Shared dungeon runs: same layout for both players and shared enemy health
 * COPYRIGHT:	Copyright 2026 COTLMP contributors
 */

/* IMPORTS ********************************************************************/

using COTLMP.Debug;
using HarmonyLib;
using MMBiomeGeneration;
using MMRoomGeneration;
using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using UnityEngine;
using UnityEngine.SceneManagement;

/* CLASSES & CODE *************************************************************/

namespace COTLMP.Game
{
    /// <summary>
    /// Keeps two players' dungeon runs close enough to play them together.
    /// </summary>
    /// <remarks>
    /// Each player still plays their own save, so nothing here is authoritative.
    /// <list type="bullet">
    /// <item>A run gets an id that both players share. A floor's seed is derived from it,
    /// so both players get the same rooms. The game draws every floor seed from
    /// DataManager.RandomSeed, which we replace just before BiomeGenerator.Start draws it.</item>
    /// <item>UnityEngine.Random is reset from the room seed when a room is generated or
    /// entered, so the same room gets the same enemies on both sides.</item>
    /// <item>Enemies are matched by place, name and the order they appear in. When one side
    /// damages an enemy, its health fraction goes to the other side, which lowers its own
    /// copy to match and kills it at zero.</item>
    /// </list>
    /// </remarks>
    internal static class CoopSync
    {
        internal enum Kind : byte
        {
            RunStart = 1,
            EnemyHealth = 2,
            /* RoomSync */
            Place = 3,
            EnemySnapshot = 4,
            PlayerHit = 5,
            /* Shared pickups */
            PickedUp = 6,
            /* CoopLife */
            Life = 7,
            Revive = 8,
            /* ClearedRooms */
            RoomCleared = 9,
            /* Dialogs */
            Dialog = 10,
            /* HazardSync */
            HazardSpawn = 11,
            /* 12 was the host's reward pools, no longer needed on the host's save */
            /* HazardSync */
            HazardMove = 13,
            HazardGone = 14,
            /* ConnectionQuality */
            NetPing = 15,
            NetPong = 16,
            /* A player (re)joined: the others send what they know of the shared run */
            Hello = 17,
            /* MapSync */
            Map = 18,
            /* SharedTarot */
            TarotDraw = 19,
            /* 20 was the host's clock for a friend on their own save, now CultTime */
            /* PropSync */
            PropBroken = 21,
            /* PuppetSync */
            PuppetPose = 22,
            /* HostSave */
            SaveRequest = 23,
            SaveChunk = 24,
            /* CultSync */
            CultReady = 25,
            CultData = 26,
            CultItems = 27,
            CultTime = 28,
            CultPoses = 29,
            /* CultHands */
            CultHands = 30,
            /* CultResources */
            CultHit = 31,
            /* CultCheck */
            CultCheck = 32,
            CultCheckAsk = 33,
            CultCheckList = 34,
            CultFixAsk = 35,
            /* VersionCheck */
            ModVersion = 36,
            UpdateSuggest = 37,
            /* Lobby */
            Lobby = 38,
            /* IntroCoop */
            IntroCrown = 39,
            /* FoxSync */
            FoxTalk = 40,
            /* MapCrowns */
            MapCursor = 41,
            /* SharedScenes */
            SceneStep = 42,
            /* CultRecruits */
            Recruit = 43,
            /* SharedScenes: a scene started where the partner stands too */
            ScenePull = 44,
            /* SceneEnds: our scene or film started or ended */
            SceneState = 45,
            /* Rejoin: how the friend stands in the run; the friend is in the host's cult; the host's answer */
            RejoinKeep = 46,
            RejoinBack = 47,
            RejoinRestore = 48,
            /* Rejoin: the friend's character; the host tells the friend which character they are */
            RejoinCharacter = 49,
            RejoinYou = 50,
            /* SharedScenes: we wait in a room for the partner (a conversation or a leader), or don't any more */
            SceneHold = 51,
            /* PatchCheck: how many of our patches this game version didn't take */
            PatchReport = 52,
            /* TextChat: a line typed to the partner */
            ChatLine = 53,
            /* LeaderHeart: we took a defeated leader's heart */
            HeartTaken = 54,
            /* FinalBoss: our step in the final fight (refused / knelt / the boss fell) */
            FinalChoice = 55,
            /* RunClock: how long the host's run has gone, its death screen's time for both */
            RunClock = 56,
            /* CultClock: Woolhaven SeasonsManager host->guest sync */
            SeasonWeather = 57,
            /* CoopSync: shielded enemy shield break sync */
            ShieldBroken = 58,
            /* SharedTarot: chest/boss TarotCustomTarget & RelicCustomTarget unlock/grant sync */
            UnlockDrop = 59,
            DoctrineStone = 60
        }

        /// <summary>
        /// A partner's run is adopted if we start one in the same place within this many seconds
        /// </summary>
        private const float AdoptWindow = 600f;

        /* The run we are in and the last run the partner started */
        private static int RunId, RunLocation;
        internal static int CurrentRunId => RunId;
        private static float RunStartedAt;
        private static int PartnerRunId, PartnerRunLocation = -1;
        private static float PartnerRunTime;
        private static RunGrass.Inputs PartnerRunGrass;

        /* Enemy matching, reset on every scene load */
        /// <summary>
        /// Raised when an enemy gets its sync id, so RoomSync can take over its copy.
        /// </summary>
        internal static event Action<Health, string> EnemyRegistered;

        private static readonly Dictionary<Health, string> EnemyIds = new();
        private static readonly Dictionary<string, Health> EnemiesById = new();
        private static readonly Dictionary<string, int> Counters = new();
        private static readonly Dictionary<string, float> SentFraction = new();
        /*
         * What the partner did to enemies, per run. The partner may hit or kill enemies before we
         * even start the run (we follow them in later), so it is kept by run id, not reset when
         * our run starts, and an old run's data never leaks into a new one.
         */
        private static readonly Dictionary<int, Dictionary<string, float>> FractionsByRun = new();
        private static Dictionary<string, float> RemoteFraction => ForRun(RunId);

        private static Dictionary<string, float> ForRun(int Run)
        {
            if (!FractionsByRun.TryGetValue(Run, out var Fractions))
            {
                /* Two runs back is the most a partner can still be in */
                if (FractionsByRun.Count > 4)
                    FractionsByRun.Clear();
                FractionsByRun[Run] = Fractions = new();
            }
            return Fractions;
        }

        /// <summary>
        /// The run both players share (0 before the first run of the session)
        /// </summary>
        internal static int CurrentRun => RunId;
        private static readonly Dictionary<string, float> Outgoing = new();
        private static readonly List<KeyValuePair<string, float>> FlushBatch = new();
        private static float LastFlushAt = -1f;
        private static bool ApplyingRemote;
        private static int RegistryEpoch;
        private sealed class KillTicket
        {
            public int Run, Epoch;
            public string Place;
            public float MaxHP;
        }
        private static readonly Dictionary<Health, KillTicket> PendingKills = new();
        private static readonly Dictionary<Health, KillTicket> PendingDamageRetries = new();
        private static readonly Dictionary<Health, float> LastObservedMaxHp = new();
        private static readonly Dictionary<Health, float> LastObservedFraction = new();

        /* Counters for the test harness report */
        internal static int EnemiesSeen, HitsSent, HitsApplied, KillsApplied, HealthReceived, UnknownReceived;
        internal static int LastSeed;

        /// <summary>
        /// True while connected to a session, the only time any of this runs.
        /// </summary>
        internal static bool InSession => Plugin.GlobalsInternal.InGameSession && COTLMP.Network.Network.IsConnected;

        /// <summary>
        /// Starts the coroutines and hooks.
        /// </summary>
        public static void Initialize()
        {
            SceneManager.sceneLoaded += (_, _) => ResetEnemies();
            Plugin.MonoInstance.StartCoroutine(Flush());
            Plugin.MonoInstance.StartCoroutine(ReconcileEnemies());
        }

        /// <summary>
        /// Where the local player is: the scene, plus the floor and room in a dungeon.
        /// </summary>
        /// <returns>The place name the server groups players by, or null while there is no scene</returns>
        public static string CurrentPlace()
        {
            string Scene = SceneManager.GetActiveScene().name;
            if (string.IsNullOrEmpty(Scene))
                return null;

            /* A new game's opening is each player's own until both have the crown */
            if (IntroCoop.Apart)
                return Scene + (Plugin.GlobalsInternal.IsServerCreator ? "~host" : "~friend");

            BiomeGenerator Generator = BiomeGenerator.Instance;
            if (Generator == null || Generator.CurrentRoom == null || Generator.gameObject.scene != SceneManager.GetActiveScene())
                return Scene;

            /*
             * The floor number only counts fighting floors: a resource or follower stop on the map,
             * and every stop of the opening, keep the number of the floor before. The map stop the
             * run is at tells them apart (both players take the same stops on the same map).
             */
            return $"{Scene}#{GameManager.CurrentDungeonLayer}.{GameManager.CurrentDungeonFloor}.{MapSync.Stop}@{Generator.CurrentRoom.x},{Generator.CurrentRoom.y}";
        }

        /* RELAY **************************************************************/

        internal static void Send(Kind Type, Action<BinaryWriter> Body)
        {
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)Type);
            Body(Writer);
            Writer.Flush();
            if (Type >= Kind.CultReady)
                CultBytes += Stream.Length;
            byte[] OutPayload = Stream.ToArray();
            COTLMP.Shadow.ShadowAdapter.ObserveOutboundLegacyKind((byte)Type, OutPayload.Length);
            COTLMP.Network.Network.SendRelay(OutPayload);
        }

        // Only current-state snapshots may be split; events still use Send.
        internal static void SendSnapshot<T>(Kind Type, IEnumerable<T> Items, Action<BinaryWriter> Header,
            bool WideCount, Action<BinaryWriter, T> Record, bool EmitEmpty = false)
        {
            COTLMPServer.Messages.SnapshotBatch.Send(Items, Writer =>
            {
                Writer.Write((byte)Type);
                Header?.Invoke(Writer);
            }, WideCount, Record, Data =>
            {
                if (Type >= Kind.CultReady)
                    CultBytes += Data.Length;
                COTLMP.Network.Network.SendRelay(Data);
            }, EmitEmpty);
        }


        /* Bytes the cult's sync sent, for its load in the log */
        internal static long CultBytes;

        /// <summary>
        /// Handles co-op sync data from another player, on the main thread.
        /// </summary>
        /// <param name="From">The server ID of the sender</param>
        /// <param name="Data">The payload as Send wrote it</param>
        public static void OnRelay(uint From, byte[] Data)
        {
            COTLMP.Shadow.ShadowAdapter.ObserveInboundLegacyRelay(From, Data);
            using MemoryStream Stream = new(Data);
            using BinaryReader Reader = new(Stream);

            switch ((Kind)Reader.ReadByte())
            {
                case Kind.RunStart:
                {
                    int Location = Reader.ReadInt32();
                    int Id = Reader.ReadInt32();
                    RunGrass.Inputs Grass = RunGrass.Read(Reader);
                    RoomSync.ObservePartnerRun(Id);
                    if (Id != RunId && Id != PartnerRunId)
                        Plugin.Logger?.LogInfo($"[COOP] Player {From} is in run {Id} in {(FollowerLocation)Location}");

                    /* Our own run coming back after they adopted it, or a repeat of what we know */
                    /* 0 is no run (a game that hasn't started one yet) */
                    if (Id == 0 || Id == RunId || (Id == PartnerRunId && Location == PartnerRunLocation))
                        break;
                    PartnerRunLocation = Location;
                    PartnerRunId = Id;
                    PartnerRunTime = Time.realtimeSinceStartup;
                    PartnerRunGrass = Grass;
                    break;
                }

                case Kind.EnemyHealth:
                {
                    int Run = Reader.ReadInt32();
                    var Fractions = ForRun(Run);
                    ++HealthReceived;
                    if (HealthReceived <= 3)
                        Plugin.Logger?.LogInfo($"[COOP] Enemy health for run {Run} (ours {RunId})");
                    int Count = Reader.ReadByte();
                    for (int Index = 0; Index < Count; Index++)
                    {
                        string Id = Reader.ReadString();
                        float Fraction = Reader.ReadSingle();
                        if (!CombatRoomPolicy.Finite(Fraction) || Fraction < 0f || Fraction > 1f) continue;

                        if (!Fractions.TryGetValue(Id, out float Known) || Fraction < Known)
                            Fractions[Id] = Fraction;
                        if (Run == RunId)
                        {
                            if (!EnemiesById.TryGetValue(Id, out Health Enemy) || Enemy == null)
                            {
                                SweepActiveEnemies();
                                EnemiesById.TryGetValue(Id, out Enemy);
                            }
                            if (Enemy != null)
                                ApplyFraction(Id, Enemy);
                        }
                    }
                    break;
                }

                case Kind.Place:
                case Kind.EnemySnapshot:
                case Kind.PlayerHit:
                    RoomSync.OnRelay((Kind)Data[0], From, Reader);
                    break;

                case Kind.PickedUp:
                    SharedPickups.OnRelay(From, Reader);
                    break;

                case Kind.RoomCleared:
                    ClearedRooms.OnRelay(Reader);
                    break;

                case Kind.Dialog:
                    Dialogs.OnRelay(Reader);
                    break;

                case Kind.HazardSpawn:
                case Kind.HazardMove:
                case Kind.HazardGone:
                    HazardSync.OnRelay((Kind)Data[0], Reader);
                    break;

                case Kind.Life:
                case Kind.Revive:
                    CoopLife.OnRelay((Kind)Data[0], Reader);
                    break;

                case Kind.Hello:
                    OnHello(From);
                    break;

                case Kind.Map:
                    MapSync.OnRelay(Reader);
                    break;

                case Kind.TarotDraw:
                    SharedTarot.OnRelay(Reader);
                    break;

                case Kind.PuppetPose:
                    PuppetSync.OnRelay(From, Reader);
                    break;

                case Kind.SaveRequest:
                    HostSave.OnRequest(From);
                    break;

                case Kind.SaveChunk:
                    HostSave.OnPiece(Reader);
                    break;

                case Kind.CultReady:
                    CultSync.OnPartnerReady();
                    break;

                case Kind.CultData:
                    CultSync.OnData(Reader);
                    break;

                case Kind.CultItems:
                    CultSync.OnItems(Reader);
                    break;

                case Kind.CultTime:
                    CultSync.OnTime(Reader);
                    break;

                case Kind.CultPoses:
                    CultSync.OnPoses(Reader);
                    break;

                case Kind.CultHands:
                    CultHands.OnHands(Reader);
                    break;

                case Kind.CultHit:
                    CultResources.OnHits(Reader);
                    break;

                case Kind.CultCheck:
                    CultSync.OnCheck(Reader);
                    break;

                case Kind.CultCheckAsk:
                    CultSync.OnCheckAsk(Reader);
                    break;

                case Kind.CultCheckList:
                    CultSync.OnCheckList(Reader);
                    break;

                case Kind.CultFixAsk:
                    CultSync.OnFixAsk(Reader);
                    break;

                case Kind.ModVersion:
                    VersionCheck.OnVersion(From, Reader);
                    break;

                case Kind.PatchReport:
                    PatchCheck.OnReport(Reader);
                    break;

                case Kind.ChatLine:
                    COTLMP.Ui.TextChat.OnLine(Reader);
                    break;

                case Kind.HeartTaken:
                    LeaderHeart.OnRelay(Reader);
                    break;

                case Kind.FinalChoice:
                    FinalBoss.OnRelay(Reader);
                    break;

                case Kind.RunClock:
                    RunClock.OnRelay(Reader);
                    break;

                case Kind.SeasonWeather:
                    CultClock.OnSeasonWeather(Reader);
                    break;

                case Kind.ShieldBroken:
                    OnShieldBroken(Reader);
                    break;

                case Kind.UnlockDrop:
                    SharedTarot.OnUnlockDrop(Reader);
                    break;

                case Kind.DoctrineStone:
                    DoctrineStoneSync.OnRelay(From, Reader);
                    break;

                case Kind.UpdateSuggest:
                    VersionCheck.OnSuggest(Reader);
                    break;

                case Kind.Lobby:
                    Lobby.OnLobby(Reader);
                    break;

                case Kind.IntroCrown:
                    IntroCoop.OnCrown(Reader);
                    break;

                case Kind.FoxTalk:
                    FoxSync.OnTalk(Reader);
                    break;

                case Kind.MapCursor:
                    MapCrowns.OnRelay(Reader);
                    break;

                case Kind.SceneStep:
                    SharedScenes.OnRelay(Reader);
                    break;

                case Kind.Recruit:
                    CultRecruits.OnRelay(Reader);
                    break;

                case Kind.ScenePull:
                    SharedScenes.OnPull(Reader);
                    break;

                case Kind.SceneHold:
                    SharedScenes.OnHold(Reader);
                    break;

                case Kind.SceneState:
                    SceneEnds.OnRelay(Reader);
                    break;

                case Kind.RejoinKeep:
                case Kind.RejoinBack:
                case Kind.RejoinRestore:
                case Kind.RejoinCharacter:
                case Kind.RejoinYou:
                    Rejoin.OnRelay((Kind)Data[0], Reader);
                    break;

                case Kind.PropBroken:
                    PropSync.OnRelay(Reader);
                    break;

                case Kind.NetPing:
                case Kind.NetPong:
                    ConnectionQuality.OnRelay((Kind)Data[0], Reader);
                    break;

                /* From a newer version of the mod, or the test harness's flood */
                default:
                    ++UnknownReceived;
                    break;
            }
        }

        /// <summary>
        /// Every registered enemy with its id.
        /// </summary>
        internal static IEnumerable<KeyValuePair<Health, string>> Enemies => EnemyIds;

        /// <summary>
        /// Kills our copy of an enemy the way a kill from the other player does.
        /// </summary>
        internal static void KillLocal(Health Enemy)
        {
            RequestKill(Enemy);
        }

        /* RUNS ***************************************************************/

        /// <summary>
        /// The partner's current run, as they last announced it (0 before any)
        /// </summary>
        internal static int PartnerRun => PartnerRunId;

        /// <summary>
        /// Where our run is (a FollowerLocation)
        /// </summary>
        internal static int CurrentRunLocation => RunLocation;

        /// <summary>
        /// The next run we start is this one of the partner's, however long ago they started it (coming back to them)
        /// </summary>
        internal static void AdoptNext(int Id, int Location)
        {
            PartnerRunId = Id;
            PartnerRunLocation = Location;
            PartnerRunTime = Time.realtimeSinceStartup;
        }

        /// <summary>
        /// Tells the others we just joined, so they send what we missed (or forgot in a crash).
        /// </summary>
        internal static void SayHello()
        {
            Send(Kind.Hello, Writer => Writer.Write((byte)1));
        }

        /// <summary>
        /// A player joined or came back: our run (even past the adoption window, they may be
        /// returning to it), the rooms cleared in it and what is known of its enemies' health.
        /// </summary>
        private static void OnHello(uint From)
        {
            Plugin.Logger?.LogInfo($"[COOP] Player {From} joined, sending them run {RunId}");
            if (RunId == 0)
                return;

            AnnounceRun();
            ClearedRooms.SendAll(RunId);
            MapSync.SendAll();
            PropSync.SendAll(RunId);

            /* Ours and theirs, the lower fraction wins as when it arrives */
            Dictionary<string, float> Known = new(ForRun(RunId));
            foreach (var Pair in SentFraction)
            {
                if (!Known.TryGetValue(Pair.Key, out float Value) || Pair.Value < Value)
                    Known[Pair.Key] = Pair.Value;
            }
            foreach (var Pair in Known)
                Outgoing[Pair.Key] = Pair.Value;
        }

        /// <summary>
        /// A run starts: join the partner's run if they just started one in the same place,
        /// otherwise start a new one and tell them.
        /// </summary>
        private static void OnNewRun(FollowerLocation Location)
        {
            RunGrass.Run = null;
            if (!InSession)
                return;

            if (PartnerRunId != 0 && PartnerRunLocation == (int)Location && Time.realtimeSinceStartup - PartnerRunTime < AdoptWindow)
            {
                RunId = PartnerRunId;
                RunLocation = (int)Location;
                RunStartedAt = PartnerRunTime;
                PartnerRunLocation = -1;
                RunGrass.Run = PartnerRunGrass;
                Plugin.Logger?.LogInfo($"[COOP] Joining the partner's run {RunId} in {Location} (their run count {PartnerRunGrass?.DungeonRun}, ours {DataManager.Instance.dungeonRun})");
                /* The floors' story rooms (a leader's words, a visitor) come by the save's run count: the run's
                   creator's, or one game has a room the other hasn't */
                if (PartnerRunGrass != null)
                    DataManager.Instance.dungeonRun = PartnerRunGrass.DungeonRun;
                return;
            }

            RunId = UnityEngine.Random.Range(int.MinValue, int.MaxValue);
            RunLocation = (int)Location;
            RunStartedAt = Time.realtimeSinceStartup;
            RunGrass.Run = RunGrass.Capture();
            Plugin.Logger?.LogInfo($"[COOP] Starting run {RunId} in {Location} (run count {RunGrass.Run.DungeonRun})");
            AnnounceRun();
        }

        /// <summary>
        /// Our run is the partner's from now on (both come back to life in the opening at once)
        /// </summary>
        internal static void TakeRun(int Id, int Location)
        {
            if (Id == RunId)
                return;
            Plugin.Logger?.LogInfo($"[COOP] Taking the partner's run {Id} (ours was {RunId})");
            RunId = Id;
            RunLocation = Location;
            RunStartedAt = Time.realtimeSinceStartup;
            PartnerRunLocation = -1;
            if (Id == PartnerRunId && PartnerRunGrass != null)
                RunGrass.Run = PartnerRunGrass;
        }

        /// <summary>
        /// Tells the partner which run we are in. Repeated while the run is young, so a
        /// partner who connects or comes back after we started can still join it.
        /// </summary>
        private static void AnnounceRun()
        {
            Send(Kind.RunStart, Writer =>
            {
                Writer.Write(RunLocation);
                Writer.Write(RunId);
                RunGrass.Write(Writer, RunGrass.Run);
            });
        }

        private static int Mix(params int[] Values)
        {
            unchecked
            {
                uint Hash = 2166136261;
                foreach (int Value in Values)
                {
                    Hash = (Hash ^ (uint)Value) * 16777619;
                    Hash ^= Hash >> 15;
                    Hash *= 0x2c1b3c6d;
                    Hash ^= Hash >> 12;
                }
                return (int)Hash;
            }
        }

        /* ENEMIES ************************************************************/

        private static readonly HashSet<string> PendingShieldBreaks = new();
        private static bool ApplyingShieldBreak;

        private static void OnShieldBroken(BinaryReader Reader)
        {
            string Id = Reader.ReadString();
            if (string.IsNullOrEmpty(Id))
                return;
            if (!EnemiesById.TryGetValue(Id, out Health Enemy) || Enemy == null)
            {
                PendingShieldBreaks.Add(Id);
                return;
            }
            ApplyShieldBreak(Enemy);
        }

        private static void ApplyShieldBreak(Health Enemy)
        {
            if (Enemy == null || !Enemy.HasShield)
                return;
            bool prev = ApplyingShieldBreak;
            ApplyingShieldBreak = true;
            try
            {
                Enemy.HasShield = false;
                Enemy.HandleShieldBreak(Health.AttackFlags.Penetration, 0f);
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning($"[COOP] Shield break sync failed: {e.Message}");
            }
            finally
            {
                ApplyingShieldBreak = prev;
            }
        }

        private static void ResetEnemies()
        {
            ++RegistryEpoch;
            PendingKills.Clear();
            PendingDamageRetries.Clear();
            PendingShieldBreaks.Clear();
            LastObservedMaxHp.Clear();
            LastObservedFraction.Clear();
            EnemyIds.Clear();
            EnemiesById.Clear();
            Counters.Clear();
            SentFraction.Clear();
            Outgoing.Clear();

            /*
             * What the partner did is kept until the next run: ids carry the floor and room,
             * and the partner may have hit enemies before we loaded the floor.
             */
        }

        private static IEnumerator ReconcileEnemies()
        {
            var Wait = new WaitForSecondsRealtime(0.05f);
            while (true)
            {
                yield return Wait;
                if (!InSession || CurrentRun == 0) continue;
                SweepActiveEnemies();
            }
        }

        internal static void SweepActiveEnemies()
        {
            if (!InSession || CurrentRun == 0) return;
            try
            {
                var Generator = BiomeGenerator.Instance;
                var Room = Generator?.CurrentRoom;
                bool StandaloneBoss = IsStandaloneBossArena();
                bool HasActiveRoom = Room != null && Room.GameObject != null && Room.GameObject.activeInHierarchy;
                if (!HasActiveRoom && !StandaloneBoss) return;
                string Place = CurrentPlace();
                if (!CombatRoomPolicy.IsCombatPlace(Place, StandaloneBoss)) return;
                var RoomScene = HasActiveRoom ? Room.GameObject.scene : SceneManager.GetActiveScene();
                foreach (Health Enemy in new List<Health>(Health.team2))
                {
                    if (Enemy == null || Enemy.isPlayer || !Enemy.enabled ||
                        !Enemy.gameObject.activeInHierarchy || Enemy.HP <= 0f || Enemy.totalHP <= 0f ||
                        Enemy.gameObject.scene != RoomScene)
                        continue;
                    if (CurrentPlace() != Place) break;
                    Register(Enemy);
                }
            }
            catch (Exception e)
            {
                PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"[MC018] Enemy sweep failed: {e.Message}");
            }
        }

        private static void Register(Health Enemy)
        {
            if (!InSession || Enemy == null || Enemy.isPlayer)
                return;

            /* Projectiles have health too (so they can be hit back), but each side fires its own */
            if (Enemy.GetComponent<Projectile>() != null || Enemy.GetComponent<ProjectileGhost>() != null)
                return;

            string Place = CurrentPlace();
            if (!CombatRoomPolicy.IsCombatPlace(Place, IsStandaloneBossArena()))
                return;

            if (EnemyIds.TryGetValue(Enemy, out string ExistingId))
            {
                float Sent = SentFraction.TryGetValue(ExistingId, out float KnownSent) ? KnownSent : 1f;
                if (!CombatRoomPolicy.NeedsReregistration(Place, ExistingId, Sent, Enemy.HP, Enemy.totalHP))
                    return;
                EnemyIds.Remove(Enemy);
                if (EnemiesById.TryGetValue(ExistingId, out Health Mapped) && ReferenceEquals(Mapped, Enemy))
                    EnemiesById.Remove(ExistingId);
            }

            string Name = Enemy.gameObject.name.Replace("(Clone)", "").Trim();
            string Group = Place + "|" + Name;
            Counters.TryGetValue(Group, out int Ordinal);
            Counters[Group] = Ordinal + 1;

            string Id = Group + "|" + Ordinal;
            EnemyIds[Enemy] = Id;
            EnemiesById[Id] = Enemy;
            float InitialFraction = Enemy.totalHP > 0f ? Mathf.Clamp01(Enemy.HP / Enemy.totalHP) : 1f;
            SentFraction[Id] = InitialFraction;
            LastObservedMaxHp[Enemy] = Enemy.totalHP;
            LastObservedFraction[Enemy] = InitialFraction;
            ++EnemiesSeen;

            if (RemoteFraction.ContainsKey(Id))
                Plugin.MonoInstance.StartCoroutine(ApplyLater(CurrentRun, Id, Enemy));

            EnemyRegistered?.Invoke(Enemy, Id);
        }

        private static IEnumerator ApplyLater(int Run, string Id, Health Enemy)
        {
            /* Let the enemy finish spawning (InitHP) before lowering its health */
            yield return null;
            yield return null;
            if (Enemy != null && Run == CurrentRun)
                ApplyFraction(Id, Enemy);
        }

        /// <summary>
        /// Lowers our copy of an enemy to the health the other player left it with.
        /// </summary>
        private static void ApplyFraction(string Id, Health Enemy)
        {
            if (!CombatRoomPolicy.CurrentActor(CurrentRun, CurrentRun, CurrentPlace(), Id) ||
                Enemy == null || !EnemyIds.TryGetValue(Enemy, out var RegisteredId) || RegisteredId != Id ||
                !RemoteFraction.TryGetValue(Id, out float Fraction) || Enemy.totalHP <= 0f || Enemy.HP <= 0f)
                return;

            float Target = Fraction * Enemy.totalHP;
            if (Enemy.HP <= Target + 0.01f)
                return;

            ApplyingRemote = true;
            try
            {
                if (Target > 0.01f)
                {
                    // EnemyDeathCatBoss stays invincible during eye-forwarding phases (EnemyDeathCatEye.cs:496-508);
                    // allow its verified remote HP drop to converge its HP and boss HUD without fighting invincible.
                    bool EyeForwardedBoss = Enemy.invincible && !Enemy.untouchable && Enemy.enabled &&
                        Enemy.gameObject.activeInHierarchy && Enemy.team == Health.Team.Team2 &&
                        Enemy.GetComponent<EnemyDeathCatBoss>() != null && !RoomSync.NativeSceneBusy;

                    // Do not write HP through native cutscenes/protected boss phases; retry briefly if spawning.
                    if (!NativeDamageReady(Enemy) && !EyeForwardedBoss)
                    {
                        RequestNonLethalRetry(Id, Enemy);
                        return;
                    }
                    SentFraction[Id] = Mathf.Min(SentFraction.TryGetValue(Id, out float Sent) ? Sent : 1f, Fraction);
                    LastObservedMaxHp[Enemy] = Enemy.totalHP;
                    LastObservedFraction[Enemy] = Fraction;
                    float Delta = Mathf.Max(0f, Enemy.HP - Target);
                    bool NativeHitApplied = false;
                    // Skip native DealDamage on sub-parts that forward damage to a parent Health (DeathCatEye,
                    // Millipede segments) and on Eye-shielded DeathCatBoss so parent HP is never double-applied.
                    if (Delta > 0.01f && !EyeForwardedBoss && !IsForwardedSubPart(Enemy))
                    {
                        // Non-null, non-Enemy, non-PlayerFarming attacker: satisfies EnemyWormBoss/EnemyFrogBoss
                        // Attacker.transform.position, satisfies EnemyYngyaBoss (Attacker != base.gameObject),
                        // and avoids double-triggering local player tarot/fervour drops.
                        GameObject RemoteAttacker = Plugin.MonoInstance != null ? Plugin.MonoInstance.gameObject : Enemy.gameObject;
                        try
                        {
                            float SafeDelta = Mathf.Min(Delta, Mathf.Max(0f, Enemy.HP - 0.05f));
                            if (SafeDelta > 0.001f)
                                NativeHitApplied = Enemy.DealDamage(SafeDelta, RemoteAttacker, Enemy.transform.position, true, Health.AttackTypes.Melee, true, (Health.AttackFlags)0);
                        }
                        catch (Exception e)
                        {
                            PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"[MC018] Native remote DealDamage fallback: {e.Message}");
                        }
                    }
                    // Bidirectional clamp: converge exact synced HP whether local modifiers under- or over-applied DealDamage.
                    if (Mathf.Abs(Enemy.HP - Target) > 0.01f)
                        Enemy.HP = Mathf.Max(0.05f, Target);
                    if (!NativeHitApplied)
                        RefreshRemoteHitVisuals(Enemy);
                    ++HitsApplied;
                }
                else
                {
                    RequestKill(Enemy);
                }
            }
            finally
            {
                ApplyingRemote = false;
            }
        }

        /// <summary>
        /// Kills our copy of an enemy the other player killed. An enemy that is still
        /// spawning or briefly invincible refuses damage, so keep trying for a while.
        /// </summary>
        internal static bool IsStandaloneBossArena()
        {
            FollowerLocation Loc = PlayerFarming.Location;
            if (Loc == FollowerLocation.Boss_1 || Loc == FollowerLocation.Boss_2 ||
                Loc == FollowerLocation.Boss_3 || Loc == FollowerLocation.Boss_4 ||
                Loc == FollowerLocation.Boss_5 || Loc == FollowerLocation.Boss_Wolf ||
                Loc == FollowerLocation.Boss_Yngya || Loc == FollowerLocation.Yngya_Room)
                return true;
            return DeathCatController.Instance != null;
        }

        private static bool IsForwardedSubPart(Health Enemy)
        {
            if (Enemy == null) return false;
            if (Enemy.GetComponent<EnemyDeathCatEye>() != null) return true;
            var Millipede = Enemy.GetComponentInParent<EnemyMillipede>();
            if (Millipede != null && Millipede.health != null && !ReferenceEquals(Millipede.health, Enemy))
                return true;
            return false;
        }

        private static bool NativeDamageReady(Health Enemy)
        {
            bool Spawning = Enemy.state != null && (Enemy.state.CURRENT_STATE == StateMachine.State.SpawnIn || Enemy.state.CURRENT_STATE == StateMachine.State.InActive);
            bool ShieldedNeutral = Enemy.team != Health.Team.Team2 && !Enemy.IsCharmedEnemy;
            return CombatRoomPolicy.CanApplyNativeDamage(!RoomSync.NativeSceneBusy, Enemy.enabled && Enemy.gameObject.activeInHierarchy,
                Enemy.invincible || ShieldedNeutral, Enemy.untouchable, Spawning, Enemy.HP > 0f);
        }

        // Keep overhead HP bar, boss HUD bar, and native hit-flash in sync when the partner damages an enemy.
        private static void RefreshRemoteHitVisuals(Health Enemy)
        {
            if (Enemy == null) return;
            try
            {
                Enemy.GetComponent<ShowHPBar>()?.OnHit(null, Enemy.transform.position, Health.AttackTypes.Melee, false);
                Enemy.GetComponentInChildren<SimpleSpineFlash>()?.FlashFillRed();
                if (UIBossHUD.Instance != null && UIBossHUD.Instance.gameObject.activeInHierarchy)
                    UIBossHUD.Instance.OnBossHit(null, Enemy.transform.position, Health.AttackTypes.Melee, false);
                if (DoubleUIBossHUD.Instance != null && DoubleUIBossHUD.Instance.gameObject.activeInHierarchy)
                {
                    DoubleUIBossHUD.Instance.OnBoss1Hit(null, Enemy.transform.position, Health.AttackTypes.Melee, false);
                    DoubleUIBossHUD.Instance.OnBoss2Hit(null, Enemy.transform.position, Health.AttackTypes.Melee, false);
                }
            }
            catch (Exception e)
            {
                PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"[MC018] Remote hit visual refresh failed: {e.Message}");
            }
        }

        private static void RequestNonLethalRetry(string Id, Health Enemy)
        {
            if (!InSession || CurrentRun == 0 || Enemy == null || Enemy.HP <= 0f || PendingDamageRetries.ContainsKey(Enemy))
                return;
            string Place = CurrentPlace();
            if (string.IsNullOrEmpty(Place)) return;
            var Ticket = new KillTicket { Run = CurrentRun, Place = Place, Epoch = RegistryEpoch, MaxHP = Enemy.totalHP };
            PendingDamageRetries.Add(Enemy, Ticket);
            Plugin.MonoInstance.StartCoroutine(RetryNonLethalDamage(Id, Enemy, Ticket));
        }

        private static IEnumerator RetryNonLethalDamage(string Id, Health Enemy, KillTicket Ticket)
        {
            var Wait = new WaitForSecondsRealtime(0.1f);
            try
            {
                for (int Try = 0; Try < 20 && Enemy != null && Enemy.HP > 0f; Try++)
                {
                    yield return Wait;
                    if (Enemy == null || !RemoteFraction.TryGetValue(Id, out float Fraction))
                        yield break;
                    float Target = Fraction * Enemy.totalHP;
                    if (!CombatRoomPolicy.CanRetryNonLethalDamage(InSession, Ticket.Run, CurrentRun, Ticket.Place, CurrentPlace(),
                        Ticket.Epoch, RegistryEpoch, Ticket.MaxHP, Enemy.totalHP, Target, Enemy.HP))
                        yield break;
                    if (NativeDamageReady(Enemy))
                    {
                        ApplyFraction(Id, Enemy);
                        yield break;
                    }
                }
            }
            finally
            {
                if (PendingDamageRetries.TryGetValue(Enemy, out var Current) && ReferenceEquals(Current, Ticket))
                    PendingDamageRetries.Remove(Enemy);
            }
        }

        private static void RequestKill(Health Enemy)
        {
            if (!InSession || CurrentRun == 0 || Enemy == null || Enemy.HP <= 0f || PendingKills.ContainsKey(Enemy))
                return;
            string Place = CurrentPlace();
            if (string.IsNullOrEmpty(Place)) return;
            var Ticket = new KillTicket { Run = CurrentRun, Place = Place, Epoch = RegistryEpoch, MaxHP = Enemy.totalHP };
            PendingKills.Add(Enemy, Ticket);
            Plugin.MonoInstance.StartCoroutine(Kill(Enemy, Ticket));
        }

        private static IEnumerator Kill(Health Enemy, KillTicket Ticket)
        {
            var Wait = new WaitForSecondsRealtime(0.1f);
            try
            {
                for (int Try = 0; Try < 50 && Enemy != null && Enemy.HP > 0f; Try++)
                {
                    if (!CombatRoomPolicy.KillScope(InSession, Ticket.Run, CurrentRun, Ticket.Place, CurrentPlace(),
                        Ticket.Epoch, RegistryEpoch, Ticket.MaxHP, Enemy.totalHP))
                        yield break;
                    if (NativeDamageReady(Enemy) && PlayerFarming.Instance != null)
                    {
                        var Drops = new List<(Behaviour, bool)>();
                        bool Accepted = false;
                        ApplyingRemote = true;
                        try
                        {
                            foreach (DropLootOnDeath Drop in Enemy.GetComponentsInChildren<DropLootOnDeath>())
                            {
                                Drops.Add((Drop, Drop.enabled));
                                Drop.enabled = false;
                            }
                            foreach (DropMultipleLootOnDeath Drop in Enemy.GetComponentsInChildren<DropMultipleLootOnDeath>())
                            {
                                Drops.Add((Drop, Drop.enabled));
                                Drop.enabled = false;
                            }
                            // One native lethal attempt scaled for HasShield/protector/DamageModifier (never ForceKill).
                            float ProtectorMult = Enemy.protector != null ? Enemy.protector.damageMultiplier : 1f;
                            float LethalAmount = CombatRoomPolicy.ComputeLethalDamage(
                                Enemy.HP, Enemy.HasShield, ProtectorMult, Enemy.MeleeAttackVulnerability, Enemy.DamageModifier);
                            Health.AttackFlags KillFlags = Enemy.HasShield ? Health.AttackFlags.Penetration : (Health.AttackFlags)0;
                            Accepted = Enemy.DealDamage(LethalAmount, PlayerFarming.Instance.gameObject,
                                Enemy.transform.position, true, Health.AttackTypes.Melee, true, KillFlags);
                            if (Accepted && (Enemy == null || Enemy.HP <= 0f))
                                ++KillsApplied;
                        }
                        catch (Exception e)
                        {
                            PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"Native synced death refused: {e.Message}");
                        }
                        finally
                        {
                            ApplyingRemote = false;
                            // Never leave loot disabled after refusal, partial damage or phase transition.
                            if (Enemy != null && Enemy.HP > 0f)
                                foreach (var Pair in Drops)
                                    if (Pair.Item1 != null) Pair.Item1.enabled = Pair.Item2;
                        }
                        // An accepted hit could have started a native phase transition: do not repeat it.
                        if (Accepted) yield break;
                    }
                    yield return Wait;
                }
            }
            finally
            {
                if (PendingKills.TryGetValue(Enemy, out var Current) && ReferenceEquals(Current, Ticket))
                    PendingKills.Remove(Enemy);
            }
        }

        private static void OnHealthChanged(Health Enemy)
        {
            if (ApplyingRemote || Enemy == null || Enemy.totalHP <= 0f)
                return;

            if (!EnemyIds.TryGetValue(Enemy, out string Id))
            {
                if (!CombatRoomPolicy.ShouldRegisterOnDamage(InSession, Enemy.isPlayer, Enemy.team == Health.Team.Team2, ApplyingRemote, Enemy.totalHP))
                    return;
                Register(Enemy);
                if (!EnemyIds.TryGetValue(Enemy, out Id))
                    return;
            }
            else if (CombatRoomPolicy.ShouldRegisterOnDamage(InSession, Enemy.isPlayer, Enemy.team == Health.Team.Team2, ApplyingRemote, Enemy.totalHP))
            {
                float KnownSent = SentFraction.TryGetValue(Id, out float PrevSent) ? PrevSent : 1f;
                if (CombatRoomPolicy.NeedsReregistration(CurrentPlace(), Id, KnownSent, Enemy.HP, Enemy.totalHP))
                {
                    Register(Enemy);
                    if (!EnemyIds.TryGetValue(Enemy, out Id))
                        return;
                }
            }

            float Fraction = Mathf.Clamp01(Enemy.HP / Enemy.totalHP);
            float PrevMax = LastObservedMaxHp.TryGetValue(Enemy, out float KnownMax) ? KnownMax : Enemy.totalHP;
            float PrevFrac = LastObservedFraction.TryGetValue(Enemy, out float KnownFrac) ? KnownFrac : Fraction;
            LastObservedMaxHp[Enemy] = Enemy.totalHP;
            LastObservedFraction[Enemy] = Fraction;

            if (CombatRoomPolicy.DetectBossPhaseOrHealReset(PrevMax, Enemy.totalHP, PrevFrac, Fraction))
            {
                SentFraction[Id] = Fraction;
                RemoteFraction[Id] = Fraction;
                PendingKills.Remove(Enemy);
                PendingDamageRetries.Remove(Enemy);
                return;
            }

            if (SentFraction.TryGetValue(Id, out float Sent) && Fraction >= Sent - 0.001f)
                return;

            SentFraction[Id] = Fraction;
            Outgoing[Id] = Fraction;

            float Elapsed = LastFlushAt < 0f ? 1f : Time.realtimeSinceStartup - LastFlushAt;
            if (CombatRoomPolicy.ShouldFlushImmediately(Fraction, Outgoing.Count, Elapsed, 0.016f))
                FlushOutgoing();
        }

        private static void FlushOutgoing()
        {
            if (Outgoing.Count == 0)
                return;

            if (!InSession)
            {
                Outgoing.Clear();
                return;
            }

            LastFlushAt = Time.realtimeSinceStartup;
            FlushBatch.Clear();
            FlushBatch.AddRange(Outgoing);
            Outgoing.Clear();
            int BatchRun = RunId;

            /* Keep packets well under the server's size limit */
            for (int Start = 0; Start < FlushBatch.Count; Start += 16)
            {
                int End = Math.Min(FlushBatch.Count, Start + 16);
                try
                {
                    Send(Kind.EnemyHealth, Writer =>
                    {
                        Writer.Write(BatchRun);
                        Writer.Write((byte)(End - Start));
                        for (int Index = Start; Index < End; Index++)
                        {
                            Writer.Write(FlushBatch[Index].Key);
                            Writer.Write(FlushBatch[Index].Value);
                            COTLMP.Shadow.ShadowAdapter.ObserveLocalEnemyDamage(FlushBatch[Index].Key, FlushBatch[Index].Value);
                        }
                    });
                    HitsSent += End - Start;
                }
                catch (Exception e)
                {
                    // A synchronous send failure cannot silently consume health updates.
                    // Transport acceptance is still not delivery acknowledgement.
                    if (RunId == BatchRun && InSession)
                        for (int Index = Start; Index < End; Index++)
                        {
                            var Pair = FlushBatch[Index];
                            if (!Outgoing.TryGetValue(Pair.Key, out var Pending) || Pair.Value < Pending)
                                Outgoing[Pair.Key] = Pair.Value;
                        }
                    PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"Sending enemy health failed: {e.Message}");
                }
            }
        }

        /// <summary>
        /// Sends the health changes of the last tick in one packet.
        /// </summary>
        private static IEnumerator Flush()
        {
            var Wait = new WaitForSecondsRealtime(0.016f);
            float NextAnnounce = 0f;

            while (true)
            {
                yield return Wait;

                if (InSession && RunId != 0 && Time.realtimeSinceStartup >= NextAnnounce &&
                    Time.realtimeSinceStartup - RunStartedAt < AdoptWindow)
                {
                    NextAnnounce = Time.realtimeSinceStartup + 3f;
                    try
                    {
                        AnnounceRun();
                    }
                    catch (Exception e)
                    {
                        PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"Announcing the run failed: {e.Message}");
                    }
                }

                FlushOutgoing();
            }
        }

        /* PATCHES ************************************************************/

        [HarmonyPatch]
        private static class CoopSyncPatches
        {
            [HarmonyPatch(typeof(Health), nameof(Health.DealDamage))]
            [HarmonyPrefix]
            private static void ShieldBreakPrefix(Health __instance, out bool __state)
            {
                __state = __instance != null && __instance.HasShield && !ApplyingShieldBreak;
            }

            [HarmonyPatch(typeof(Health), nameof(Health.DealDamage))]
            [HarmonyPostfix]
            private static void ShieldBreakPostfix(Health __instance, bool __state)
            {
                if (!__state || __instance == null || __instance.HasShield || !InSession || ApplyingShieldBreak)
                    return;
                if (!EnemyIds.TryGetValue(__instance, out string Id) || string.IsNullOrEmpty(Id))
                    return;
                Send(Kind.ShieldBroken, Writer => Writer.Write(Id));
            }

            [HarmonyPatch(typeof(GameManager), nameof(GameManager.NewRun))]
            [HarmonyPostfix]
            private static void NewRun(FollowerLocation location)
            {
                try
                {
                    OnNewRun(location == FollowerLocation.None ? PlayerFarming.Location : location);
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogError($"[COOP] NewRun sync failed: {e}");
                }
            }

            /// <summary>
            /// Replace the run's random source with one both players share, right before the floor seed is drawn
            /// </summary>
            [HarmonyPatch(typeof(BiomeGenerator), "Start")]
            [HarmonyPrefix]
            private static void BiomeStart(BiomeGenerator __instance)
            {
                if (!InSession || RunId == 0 || !DataManager.UseDataManagerSeed || __instance.TestStartingLayer)
                    return;

                int Seed = Mix(RunId, (int)__instance.DungeonLocation, GameManager.CurrentDungeonLayer, GameManager.CurrentDungeonFloor);
                DataManager.RandomSeed = new System.Random(Seed);
            }

            /// <summary>
            /// The next floor is drawn from the same random source: set it from the floor the map led to
            /// </summary>
            [HarmonyPatch(typeof(BiomeGenerator), nameof(BiomeGenerator.Regenerate))]
            [HarmonyPrefix]
            private static void BiomeRegenerate(BiomeGenerator __instance)
            {
                if (!InSession || RunId == 0 || __instance.TestStartingLayer)
                    return;

                int Seed = Mix(RunId, (int)__instance.DungeonLocation, GameManager.CurrentDungeonLayer, GameManager.CurrentDungeonFloor, GameManager.DungeonEndlessLevel);
                DataManager.RandomSeed = new System.Random(Seed);
                Plugin.Logger?.LogInfo($"[COOP] Next floor: layer {GameManager.CurrentDungeonLayer} floor {GameManager.CurrentDungeonFloor} (run {RunId})");
            }

            [HarmonyPatch(typeof(BiomeGenerator), "Start")]
            [HarmonyPostfix]
            private static void BiomeStarted(BiomeGenerator __instance)
            {
                LastSeed = __instance.Seed;
                if (InSession)
                    Plugin.Logger?.LogInfo($"[COOP] Floor {__instance.DungeonLocation} layer {GameManager.CurrentDungeonLayer} floor {GameManager.CurrentDungeonFloor} seed {__instance.Seed} (run {RunId})");
            }

            [HarmonyPatch(typeof(GenerateRoom), nameof(GenerateRoom.Generate), new[] { typeof(int), typeof(GenerateRoom.ConnectionTypes), typeof(GenerateRoom.ConnectionTypes), typeof(GenerateRoom.ConnectionTypes), typeof(GenerateRoom.ConnectionTypes) })]
            [HarmonyPrefix]
            private static void Generate(int Seed)
            {
                if (InSession)
                    UnityEngine.Random.InitState(Seed);
            }

            [HarmonyPatch(typeof(BiomeRoom), nameof(BiomeRoom.Activate))]
            [HarmonyPrefix]
            private static void Activate(BiomeRoom __instance)
            {
                if (InSession)
                    UnityEngine.Random.InitState(Mix(__instance.Seed, 0x5eed));
            }

            [HarmonyPatch(typeof(BiomeRoom), nameof(BiomeRoom.Activate))]
            [HarmonyPostfix]
            private static void AfterActivate()
            {
                if (InSession)
                    SweepActiveEnemies();
            }

            [HarmonyPatch(typeof(Health), nameof(Health.OnEnable))]
            [HarmonyPostfix]
            private static void OnHealthEnable(Health __instance)
            {
                if (!InSession || __instance == null || __instance.isPlayer || __instance.team != Health.Team.Team2)
                    return;
                try
                {
                    Register(__instance);
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogError($"[COOP] Registering an enemy on enable failed: {e}");
                }
            }

            [HarmonyPatch(typeof(Health), nameof(Health.InitHP))]
            [HarmonyPostfix]
            private static void AfterInitHP(Health __instance)
            {
                if (!InSession || __instance == null || __instance.isPlayer || __instance.team != Health.Team.Team2)
                    return;
                try
                {
                    Register(__instance);
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogError($"[COOP] Registering an enemy on InitHP failed: {e}");
                }
            }

            [HarmonyPatch(typeof(Health), nameof(Health.SetTeam))]
            [HarmonyPostfix]
            private static void SetTeam(Health __instance, Health.Team teamTarget)
            {
                if (teamTarget != Health.Team.Team2 || __instance.isPlayer)
                    return;
                try
                {
                    Register(__instance);
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogError($"[COOP] Registering an enemy failed: {e}");
                }
            }

            [HarmonyPatch(typeof(Health), nameof(Health.HP), MethodType.Setter)]
            [HarmonyPostfix]
            private static void SetHP(Health __instance)
            {
                if (InSession && (EnemyIds.Count != 0 || (__instance != null && !__instance.isPlayer && __instance.team == Health.Team.Team2)))
                    OnHealthChanged(__instance);
            }
        }
    }
}

/* EOF */
