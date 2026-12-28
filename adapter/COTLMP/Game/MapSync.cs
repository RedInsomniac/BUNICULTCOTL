/*
 * PROJECT:     Cult of the Lamb Multiplayer Mod / MultiCult
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Both players share the host's map layout version and host-committed path steps (MC-014)
 * COPYRIGHT:   Copyright 2026 COTLMP / MultiCult contributors
 */

/* IMPORTS ********************************************************************/

using HarmonyLib;
using I2.Loc;
using Lamb.UI;
using Map;
using MMBiomeGeneration;
using MultiCult.Bridge;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using UnityEngine;

/* CLASSES & CODE *************************************************************/

namespace COTLMP.Game
{
    /// <summary>
    /// Keeps the map between floors and every committed path stop authoritative for both players.
    /// </summary>
    internal static class MapSync
    {
        private enum Step : byte
        {
            /* The host's map: run, map index, nodes, floors, layout version, host accepted stop */
            Layout = 1,
            /* Legacy pick packet kept for read-compatibility */
            Pick = 2,
            /* MC-014 guest -> host pick intent (single pending pick resolution) */
            PickRequest = 3,
            /* MC-014 host -> guest authoritative committed pick */
            PickCommit = 4,
            /* MC-014 host -> guest authoritative state verification & divergence gate */
            StateSync = 5,
            /* MC-014 guest -> host explicit reconciliation request on divergence */
            ResyncRequest = 6
        }

        private sealed class NodeData
        {
            public int X, Y, Type, Location;
            public string Blueprint, Modifier;
            public Vector2 Position;
            public bool Hidden, CanBeHidden;
            public List<Point> Incoming = new(), Outgoing = new();
        }

        private static readonly PropertyInfo CurrentMapProperty = AccessTools.Property(typeof(MapManager), nameof(MapManager.CurrentMap));
        private static readonly FieldInfo GeneratorNodes = AccessTools.Field(typeof(MapGenerator), "nodes");

        /* Authoritative MC-014 map-path arbiter (lazily recreated if host role flips across sessions) */
        private static MapPathArbiter _arbiter;
        private static bool _arbiterIsHost;

        private static MapPathArbiter Arbiter
        {
            get
            {
                bool host = IsHost;
                if (_arbiter == null || _arbiterIsHost != host)
                {
                    _arbiter = new MapPathArbiter(host);
                    _arbiterIsHost = host;
                }
                return _arbiter;
            }
        }

        /* Maps built in this run, on our side */
        private static int MapRun, MapCount;

        /* Cached host layout + committed picks for late-join / reconnect / resync replay */
        private static byte[] SentLayout;
        private static readonly List<byte[]> SentCommits = new();

        /* Joining player: the host's maps of the run */
        private static int HostRun;
        private static readonly Dictionary<int, List<NodeData>> HostLayouts = new();
        private static readonly Dictionary<int, uint> HostLayoutVersions = new();
        private static readonly Dictionary<int, int> HostLayoutStops = new();

        /* Authoritative committed picks keyed by (MapIndex, MapPathStep) */
        private static int PartnerPickRun;
        private static readonly Dictionary<(int Map, int Step), NodeData> PartnerPicks = new();

        /* Guest bounded pending-pick resend state */
        private static Node PendingGuestNode;
        private static int PendingGuestStep = -1;
        private static ulong PendingGuestTxId;
        private static float PendingGuestSentAt;
        private static int PendingGuestRetries;
        private const float PendingPickRetryInterval = 0.5f;
        private const int MaxPendingPickRetries = 6;

        /* Bounded divergence resync cooldown */
        private static float LastResyncRequestedAt = -10f;
        private const float ResyncCooldownSeconds = 1.5f;

        /* Solo offline fallback stop counter (never used while in co-op on host map) */
        private static int SoloStopRun, SoloStops;

        /* Joining player: the map on screen comes from the host */
        private static bool Following;
        private static UIAdventureMapOverlayController OpenMap;
        private static bool OpenInteractive;
        private static float OpenedAt;
        private static bool ApplyingPartner;

        private static Dictionary<string, DungeonModifier> Modifiers;

        /* Counters for the test harness report */
        internal static int LayoutsSent, LayoutsAdopted, PicksSent, PicksApplied, Conflicts, DivergencesDetected, ResyncsRequested;

        private static bool IsHost => Plugin.GlobalsInternal.IsServerCreator;

        /// <summary>
        /// The map on screen, while the player can pick on it (for the test harness)
        /// </summary>
        internal static UIAdventureMapOverlayController Open =>
            OpenMap != null && OpenInteractive && OpenMap.gameObject.activeInHierarchy ? OpenMap : null;

        internal static bool FollowingHost => Following;

        /// <summary>
        /// The map on screen, picking or not, and which map of the run it is
        /// </summary>
        internal static UIAdventureMapOverlayController Shown =>
            OpenMap != null && OpenMap.gameObject.activeInHierarchy ? OpenMap : null;

        internal static int MapIndex => MapRun == CoopSync.CurrentRun ? MapCount : 0;

        /// <summary>
        /// MC-014 authoritative layout version for the active run/map.
        /// </summary>
        internal static uint LayoutVersion => Arbiter.RunId == CoopSync.CurrentRun ? Arbiter.LayoutVersion : 0u;

        /// <summary>
        /// True when guest path/stop state diverged from host and awaits reconciliation.
        /// </summary>
        internal static bool IsPathDiverged => CoopSync.InSession && Arbiter.IsDiverged;

