/*
 * PROJECT:     MultiCult (independent fork of Cult of the Lamb Multiplayer Mod)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     MC-014 authoritative per-run map layout version & path-step arbiter
 * COPYRIGHT:   Copyright 2026 COTLMP / MultiCult contributors
 */

using System;
using System.Collections.Generic;

namespace MultiCult.Bridge
{
    public enum MapPickDecision : byte
    {
        Accepted = 1,
        DuplicateIdempotent = 2,
        ConflictResolvedToWinner = 3,
        RejectedStaleRunOrLayout = 4,
        RejectedStepMismatch = 5
    }

    public struct MapPickCommit
    {
        public int RunId;
        public int MapIndex;
        public uint LayoutVersion;
        public int MapPathStep;
        public int AcceptedStop;
        public ulong WinnerTxId;
        public short NodeX;
        public short NodeY;
        public ulong NodeSeed;

        public bool MatchesNode(short x, short y) => NodeX == x && NodeY == y;
    }

    public struct MapPathState
    {
        public int RunId;
        public int MapIndex;
        public uint LayoutVersion;
        public int AcceptedStop;
        public int MapPathStep;
        public short LastNodeX;
        public short LastNodeY;
        public ulong LastNodeSeed;
    }

    /// <summary>
    /// Deterministic host-authoritative map-path and stop-index state machine (MC-014).
    /// Replaces unconditional local AddNodeToPath stop increments with verified,
    /// idempotent commits and explicit divergence detection.
    /// </summary>
    public sealed class MapPathArbiter
    {
        private readonly bool _isHost;
        private readonly Dictionary<(int MapIndex, int MapPathStep), MapPickCommit> _committedByStep = new();
        private readonly List<MapPickCommit> _ledger = new();
        private readonly HashSet<ulong> _seenTxIds = new();

        private int _runId;
        private int _mapIndex;
        private uint _layoutVersion;
        private int _acceptedStop;
        private int _mapPathStep;
        private short _lastNodeX = short.MinValue;
        private short _lastNodeY = short.MinValue;
        private ulong _lastNodeSeed;
        private ulong _nextLocalTxId = 1;

        private bool _hasPendingGuestPick;
        private int _pendingMapIndex;
        private int _pendingExpectedStep;
        private ulong _pendingTxId;

        private bool _isDiverged;
        private string _divergenceReason = string.Empty;

        public MapPathArbiter(bool isHost)
        {
            _isHost = isHost;
        }

        public bool IsHost => _isHost;
        public int RunId => _runId;
        public int MapIndex => _mapIndex;
        public uint LayoutVersion => _layoutVersion;
        public int AcceptedStop => _acceptedStop;
        public int MapPathStep => _mapPathStep;
        public bool IsDiverged => _isDiverged;
        public string DivergenceReason => _divergenceReason;
        public bool HasPendingGuestPick => _hasPendingGuestPick;
        public ulong PendingGuestTxId => _pendingTxId;
        public bool IsConvergedForCombat => _runId != 0 && _layoutVersion > 0 && !_isDiverged;

        public MapPathState SnapshotState() => new MapPathState
        {
            RunId = _runId,
            MapIndex = _mapIndex,
            LayoutVersion = _layoutVersion,
            AcceptedStop = _acceptedStop,
            MapPathStep = _mapPathStep,
            LastNodeX = _lastNodeX,
            LastNodeY = _lastNodeY,
            LastNodeSeed = _lastNodeSeed
        };

        public IReadOnlyList<MapPickCommit> GetCommittedLedger() => _ledger;

        public void ResetForRun(int runId)
        {
            if (_runId == runId && runId != 0)
                return;

            _runId = runId;
            _mapIndex = 0;
            _layoutVersion = 0;
            _acceptedStop = 0;
            _mapPathStep = 0;
            _lastNodeX = short.MinValue;
            _lastNodeY = short.MinValue;
            _lastNodeSeed = 0;
            _committedByStep.Clear();
            _ledger.Clear();
            _seenTxIds.Clear();
            ClearPendingGuestPick();
            ClearDivergence();
        }