        public static void Initialize()
        {
            BiomeGenerator.OnBiomeChangeRoom += BuildEarly;
            GameObject Overlay = new("COTLMP Map Overlay");
            UnityEngine.Object.DontDestroyOnLoad(Overlay);
            Overlay.AddComponent<MapOverlay>();
        }

        /// <summary>
        /// The partner is in our run and on a dungeon floor, so the way is picked together
        /// </summary>
        private static bool PartnerInRun =>
            CoopSync.CurrentRun != 0 && CoopSync.PartnerRun == CoopSync.CurrentRun &&
            RoomSync.PartnerLastPlace != null && RoomSync.PartnerLastPlace.Contains("#");

        /* Our map is the one both share */
        private static bool OnHostMap => IsHost || Following;

        /// <summary>
        /// Authoritative run-wide stop index (MC-014). Preserved in CurrentPlace so
        /// resource/follower stops on the same floor stay distinct, while eliminating
        /// unconditional local AddNodeToPath drift.
        /// </summary>
        internal static int Stop
        {
            get
            {
                int Run = CoopSync.CurrentRun;
                if (Run == 0)
                    return 0;
                if (CoopSync.InSession && Arbiter.RunId == Run && (Arbiter.LayoutVersion > 0 || Arbiter.AcceptedStop > 0))
                    return Arbiter.AcceptedStop;
                return SoloStopRun == Run ? SoloStops : 0;
            }
        }

        private static void CountMap()
        {
            if (MapRun != CoopSync.CurrentRun)
            {
                MapRun = CoopSync.CurrentRun;
                MapCount = 0;
                SentLayout = null;
                SentCommits.Clear();
                ClearPendingGuestPick();
                Arbiter.ResetForRun(MapRun);
            }
            ++MapCount;
        }

        private static void ClearPendingGuestPick()
        {
            PendingGuestNode = null;
            PendingGuestStep = -1;
            PendingGuestTxId = 0;
            PendingGuestRetries = 0;
            Arbiter.ClearPendingGuestPick();
        }

        private static ulong ComputeNodeSeed(int RunId, int MapIdx, Node Item)
        {
            unchecked
            {
                ulong h = 14695981039346656037UL;
                void Mix(ulong v) { h ^= v; h *= 1099511628211UL; }
                Mix((ulong)(uint)RunId);
                Mix((ulong)(uint)MapIdx);
                Mix((ulong)(uint)(Item?.point.x ?? 0));
                Mix((ulong)(uint)(Item?.point.y ?? 0));
                Mix((ulong)(uint)(Item != null ? (int)Item.nodeType : 0));
                Mix((ulong)(uint)(Item != null ? (int)Item.DungeonLocation : 0));
                if (BiomeGenerator.Instance != null)
                    Mix((ulong)(uint)BiomeGenerator.Instance.Seed);
                return h;
            }
        }

        private static ulong ComputeNodeSeed(int RunId, int MapIdx, NodeData Item)
        {
            unchecked
            {
                ulong h = 14695981039346656037UL;
                void Mix(ulong v) { h ^= v; h *= 1099511628211UL; }
                Mix((ulong)(uint)RunId);
                Mix((ulong)(uint)MapIdx);
                Mix((ulong)(uint)(Item?.X ?? 0));
                Mix((ulong)(uint)(Item?.Y ?? 0));
                Mix((ulong)(uint)(Item?.Type ?? 0));
                Mix((ulong)(uint)(Item?.Location ?? 0));
                if (BiomeGenerator.Instance != null)
                    Mix((ulong)(uint)BiomeGenerator.Instance.Seed);
                return h;
            }
        }

        /* HOST ***************************************************************/

        private static void BuildEarly()
        {
            if (!CoopSync.InSession || !IsHost || CoopSync.CurrentRun == 0)
                return;
            MapManager Manager = MapManager.Instance;
            BiomeGenerator Generator = BiomeGenerator.Instance;
            if (Manager == null || Generator == null || Manager.MapGenerated || Manager.DungeonConfig == null)
                return;

            int Seed = Generator.Seed;
            UnityEngine.Random.State State = UnityEngine.Random.state;
            try
            {
                Manager.GenerateNewMap();
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning($"[COOP] Building the map early failed: {e.Message}");
            }
            finally
            {
                Generator.Seed = Seed;
                UnityEngine.Random.state = State;
            }
        }

        private static readonly FieldInfo RandomNodesField = AccessTools.Field(typeof(MapGenerator), "RandomNodes");
        private static readonly FieldInfo FirstFloorLayer = AccessTools.Field(typeof(MapConfig), "FirstFloor");
        private static readonly FieldInfo TreasureLayer = AccessTools.Field(typeof(MapConfig), "Treasure");
        private static readonly FieldInfo MiniBossLayer = AccessTools.Field(typeof(MapConfig), "MiniBoss");

        private static void Floors(MapConfig Config, int Count)
        {
            var First = (MapLayer)FirstFloorLayer.GetValue(null);
            var Middle = (MapLayer)TreasureLayer.GetValue(null);
            var Last = (MapLayer)MiniBossLayer.GetValue(null);
            Config.layers = new List<MapLayer>();
            for (int Floor = 0; Floor < Count; Floor++)
            {
                if (Floor == 0)
                {
                    First.BluePrint = Config.FirstFloorBluePrint;
                    Config.layers.Add(First);
                }
                else if (Floor == Count - 1)
                {
                    Last.BluePrint = DataManager.Instance.DungeonBossFight && Config.LeaderFloorBluePrint ? Config.LeaderFloorBluePrint : Config.MiniBossFloorBluePrint;
                    Config.layers.Add(Last);
                }
                else
                {
                    Middle.BluePrint = Config.MiniBossFloorBluePrint;
                    Config.layers.Add(Middle);
                }
            }
        }