        public uint BeginHostLayout(int runId, int mapIndex)
        {
            if (!_isHost)
                throw new InvalidOperationException("Only host may author a new map layout version.");
            if (runId == 0)
                return 0;

            if (_runId != runId)
                ResetForRun(runId);

            _mapIndex = mapIndex;
            _layoutVersion++;
            _mapPathStep = 0;
            ClearDivergence();
            return _layoutVersion;
        }

        public bool AdoptHostLayout(int runId, int mapIndex, uint layoutVersion, int hostAcceptedStop)
        {
            if (runId == 0 || layoutVersion == 0)
                return false;

            if (_runId != runId)
                ResetForRun(runId);

            if (layoutVersion < _layoutVersion)
                return false;

            bool layoutChanged = _mapIndex != mapIndex || _layoutVersion != layoutVersion;
            _mapIndex = mapIndex;
            _layoutVersion = layoutVersion;
            if (layoutChanged)
            {
                _mapPathStep = 0;
                ClearPendingGuestPick();
            }

            if (hostAcceptedStop >= _acceptedStop)
                _acceptedStop = hostAcceptedStop;

            ClearDivergence();
            return true;
        }

        public bool TryBeginGuestPickRequest(int runId, int mapIndex, int expectedMapStep, out ulong txId)
        {
            txId = 0;
            if (_isHost || runId == 0 || runId != _runId || mapIndex != _mapIndex || _layoutVersion == 0)
                return false;

            if (_committedByStep.ContainsKey((mapIndex, expectedMapStep)))
                return false;

            if (_hasPendingGuestPick && _pendingMapIndex == mapIndex && _pendingExpectedStep == expectedMapStep)
            {
                txId = _pendingTxId;
                return false;
            }

            _hasPendingGuestPick = true;
            _pendingMapIndex = mapIndex;
            _pendingExpectedStep = expectedMapStep;
            _pendingTxId = ((ulong)(uint)runId << 32) | (_nextLocalTxId++ & 0x7FFFFFFFUL);
            txId = _pendingTxId;
            return true;
        }

        public void ClearPendingGuestPick()
        {
            _hasPendingGuestPick = false;
            _pendingMapIndex = 0;
            _pendingExpectedStep = 0;
            _pendingTxId = 0;
        }

        /// <summary>
        /// Host-side idempotent commit invoked only after MapManager.AddNodeToPath
        /// actually mutates CurrentMap.path (pathCountAfter > pathCountBefore).
        /// </summary>
        public bool TryCommitHostLocalPick(
            int runId,
            int mapIndex,
            int pathCountBefore,
            int pathCountAfter,
            short nodeX,
            short nodeY,
            ulong nodeSeed,
            out MapPickCommit commit,
            out MapPickDecision decision)
        {
            commit = default;
            if (!_isHost || runId == 0 || runId != _runId || mapIndex != _mapIndex || _layoutVersion == 0)
            {
                decision = MapPickDecision.RejectedStaleRunOrLayout;
                return false;
            }

            if (pathCountAfter <= pathCountBefore)
            {
                if (_committedByStep.TryGetValue((mapIndex, Math.Max(0, pathCountAfter - 1)), out commit))
                {
                    decision = MapPickDecision.DuplicateIdempotent;
                    return false;
                }
                decision = MapPickDecision.DuplicateIdempotent;
                return false;
            }

            var key = (mapIndex, pathCountBefore);
            if (_committedByStep.TryGetValue(key, out MapPickCommit existing))
            {
                commit = existing;
                decision = existing.MatchesNode(nodeX, nodeY)
                    ? MapPickDecision.DuplicateIdempotent
                    : MapPickDecision.ConflictResolvedToWinner;
                return false;
            }

            ulong txId = ((ulong)(uint)runId << 32) | 0x80000000UL | (_nextLocalTxId++ & 0x7FFFFFFFUL);
            _acceptedStop++;
            _mapPathStep = pathCountAfter;
            _lastNodeX = nodeX;
            _lastNodeY = nodeY;
            _lastNodeSeed = nodeSeed;

            commit = new MapPickCommit
            {
                RunId = runId,
                MapIndex = mapIndex,
                LayoutVersion = _layoutVersion,
                MapPathStep = pathCountBefore,
                AcceptedStop = _acceptedStop,
                WinnerTxId = txId,
                NodeX = nodeX,
                NodeY = nodeY,
                NodeSeed = nodeSeed
            };

            _committedByStep[key] = commit;
            _ledger.Add(commit);
            _seenTxIds.Add(txId);
            decision = MapPickDecision.Accepted;
            return true;
        }

        /// <summary>
        /// Host-side single-pending-pick arbiter for guest requests.
        /// Simultaneous conflicting picks resolve to the canonical winner without branching.
        /// </summary>
        public MapPickDecision SubmitGuestPickRequest(
            int runId,
            int mapIndex,
            uint layoutVersion,
            int expectedMapStep,
            ulong txId,
            short nodeX,
            short nodeY,
            ulong nodeSeed,
            out MapPickCommit commit)
        {
            commit = default;
            if (!_isHost || runId == 0 || runId != _runId || mapIndex != _mapIndex || layoutVersion != _layoutVersion)
                return MapPickDecision.RejectedStaleRunOrLayout;

            var key = (mapIndex, expectedMapStep);
            if (_committedByStep.TryGetValue(key, out MapPickCommit existing))
            {
                commit = existing;
                if (existing.WinnerTxId == txId || existing.MatchesNode(nodeX, nodeY))
                    return MapPickDecision.DuplicateIdempotent;
                return MapPickDecision.ConflictResolvedToWinner;
            }

            if (txId != 0 && _seenTxIds.Contains(txId))
                return MapPickDecision.DuplicateIdempotent;

            if (expectedMapStep != _mapPathStep)
                return MapPickDecision.RejectedStepMismatch;

            _acceptedStop++;
            _mapPathStep = expectedMapStep + 1;
            _lastNodeX = nodeX;
            _lastNodeY = nodeY;
            _lastNodeSeed = nodeSeed;

            commit = new MapPickCommit
            {
                RunId = runId,
                MapIndex = mapIndex,
                LayoutVersion = _layoutVersion,
                MapPathStep = expectedMapStep,
                AcceptedStop = _acceptedStop,
                WinnerTxId = txId,
                NodeX = nodeX,
                NodeY = nodeY,
                NodeSeed = nodeSeed
            };

            _committedByStep[key] = commit;
            _ledger.Add(commit);
            if (txId != 0)
                _seenTxIds.Add(txId);
            return MapPickDecision.Accepted;
        }

        /// <summary>
        /// Guest-side application of a host-committed pick (or ledger replay on reconnect).
        /// </summary>
        public bool ApplyHostCommitOnGuest(in MapPickCommit commit, out bool newlyApplied)
        {
            newlyApplied = false;
            if (commit.RunId == 0)
                return false;

            if (_runId != commit.RunId)
                ResetForRun(commit.RunId);

            if (commit.LayoutVersion < _layoutVersion)
                return false;

            if (commit.LayoutVersion > _layoutVersion || commit.MapIndex != _mapIndex)
            {
                _mapIndex = commit.MapIndex;
                _layoutVersion = commit.LayoutVersion;
                _mapPathStep = 0;
            }

            var key = (commit.MapIndex, commit.MapPathStep);
            if (_committedByStep.TryGetValue(key, out MapPickCommit existing))
            {
                if (existing.MatchesNode(commit.NodeX, commit.NodeY) &&
                    existing.AcceptedStop == commit.AcceptedStop &&
                    existing.LayoutVersion == commit.LayoutVersion)
                {
                    ClearPendingIfStepMatches(commit.MapIndex, commit.MapPathStep);
                    return true;
                }

                MarkDiverged($"step_conflict_m{commit.MapIndex}_s{commit.MapPathStep}");
                return false;
            }

            _committedByStep[key] = commit;
            _ledger.Add(commit);
            if (commit.AcceptedStop > _acceptedStop)
                _acceptedStop = commit.AcceptedStop;
            if (commit.MapPathStep + 1 > _mapPathStep)
                _mapPathStep = commit.MapPathStep + 1;

            _lastNodeX = commit.NodeX;
            _lastNodeY = commit.NodeY;
            _lastNodeSeed = commit.NodeSeed;
            ClearPendingIfStepMatches(commit.MapIndex, commit.MapPathStep);
            newlyApplied = true;
            return true;
        }