        private static readonly Dictionary<int, int> HostFloors = new();
        private static int LastHostFloors;

        internal static void AlignFloors(string Why)
        {
            if (IsHost || !CoopSync.InSession || LastHostFloors <= 0 || HostRun != CoopSync.CurrentRun)
                return;
            if (MapManager.Instance == null || (MapManager.Instance.MapGenerated && !Following))
                return;
            MapConfig Config = MapManager.Instance.DungeonConfig;
            if (Config == null || Config.layers == null || !Config.RegenerateOnGenerateMap || Config.layers.Count == LastHostFloors)
                return;
            Plugin.Logger?.LogWarning($"[COOP] Our run counted {Config.layers.Count} floors, the host's {LastHostFloors} ({Why}): taking the host's");
            Floors(Config, LastHostFloors);
        }

        private static void SendLayout(Map.Map Built, uint LayoutVer, int HostAcceptedStop)
        {
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)CoopSync.Kind.Map);
            Writer.Write((byte)Step.Layout);
            Writer.Write(CoopSync.CurrentRun);
            Writer.Write(MapCount);
            Writer.Write((short)Built.nodes.Count);
            foreach (Node Item in Built.nodes)
                WriteNode(Writer, Item);
            Writer.Write((short)(MapManager.Instance?.DungeonConfig?.layers?.Count ?? 0));
            /* MC-014 additive tail fields */
            Writer.Write(LayoutVer);
            Writer.Write(HostAcceptedStop);
            Writer.Flush();
            SentLayout = Stream.ToArray();
            COTLMP.Network.Network.SendRelay(SentLayout);
            ++LayoutsSent;
            Plugin.Logger?.LogInfo($"[MC014] Sent host map {MapCount} v{LayoutVer} of run {CoopSync.CurrentRun}: {Built.nodes.Count} nodes, stop={HostAcceptedStop}, {SentLayout.Length}B");
        }

        private static void SendPickRequest(int RunId, int MapIdx, uint LayoutVer, int ExpectedStep, ulong TxId, ulong NodeSeed, Node Item)
        {
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)CoopSync.Kind.Map);
            Writer.Write((byte)Step.PickRequest);
            Writer.Write(RunId);
            Writer.Write(MapIdx);
            Writer.Write(LayoutVer);
            Writer.Write((short)ExpectedStep);
            Writer.Write(TxId);
            Writer.Write(NodeSeed);
            WriteNode(Writer, Item);
            Writer.Flush();
            COTLMP.Network.Network.SendRelay(Stream.ToArray());
            ++PicksSent;
            Plugin.Logger?.LogInfo($"[MC014] Guest requested node {Item.point.x},{Item.point.y} ({Item.nodeType}) map={MapIdx} v{LayoutVer} step={ExpectedStep} tx={TxId}");
        }

        private static void SendPickCommit(in MapPickCommit Commit, Node Item, bool CacheForReplay)
        {
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)CoopSync.Kind.Map);
            Writer.Write((byte)Step.PickCommit);
            Writer.Write(Commit.RunId);
            Writer.Write(Commit.MapIndex);
            Writer.Write(Commit.LayoutVersion);
            Writer.Write((short)Commit.MapPathStep);
            Writer.Write(Commit.AcceptedStop);
            Writer.Write(Commit.WinnerTxId);
            Writer.Write(Commit.NodeSeed);
            WriteNode(Writer, Item);
            Writer.Flush();
            byte[] Packet = Stream.ToArray();
            if (CacheForReplay)
                SentCommits.Add(Packet);
            COTLMP.Network.Network.SendRelay(Packet);
            ++PicksSent;
            Plugin.Logger?.LogInfo($"[MC014] Host committed node {Commit.NodeX},{Commit.NodeY} ({Item.nodeType}) map={Commit.MapIndex} v{Commit.LayoutVersion} step={Commit.MapPathStep} stop={Commit.AcceptedStop}");
        }

        private static void SendPickCommit(in MapPickCommit Commit, NodeData Item, bool CacheForReplay)
        {
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)CoopSync.Kind.Map);
            Writer.Write((byte)Step.PickCommit);
            Writer.Write(Commit.RunId);
            Writer.Write(Commit.MapIndex);
            Writer.Write(Commit.LayoutVersion);
            Writer.Write((short)Commit.MapPathStep);
            Writer.Write(Commit.AcceptedStop);
            Writer.Write(Commit.WinnerTxId);
            Writer.Write(Commit.NodeSeed);
            WriteNodeData(Writer, Item);
            Writer.Flush();
            byte[] Packet = Stream.ToArray();
            if (CacheForReplay)
                SentCommits.Add(Packet);
            COTLMP.Network.Network.SendRelay(Packet);
            ++PicksSent;
            Plugin.Logger?.LogInfo($"[MC014] Host committed guest node {Commit.NodeX},{Commit.NodeY} map={Commit.MapIndex} v{Commit.LayoutVersion} step={Commit.MapPathStep} stop={Commit.AcceptedStop}");
        }

        private static void SendStateSync()
        {
            if (!IsHost || !CoopSync.InSession || Arbiter.RunId == 0 || Arbiter.LayoutVersion == 0)
                return;
            MapPathState State = Arbiter.SnapshotState();
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)CoopSync.Kind.Map);
            Writer.Write((byte)Step.StateSync);
            Writer.Write(State.RunId);
            Writer.Write(State.MapIndex);
            Writer.Write(State.LayoutVersion);
            Writer.Write(State.AcceptedStop);
            Writer.Write((short)State.MapPathStep);
            Writer.Write(State.LastNodeX);
            Writer.Write(State.LastNodeY);
            Writer.Write(State.LastNodeSeed);
            Writer.Flush();
            COTLMP.Network.Network.SendRelay(Stream.ToArray());
        }

        private static void RequestHostResync(string Reason)
        {
            if (IsHost || !CoopSync.InSession || CoopSync.CurrentRun == 0)
                return;
            if (Time.unscaledTime - LastResyncRequestedAt < ResyncCooldownSeconds)
                return;
            LastResyncRequestedAt = Time.unscaledTime;
            ++ResyncsRequested;
            using MemoryStream Stream = new();
            using BinaryWriter Writer = new(Stream);
            Writer.Write((byte)CoopSync.Kind.Map);
            Writer.Write((byte)Step.ResyncRequest);
            Writer.Write(CoopSync.CurrentRun);
            Writer.Write(MapCount);
            Writer.Write(Arbiter.LayoutVersion);
            Writer.Write(Arbiter.AcceptedStop);
            Writer.Flush();
            COTLMP.Network.Network.SendRelay(Stream.ToArray());
            Plugin.Logger?.LogWarning($"[MC014] Requested host map resync ({Reason}): run={CoopSync.CurrentRun} map={MapCount} v={Arbiter.LayoutVersion} stop={Arbiter.AcceptedStop}");
        }

        /// <summary>
        /// A player (re)joined or requested resync: send host layout, committed ledger, and state watermark.
        /// </summary>
        internal static void SendAll()
        {
            if (MapRun != CoopSync.CurrentRun)
                return;
            if (IsHost && SentLayout != null)
                COTLMP.Network.Network.SendRelay(SentLayout);
            foreach (byte[] Packet in SentCommits)
                COTLMP.Network.Network.SendRelay(Packet);
            if (IsHost)
                SendStateSync();
        }

        /* WIRE ***************************************************************/

        private static void WriteNode(BinaryWriter Writer, Node Item)
        {
            Writer.Write((short)Item.point.x);
            Writer.Write((short)Item.point.y);
            Writer.Write((int)Item.nodeType);
            Writer.Write(Item.blueprint != null ? Item.blueprint.name : "");
            Writer.Write(Item.position.x);
            Writer.Write(Item.position.y);
            Writer.Write(Item.Modifier != null ? Item.Modifier.name : "");
            Writer.Write(Item.Hidden);
            Writer.Write(Item.CanBeHidden);
            Writer.Write((int)Item.DungeonLocation);
            Writer.Write((byte)Item.incoming.Count);
            foreach (Point From in Item.incoming)
            {
                Writer.Write((short)From.x);
                Writer.Write((short)From.y);
            }
            Writer.Write((byte)Item.outgoing.Count);
            foreach (Point To in Item.outgoing)
            {
                Writer.Write((short)To.x);
                Writer.Write((short)To.y);
            }
        }

        private static void WriteNodeData(BinaryWriter Writer, NodeData Item)
        {
            Writer.Write((short)Item.X);
            Writer.Write((short)Item.Y);
            Writer.Write(Item.Type);
            Writer.Write(Item.Blueprint ?? "");
            Writer.Write(Item.Position.x);
            Writer.Write(Item.Position.y);
            Writer.Write(Item.Modifier ?? "");
            Writer.Write(Item.Hidden);
            Writer.Write(Item.CanBeHidden);
            Writer.Write(Item.Location);
            Writer.Write((byte)Item.Incoming.Count);
            foreach (Point From in Item.Incoming)
            {
                Writer.Write((short)From.x);
                Writer.Write((short)From.y);
            }
            Writer.Write((byte)Item.Outgoing.Count);
            foreach (Point To in Item.Outgoing)
            {
                Writer.Write((short)To.x);
                Writer.Write((short)To.y);
            }
        }

        private static NodeData ReadNode(BinaryReader Reader)
        {
            NodeData Item = new()
            {
                X = Reader.ReadInt16(),
                Y = Reader.ReadInt16(),
                Type = Reader.ReadInt32(),
                Blueprint = Reader.ReadString(),
                Position = new Vector2(Reader.ReadSingle(), Reader.ReadSingle()),
                Modifier = Reader.ReadString(),
                Hidden = Reader.ReadBoolean(),
                CanBeHidden = Reader.ReadBoolean(),
                Location = Reader.ReadInt32()
            };
            int Count = Reader.ReadByte();
            for (int Index = 0; Index < Count; Index++)
                Item.Incoming.Add(new Point(Reader.ReadInt16(), Reader.ReadInt16()));
            Count = Reader.ReadByte();
            for (int Index = 0; Index < Count; Index++)
                Item.Outgoing.Add(new Point(Reader.ReadInt16(), Reader.ReadInt16()));
            return Item;
        }

        /// <summary>
        /// Handles host layouts, authoritative pick requests/commits, state syncs, and resync requests.
        /// </summary>
        public static void OnRelay(BinaryReader Reader)
        {
            Step Type = (Step)Reader.ReadByte();
            int Run = Reader.ReadInt32();
            int Index = Reader.ReadInt32();

            switch (Type)
            {
                case Step.Layout:
                {
                    if (IsHost)
                        return;
                    if (Run != HostRun)
                    {
                        HostRun = Run;
                        HostLayouts.Clear();
                        HostLayoutVersions.Clear();
                        HostLayoutStops.Clear();
                        HostFloors.Clear();
                        LastHostFloors = 0;
                    }
                    int Count = Reader.ReadInt16();
                    List<NodeData> Nodes = new(Count);
                    for (int Item = 0; Item < Count; Item++)
                        Nodes.Add(ReadNode(Reader));
                    HostLayouts[Index] = Nodes;
                    HostFloors[Index] = Reader.BaseStream.Position + 2 <= Reader.BaseStream.Length ? Reader.ReadInt16() : 0;
                    uint LayoutVer = Reader.BaseStream.Position + 4 <= Reader.BaseStream.Length ? Reader.ReadUInt32() : (uint)Math.Max(1, Index);
                    int HostStop = Reader.BaseStream.Position + 4 <= Reader.BaseStream.Length ? Reader.ReadInt32() : 0;
                    HostLayoutVersions[Index] = LayoutVer;
                    HostLayoutStops[Index] = HostStop;
                    if (HostFloors[Index] > 0)
                        LastHostFloors = HostFloors[Index];
                    if (Run == CoopSync.CurrentRun)
                        Arbiter.AdoptHostLayout(Run, Index, LayoutVer, HostStop);
                    Plugin.Logger?.LogInfo($"[MC014] Got host map {Index} v{LayoutVer} of run {Run}: {Count} nodes, {HostFloors[Index]} floors, stop={HostStop}");
                    AlignFloors("the host's map came");
                    break;
                }

                case Step.PickRequest:
                {
                    if (!IsHost)
                        return;
                    uint ReqLayoutVer = Reader.ReadUInt32();
                    int ExpectedStep = Reader.ReadInt16();
                    ulong TxId = Reader.ReadUInt64();
                    ulong NodeSeed = Reader.ReadUInt64();
                    NodeData Item = ReadNode(Reader);

                    MapPickDecision Decision = Arbiter.SubmitGuestPickRequest(
                        Run, Index, ReqLayoutVer, ExpectedStep, TxId,
                        (short)Item.X, (short)Item.Y, NodeSeed,
                        out MapPickCommit Commit);

                    if (Decision == MapPickDecision.Accepted)
                    {
                        if (Run != PartnerPickRun)
                        {
                            PartnerPickRun = Run;
                            PartnerPicks.Clear();
                        }
                        PartnerPicks[(Index, Commit.MapPathStep)] = Item;
                        SendPickCommit(in Commit, Item, CacheForReplay: true);
                        SendStateSync();
                    }
                    else if (Decision == MapPickDecision.ConflictResolvedToWinner)
                    {
                        ++Conflicts;
                        Plugin.Logger?.LogWarning($"[MC014] Resolved simultaneous pick conflict on map={Index} step={ExpectedStep}: host winner {Commit.NodeX},{Commit.NodeY} over guest {Item.X},{Item.Y}");
                        if (TryBuildNodeDataFromHostMap(Commit.NodeX, Commit.NodeY, out NodeData WinnerData))
                            SendPickCommit(in Commit, WinnerData, CacheForReplay: false);
                        SendStateSync();
                    }
                    else if (Decision == MapPickDecision.DuplicateIdempotent && Commit.RunId != 0)
                    {
                        SendPickCommit(in Commit, Item, CacheForReplay: false);
                    }
                    else
                    {
                        Plugin.Logger?.LogWarning($"[MC014] Rejected stale/mismatched guest pick ({Decision}): run={Run} map={Index} v={ReqLayoutVer} step={ExpectedStep}; sending full host state");
                        SendAll();
                    }
                    break;
                }

                case Step.PickCommit:
                {
                    if (IsHost)
                        return;
                    uint CommitLayoutVer = Reader.ReadUInt32();
                    int PathStep = Reader.ReadInt16();
                    int AcceptedStop = Reader.ReadInt32();
                    ulong WinnerTxId = Reader.ReadUInt64();
                    ulong NodeSeed = Reader.ReadUInt64();
                    NodeData Item = ReadNode(Reader);

                    var Commit = new MapPickCommit
                    {
                        RunId = Run,
                        MapIndex = Index,
                        LayoutVersion = CommitLayoutVer,
                        MapPathStep = PathStep,
                        AcceptedStop = AcceptedStop,
                        WinnerTxId = WinnerTxId,
                        NodeX = (short)Item.X,
                        NodeY = (short)Item.Y,
                        NodeSeed = NodeSeed
                    };

                    if (!Arbiter.ApplyHostCommitOnGuest(in Commit, out bool NewlyApplied))
                    {
                        if (Arbiter.IsDiverged)
                        {
                            ++DivergencesDetected;
                            Plugin.Logger?.LogWarning($"[MC014] Divergence on PickCommit ({Arbiter.DivergenceReason}); requesting host resync");
                            RequestHostResync(Arbiter.DivergenceReason);
                        }
                        return;
                    }

                    if (Run != PartnerPickRun)
                    {
                        PartnerPickRun = Run;
                        PartnerPicks.Clear();
                    }
                    PartnerPicks[(Index, PathStep)] = Item;
                    if (PendingGuestStep == PathStep)
                        ClearPendingGuestPick();

                    if (NewlyApplied)
                        Plugin.Logger?.LogInfo($"[MC014] Applied host commit node {Item.X},{Item.Y} ({(NodeType)Item.Type}) map={Index} v{CommitLayoutVer} step={PathStep} stop={AcceptedStop}");
                    break;
                }

                case Step.StateSync:
                {
                    if (IsHost)
                        return;
                    var HostState = new MapPathState
                    {
                        RunId = Run,
                        MapIndex = Index,
                        LayoutVersion = Reader.ReadUInt32(),
                        AcceptedStop = Reader.ReadInt32(),
                        MapPathStep = Reader.ReadInt16(),
                        LastNodeX = Reader.ReadInt16(),
                        LastNodeY = Reader.ReadInt16(),
                        LastNodeSeed = Reader.ReadUInt64()
                    };
                    if (Run != CoopSync.CurrentRun)
                        return;
                    if (!Arbiter.EvaluateHostStateSync(in HostState, out bool NeedsReconcile) && NeedsReconcile)
                    {
                        ++DivergencesDetected;
                        Plugin.Logger?.LogWarning($"[MC014] Host StateSync detected divergence ({Arbiter.DivergenceReason}); requesting resync");
                        RequestHostResync(Arbiter.DivergenceReason);
                    }
                    break;
                }

                case Step.ResyncRequest:
                {
                    if (!IsHost)
                        return;
                    uint GuestVer = Reader.ReadUInt32();
                    int GuestStop = Reader.ReadInt32();
                    Plugin.Logger?.LogInfo($"[MC014] Host received ResyncRequest (run={Run} map={Index} guest_v={GuestVer} guest_stop={GuestStop}); replaying authoritative map + ledger");
                    SendAll();
                    break;
                }

                case Step.Pick:
                {
                    /* Backward-compatible read of legacy pick packets if paired with an older peer */
                    int PathStep = Reader.ReadInt16();
                    bool TheirsShared = Reader.ReadBoolean();
                    NodeData Item = ReadNode(Reader);
                    if (!TheirsShared)
                        return;
                    if (Run != PartnerPickRun)
                    {
                        PartnerPickRun = Run;
                        PartnerPicks.Clear();
                    }
                    PartnerPicks[(Index, PathStep)] = Item;
                    break;
                }
            }
        }

        private static bool TryBuildNodeDataFromHostMap(short X, short Y, out NodeData Data)
        {
            Data = null;
            Node Found = MapManager.Instance?.CurrentMap?.GetNode(new Point(X, Y));
            if (Found == null)
                return false;
            Data = new NodeData
            {
                X = Found.point.x,
                Y = Found.point.y,
                Type = (int)Found.nodeType,
                Blueprint = Found.blueprint != null ? Found.blueprint.name : "",
                Position = Found.position,
                Modifier = Found.Modifier != null ? Found.Modifier.name : "",
                Hidden = Found.Hidden,
                CanBeHidden = Found.CanBeHidden,
                Location = (int)Found.DungeonLocation,
                Incoming = new List<Point>(Found.incoming),
                Outgoing = new List<Point>(Found.outgoing)
            };
            return true;
        }

        /* JOINING PLAYER *****************************************************/

        private static Dictionary<string, NodeBlueprint> Blueprints(MapConfig Config)
        {
            Dictionary<string, NodeBlueprint> ByName = new();
            void Add(NodeBlueprint Blueprint)
            {
                while (Blueprint != null && !ByName.ContainsKey(Blueprint.name))
                {
                    ByName[Blueprint.name] = Blueprint;
                    Blueprint = Blueprint.UnlockedBlueprint;
                }
            }

            if (Config.nodeBlueprints != null)
                foreach (NodeBlueprint Blueprint in Config.nodeBlueprints)
                    Add(Blueprint);
            Add(Config.FirstFloorBluePrint);
            Add(Config.SecondFloorBluePrint);
            Add(Config.MiniBossFloorBluePrint);
            Add(Config.TreasureBluePrint);
            Add(Config.LeaderFloorBluePrint);
            if (Config.layers != null)
            {
                foreach (MapLayer Layer in Config.layers)
                {
                    Add(Layer.BluePrint);
                    if (Layer.OtherBluePrints != null)
                        foreach (NodeBlueprint Blueprint in Layer.OtherBluePrints)
                            Add(Blueprint);
                }
            }
            return ByName;
        }

        private static DungeonModifier FindModifier(string Name)
        {
            if (string.IsNullOrEmpty(Name))
                return null;
            Modifiers ??= Resources.LoadAll<DungeonModifier>("Data/Dungeon Modifiers")
                .GroupBy(Modifier => Modifier.name).ToDictionary(Group => Group.Key, Group => Group.First());
            return Modifiers.TryGetValue(Name, out DungeonModifier Found) ? Found : null;
        }

        private static NodeBlueprint FindBlueprint(NodeData Item, Dictionary<string, NodeBlueprint> ByName, MapConfig Config) =>
            ByName.TryGetValue(Item.Blueprint, out NodeBlueprint Found) ? Found : MapManager.GetBlueprint((NodeType)Item.Type, Config);

        private static void Fill(Node Target, NodeData Item, NodeBlueprint Blueprint)
        {
            Target.nodeType = (NodeType)Item.Type;
            Target.blueprint = Blueprint;
            Target.position = Item.Position;
            Target.Modifier = FindModifier(Item.Modifier);
            Target.Hidden = Item.Hidden;
            Target.CanBeHidden = Item.CanBeHidden;
            Target.DungeonLocation = (FollowerLocation)Item.Location;
        }

        private static Map.Map Build(List<NodeData> Nodes, MapConfig Config)
        {
            var ByName = Blueprints(Config);
            List<Node> Built = new(Nodes.Count);

            UnityEngine.Random.State State = UnityEngine.Random.state;
            try
            {
                foreach (NodeData Item in Nodes)
                {
                    NodeBlueprint Blueprint = FindBlueprint(Item, ByName, Config);
                    if (Blueprint == null)
                    {
                        Plugin.Logger?.LogWarning($"[COOP] The host's map has a node we can't make ({Item.Blueprint}, {(NodeType)Item.Type})");
                        return null;
                    }
                    Node Made = new((NodeType)Item.Type, Blueprint, new Point(Item.X, Item.Y));
                    Fill(Made, Item, Blueprint);
                    Made.incoming = new List<Point>(Item.Incoming);
                    Made.outgoing = new List<Point>(Item.Outgoing);
                    Built.Add(Made);
                }
            }
            finally
            {
                UnityEngine.Random.state = State;
            }

            GeneratorNodes?.SetValue(null, Built.GroupBy(Item => Item.point.y).OrderBy(Layer => Layer.Key)
                .Select(Layer => Layer.OrderBy(Item => Item.point.x).ToList()).ToList());
            return new Map.Map(Config.name, Built, new List<Point>());
        }

        /// <summary>
        /// Applies an authoritative committed pick on the open map overlay.
        /// Never silently falls back to picking an independent branch if the target node is missing.
        /// </summary>
        private static void Apply(UIAdventureMapOverlayController Overlay, NodeData Item)
        {
            Map.Map Current = Overlay.Map;
            Node Target = Current?.GetNode(new Point(Item.X, Item.Y));
            AdventureMapNode Shown = Target != null ? Overlay.NodeFromPoint(Target.point) : null;
            if (Shown == null)
            {
                ++DivergencesDetected;
                Plugin.Logger?.LogWarning($"[MC014] Host committed node {Item.X},{Item.Y} missing on local map {MapCount}; blocking solo fork and requesting resync");
                RequestHostResync("missing_committed_node");
                return;
            }

            NodeBlueprint Blueprint = FindBlueprint(Item, Blueprints(MapManager.Instance.DungeonConfig), MapManager.Instance.DungeonConfig);
            if (Blueprint != null)
            {
                Fill(Target, Item, Blueprint);
                Shown.Configure(Target);
            }

            int Before = Current.path.Count;
            ApplyingPartner = true;
            try
            {
                Overlay.OnNodeChosen(Shown);
                if (Current.path.Count == Before)
                    Overlay.OnNodeChosen(Shown);
            }
            finally
            {
                ApplyingPartner = false;
            }
            ++PicksApplied;
            OpenMap = null;
            Plugin.Logger?.LogInfo($"[MC014] Applied committed node {Item.X},{Item.Y} ({(NodeType)Item.Type}) stop={Stop}");
        }

        private static void Update()
        {
            UIAdventureMapOverlayController Overlay = Open;
            if (Overlay == null || !OnHostMap || !CoopSync.InSession || !PartnerInRun)
                return;
            if (Time.unscaledTime - OpenedAt < 0.25f || Overlay.Map == null)
                return;

            int CurrentStep = Overlay.Map.path.Count;
            if (PartnerPicks.TryGetValue((MapCount, CurrentStep), out NodeData Item))
            {
                Apply(Overlay, Item);
                return;
            }

            /* Bounded retry for an unacknowledged guest pick request */
            if (!IsHost && PendingGuestNode != null && PendingGuestStep == CurrentStep &&
                PendingGuestRetries < MaxPendingPickRetries &&
                Time.unscaledTime - PendingGuestSentAt >= PendingPickRetryInterval)
            {
                PendingGuestSentAt = Time.unscaledTime;
                ++PendingGuestRetries;
                ulong Seed = ComputeNodeSeed(CoopSync.CurrentRun, MapCount, PendingGuestNode);
                SendPickRequest(CoopSync.CurrentRun, MapCount, Arbiter.LayoutVersion, PendingGuestStep, PendingGuestTxId, Seed, PendingGuestNode);
            }
        }

        private sealed class MapOverlay : MonoBehaviour
        {
            private void Update()
            {
                try
                {
                    MapSync.Update();
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogError($"[COOP] Following the partner's pick failed: {e}");
                    OpenMap = null;
                }
            }
        }

        /* PATCHES ************************************************************/

        [HarmonyPatch]
        private static class MapSyncPatches
        {
            [HarmonyPatch(typeof(MapManager), nameof(MapManager.GenerateNewMap))]
            [HarmonyPrefix]
            private static bool GenerateNewMap(MapManager __instance, ref Map.Map __result)
            {
                if (!CoopSync.InSession || CoopSync.CurrentRun == 0)
                    return true;
                CountMap();
                if (IsHost)
                    return true;

                Following = false;
                if (HostRun != CoopSync.CurrentRun || !HostLayouts.TryGetValue(MapCount, out List<NodeData> Nodes))
                {
                    Plugin.Logger?.LogWarning($"[MC014] No host map {MapCount} for run {CoopSync.CurrentRun} yet; requesting resync");
                    RequestHostResync("missing_host_layout");
                    return true;
                }

                Map.Map Built;
                try
                {
                    MapConfig Config = __instance.DungeonConfig;
                    if (Config != null)
                    {
                        if (Config.RegenerateOnGenerateMap)
                            Config.ResetLayer();
                        MapGenerator.config = Config;
                        RandomNodesField?.SetValue(null, Config.nodeBlueprints.Select(Blueprint => Blueprint.nodeType).ToList());
                        int Ours = Config.layers.Count;
                        if (Config.RegenerateOnGenerateMap && HostFloors.TryGetValue(MapCount, out int Theirs) && Theirs > 0 && Theirs != Ours)
                        {
                            Plugin.Logger?.LogWarning($"[COOP] The host's run has {Theirs} floors, ours counted {Ours}: taking the host's");
                            Floors(Config, Theirs);
                        }
                    }
                    Built = Build(Nodes, __instance.DungeonConfig);
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogWarning($"[COOP] Taking the host's map failed: {e}");
                    Built = null;
                }
                if (Built == null)
                    return true;

                CurrentMapProperty.SetValue(__instance, Built);
                __instance.MapGenerated = true;
                __result = Built;
                Following = true;
                uint AdoptedVer = HostLayoutVersions.TryGetValue(MapCount, out uint v) ? v : (uint)Math.Max(1, MapCount);
                int AdoptedStop = HostLayoutStops.TryGetValue(MapCount, out int s) ? s : 0;
                Arbiter.AdoptHostLayout(CoopSync.CurrentRun, MapCount, AdoptedVer, AdoptedStop);
                ++LayoutsAdopted;
                Plugin.Logger?.LogInfo($"[MC014] Adopted host map {MapCount} v{AdoptedVer}: {Built.nodes.Count} nodes, stop={AdoptedStop}");
                return false;
            }

            [HarmonyPatch(typeof(MapManager), nameof(MapManager.GenerateNewMap))]
            [HarmonyPostfix]
            private static void GeneratedNewMap(Map.Map __result)
            {
                if (!CoopSync.InSession || !IsHost || CoopSync.CurrentRun == 0 || __result == null)
                    return;
                try
                {
                    uint LayoutVer = Arbiter.BeginHostLayout(CoopSync.CurrentRun, MapCount);
                    SendLayout(__result, LayoutVer, Arbiter.AcceptedStop);
                    SendStateSync();
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogWarning($"[COOP] Sending the map failed: {e.Message}");
                }
            }

            [HarmonyPatch(typeof(MapManager), nameof(MapManager.AddNodeToPath))]
            [HarmonyPrefix]
            private static void AddNodeToPathPrefix(MapManager __instance, out int __state)
            {
                __state = __instance?.CurrentMap?.path?.Count ?? -1;
            }

            /// <summary>
            /// MC-014 idempotent post-mutation commit: only advances authoritative Stop when
            /// CurrentMap.path.Count actually increased on a verified node addition.
            /// Duplicate callbacks and no-ops never drift Stop.
            /// </summary>
            [HarmonyPatch(typeof(MapManager), nameof(MapManager.AddNodeToPath))]
            [HarmonyPostfix]
            private static void AddNodeToPathPostfix(MapManager __instance, Node mapNode, int __state)
            {
                int After = __instance?.CurrentMap?.path?.Count ?? -1;
                if (__state < 0 || After <= __state || mapNode == null)
                    return;

                int Run = CoopSync.CurrentRun;
                if (!CoopSync.InSession || Run == 0)
                {
                    if (SoloStopRun != Run)
                    {
                        SoloStopRun = Run;
                        SoloStops = 0;
                    }
                    ++SoloStops;
                    return;
                }

                if (IsHost)
                {
                    if (Arbiter.RunId != Run || Arbiter.LayoutVersion == 0)
                        Arbiter.BeginHostLayout(Run, Math.Max(1, MapCount));

                    ulong Seed = ComputeNodeSeed(Run, MapCount, mapNode);
                    if (Arbiter.TryCommitHostLocalPick(
                            Run, MapCount, __state, After,
                            (short)mapNode.point.x, (short)mapNode.point.y, Seed,
                            out MapPickCommit Commit, out MapPickDecision Decision))
                    {
                        SendPickCommit(in Commit, mapNode, CacheForReplay: true);
                        SendStateSync();
                    }
                    else if (Decision == MapPickDecision.ConflictResolvedToWinner && Commit.RunId != 0)
                    {
                        ++Conflicts;
                        SendStateSync();
                    }
                }
            }

            [HarmonyPatch(typeof(MapManager), nameof(MapManager.ShowMap))]
            [HarmonyPostfix]
            private static void ShowMap(UIAdventureMapOverlayController __result, bool disableInput)
            {
                OpenMap = __result;
                OpenInteractive = !disableInput;
                OpenedAt = Time.unscaledTime;
            }

            /// <summary>
            /// Single pending-pick resolution (MC-014):
            /// - If host already committed this step, apply the host's canonical node.
            /// - If guest clicks first while paired on host map, submit PickRequest to host
            ///   and wait for authoritative PickCommit instead of racing/forking locally.
            /// </summary>
            [HarmonyPatch(typeof(UIAdventureMapOverlayController), nameof(UIAdventureMapOverlayController.OnNodeChosen))]
            [HarmonyPrefix]
            private static bool OnNodeChosen(UIAdventureMapOverlayController __instance, AdventureMapNode node)
            {
                if (ApplyingPartner || !OnHostMap || !CoopSync.InSession || __instance != OpenMap || !OpenInteractive || __instance.Map == null)
                    return true;

                int StepNow = __instance.Map.path.Count;
                if (PartnerPicks.TryGetValue((MapCount, StepNow), out NodeData Committed))
                {
                    Apply(__instance, Committed);
                    return false;
                }

                if (!IsHost && PartnerInRun && node?.MapNode != null && Arbiter.LayoutVersion > 0)
                {
                    if (Arbiter.TryBeginGuestPickRequest(CoopSync.CurrentRun, MapCount, StepNow, out ulong TxId))
                    {
                        PendingGuestNode = node.MapNode;
                        PendingGuestStep = StepNow;
                        PendingGuestTxId = TxId;
                        PendingGuestSentAt = Time.unscaledTime;
                        PendingGuestRetries = 0;
                        ulong Seed = ComputeNodeSeed(CoopSync.CurrentRun, MapCount, node.MapNode);
                        SendPickRequest(CoopSync.CurrentRun, MapCount, Arbiter.LayoutVersion, StepNow, TxId, Seed, node.MapNode);
                    }
                    return false;
                }

                return true;
            }
        }
    }
}

/* EOF */