        public bool TryGetCommittedPick(int mapIndex, int mapPathStep, out MapPickCommit commit) =>
            _committedByStep.TryGetValue((mapIndex, mapPathStep), out commit);

        /// <summary>
        /// Guest-side verification against host authoritative state.
        /// Explicitly detects stop, layout-version, node, or seed divergence before shared combat.
        /// </summary>
        public bool EvaluateHostStateSync(in MapPathState hostState, out bool needsReconcile)
        {
            needsReconcile = false;
            if (hostState.RunId == 0)
                return false;

            if (_runId != hostState.RunId)
            {
                MarkDiverged("run_mismatch");
                needsReconcile = true;
                return false;
            }

            if (_layoutVersion != hostState.LayoutVersion || _mapIndex != hostState.MapIndex)
            {
                MarkDiverged($"layout_mismatch_local_m{_mapIndex}_v{_layoutVersion}_host_m{hostState.MapIndex}_v{hostState.LayoutVersion}");
                needsReconcile = true;
                return false;
            }

            if (_acceptedStop != hostState.AcceptedStop || _mapPathStep != hostState.MapPathStep)
            {
                MarkDiverged($"stop_mismatch_local_{_acceptedStop}_host_{hostState.AcceptedStop}");
                needsReconcile = true;
                return false;
            }

            if (_lastNodeX != hostState.LastNodeX || _lastNodeY != hostState.LastNodeY || _lastNodeSeed != hostState.LastNodeSeed)
            {
                MarkDiverged($"node_or_seed_mismatch_local_{_lastNodeX},{_lastNodeY}_host_{hostState.LastNodeX},{hostState.LastNodeY}");
                needsReconcile = true;
                return false;
            }

            ClearDivergence();
            return true;
        }

        /// <summary>
        /// Explicit guest reconciliation to a verified host snapshot and committed ledger.
        /// </summary>
        public void ReconcileGuestFromHost(in MapPathState hostState, IReadOnlyList<MapPickCommit> hostLedger)
        {
            _runId = hostState.RunId;
            _mapIndex = hostState.MapIndex;
            _layoutVersion = hostState.LayoutVersion;
            _acceptedStop = hostState.AcceptedStop;
            _mapPathStep = hostState.MapPathStep;
            _lastNodeX = hostState.LastNodeX;
            _lastNodeY = hostState.LastNodeY;
            _lastNodeSeed = hostState.LastNodeSeed;

            _committedByStep.Clear();
            _ledger.Clear();
            _seenTxIds.Clear();
            if (hostLedger != null)
            {
                for (int i = 0; i < hostLedger.Count; i++)
                {
                    MapPickCommit c = hostLedger[i];
                    if (c.RunId != hostState.RunId)
                        continue;
                    _committedByStep[(c.MapIndex, c.MapPathStep)] = c;
                    _ledger.Add(c);
                    if (c.WinnerTxId != 0)
                        _seenTxIds.Add(c.WinnerTxId);
                }
            }

            ClearPendingGuestPick();
            ClearDivergence();
        }

        private void ClearPendingIfStepMatches(int mapIndex, int mapPathStep)
        {
            if (_hasPendingGuestPick && _pendingMapIndex == mapIndex && _pendingExpectedStep == mapPathStep)
                ClearPendingGuestPick();
        }

        private void MarkDiverged(string reason)
        {
            _isDiverged = true;
            _divergenceReason = reason ?? "diverged";
        }

        private void ClearDivergence()
        {
            _isDiverged = false;
            _divergenceReason = string.Empty;
        }
    }
}

