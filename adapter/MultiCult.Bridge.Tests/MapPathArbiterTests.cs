// MultiCult — MC-014 offline L0 regression suite for authoritative map path/stop sync (MIT License)

using System;
using MultiCult.Bridge;

namespace MultiCult.Bridge.Tests
{
    internal static class MapPathArbiterTests
    {
        public static void Run(Action<string, bool, string> check)
        {
            const int runId = -1078315589;

            // 1. Duplicate AddNodeToPath callbacks / no-ops never drift Stop
            {
                var host = new MapPathArbiter(isHost: true);
                uint v1 = host.BeginHostLayout(runId, mapIndex: 1);
                bool c1 = host.TryCommitHostLocalPick(runId, 1, 0, 1, 3, 1, 1001UL, out MapPickCommit commit1, out MapPickDecision d1);
                bool cNoop = host.TryCommitHostLocalPick(runId, 1, 1, 1, 3, 1, 1001UL, out _, out MapPickDecision dNoop);
                bool cDup = host.TryCommitHostLocalPick(runId, 1, 0, 1, 3, 1, 1001UL, out MapPickCommit commitDup, out MapPickDecision dDup);

                check("mc014_duplicate_and_noop_callbacks_zero_stop_drift",
                    v1 == 1 && c1 && d1 == MapPickDecision.Accepted &&
                    !cNoop && dNoop == MapPickDecision.DuplicateIdempotent &&
                    !cDup && dDup == MapPickDecision.DuplicateIdempotent &&
                    host.AcceptedStop == 1 && commit1.AcceptedStop == 1 && commitDup.AcceptedStop == 1,
                    $"stop={host.AcceptedStop}, d1={d1}, dNoop={dNoop}, dDup={dDup}");
            }

            // 2. Simultaneous conflicting picks resolve to single canonical winner (no branch fork)
            {
                var host = new MapPathArbiter(isHost: true);
                var guest = new MapPathArbiter(isHost: false);
                uint v1 = host.BeginHostLayout(runId, 1);
                guest.AdoptHostLayout(runId, 1, v1, host.AcceptedStop);

                // Host commits (3,1) for step 0 while guest simultaneously requests (1,3) for step 0
                host.TryCommitHostLocalPick(runId, 1, 0, 1, 3, 1, 111UL, out MapPickCommit hostCommit, out _);
                bool began = guest.TryBeginGuestPickRequest(runId, 1, 0, out ulong gTx);
                MapPickDecision res = host.SubmitGuestPickRequest(runId, 1, v1, 0, gTx, 1, 3, 222UL, out MapPickCommit winner);
                bool applied = guest.ApplyHostCommitOnGuest(in winner, out bool newly);
                bool synced = guest.EvaluateHostStateSync(host.SnapshotState(), out bool needsReconcile);

                check("mc014_simultaneous_conflicting_picks_single_winner",
                    began && res == MapPickDecision.ConflictResolvedToWinner &&
                    winner.MatchesNode(3, 1) && winner.AcceptedStop == hostCommit.AcceptedStop &&
                    applied && newly && synced && !needsReconcile && !guest.HasPendingGuestPick &&
                    guest.AcceptedStop == host.AcceptedStop && guest.IsConvergedForCombat,
                    $"res={res}, winner=({winner.NodeX},{winner.NodeY}), gStop={guest.AcceptedStop}, hStop={host.AcceptedStop}");
            }

            // 3. Guest arrives early (guest picks first, host accepts & commits)
            {
                var host = new MapPathArbiter(isHost: true);
                var guest = new MapPathArbiter(isHost: false);
                uint v1 = host.BeginHostLayout(runId, 1);
                guest.AdoptHostLayout(runId, 1, v1, host.AcceptedStop);

                guest.TryBeginGuestPickRequest(runId, 1, 0, out ulong gTx);
                MapPickDecision d = host.SubmitGuestPickRequest(runId, 1, v1, 0, gTx, 2, 1, 300UL, out MapPickCommit commit);
                // Retried duplicate request with same txId is idempotent
                MapPickDecision dRetry = host.SubmitGuestPickRequest(runId, 1, v1, 0, gTx, 2, 1, 300UL, out MapPickCommit commitRetry);
                guest.ApplyHostCommitOnGuest(in commit, out bool newly);

                check("mc014_guest_arrives_early_and_retry_idempotent",
                    d == MapPickDecision.Accepted && dRetry == MapPickDecision.DuplicateIdempotent &&
                    commit.AcceptedStop == 1 && commitRetry.AcceptedStop == 1 &&
                    newly && host.AcceptedStop == 1 && guest.AcceptedStop == 1 &&
                    guest.EvaluateHostStateSync(host.SnapshotState(), out _),
                    $"d={d}, dRetry={dRetry}, hStop={host.AcceptedStop}, gStop={guest.AcceptedStop}");
            }

            // 4. Guest arrives late & reconnects: ledger replay restores exact stop & node
            {
                var host = new MapPathArbiter(isHost: true);
                uint v1 = host.BeginHostLayout(runId, 1);
                host.TryCommitHostLocalPick(runId, 1, 0, 1, 3, 1, 401UL, out _, out _);
                host.TryCommitHostLocalPick(runId, 1, 1, 2, 3, 2, 402UL, out _, out _);

                var lateGuest = new MapPathArbiter(isHost: false);
                lateGuest.AdoptHostLayout(runId, 1, v1, 0);
                // Before replay, state sync flags divergence (never silently pretends same room)
                bool okBefore = lateGuest.EvaluateHostStateSync(host.SnapshotState(), out bool needsRecBefore);
                // Replay host ledger
                foreach (MapPickCommit c in host.GetCommittedLedger())
                    lateGuest.ApplyHostCommitOnGuest(in c, out _);
                bool okAfter = lateGuest.EvaluateHostStateSync(host.SnapshotState(), out bool needsRecAfter);

                check("mc014_guest_late_join_and_reconnect_ledger_convergence",
                    !okBefore && needsRecBefore && okAfter && !needsRecAfter &&
                    lateGuest.AcceptedStop == 2 && lateGuest.MapPathStep == 2 && lateGuest.IsConvergedForCombat,
                    $"okBefore={okBefore}, okAfter={okAfter}, gStop={lateGuest.AcceptedStop}");
            }

            // 5. Resource / follower stops on same floor preserve distinct Stop values + multi-map floor progression
            {
                var host = new MapPathArbiter(isHost: true);
                var guest = new MapPathArbiter(isHost: false);
                uint v1 = host.BeginHostLayout(runId, 1);
                guest.AdoptHostLayout(runId, 1, v1, 0);

                host.TryCommitHostLocalPick(runId, 1, 0, 1, 1, 1, 501UL, out MapPickCommit resStop, out _);
                host.TryCommitHostLocalPick(runId, 1, 1, 2, 1, 2, 502UL, out MapPickCommit folStop, out _);
                guest.ApplyHostCommitOnGuest(in resStop, out _);
                guest.ApplyHostCommitOnGuest(in folStop, out _);

                // Floor progression to map 2 resets map-local step while keeping monotonic run Stop
                uint v2 = host.BeginHostLayout(runId, 2);
                guest.AdoptHostLayout(runId, 2, v2, host.AcceptedStop);
                host.TryCommitHostLocalPick(runId, 2, 0, 1, 2, 0, 601UL, out MapPickCommit map2Stop, out _);
                guest.ApplyHostCommitOnGuest(in map2Stop, out _);

                check("mc014_resource_follower_distinct_stops_and_floor_progression",
                    resStop.AcceptedStop == 1 && folStop.AcceptedStop == 2 &&
                    v2 == 2 && map2Stop.MapPathStep == 0 && map2Stop.AcceptedStop == 3 &&
                    host.AcceptedStop == 3 && guest.AcceptedStop == 3 &&
                    guest.EvaluateHostStateSync(host.SnapshotState(), out _),
                    $"stops=({resStop.AcceptedStop},{folStop.AcceptedStop},{map2Stop.AcceptedStop}), v2={v2}");
            }

            // 6. Same coordinates / different generation or stop (#2.3.2 vs #2.3.3) detected & repaired for dual combat
            {
                var host = new MapPathArbiter(isHost: true);
                var guest = new MapPathArbiter(isHost: false);
                uint v1 = host.BeginHostLayout(runId, 1);
                host.TryCommitHostLocalPick(runId, 1, 0, 1, 2, -2, 701UL, out MapPickCommit h1, out _);
                host.TryCommitHostLocalPick(runId, 1, 1, 2, 2, -1, 702UL, out MapPickCommit h2, out _);

                // Guest somehow has same coords (2,-1) but wrong layout version or extra stop (3 vs 2)
                guest.AdoptHostLayout(runId, 1, v1, 1);
                var badCommit = new MapPickCommit
                {
                    RunId = runId,
                    MapIndex = 1,
                    LayoutVersion = v1,
                    MapPathStep = 0,
                    AcceptedStop = 3,
                    WinnerTxId = 999UL,
                    NodeX = 2,
                    NodeY = -1,
                    NodeSeed = 9999UL
                };
                guest.ApplyHostCommitOnGuest(in badCommit, out _);
                bool eqBefore = guest.EvaluateHostStateSync(host.SnapshotState(), out bool needsRec);
                bool combatBlocked = !guest.IsConvergedForCombat;

                // Explicit reconciliation to verified host node/seed restores genuine dual-combat readiness
                guest.ReconcileGuestFromHost(host.SnapshotState(), host.GetCommittedLedger());
                bool eqAfter = guest.EvaluateHostStateSync(host.SnapshotState(), out bool needsRecAfter);

                check("mc014_same_coord_different_stop_detected_and_reconciled_for_combat",
                    !eqBefore && needsRec && combatBlocked &&
                    eqAfter && !needsRecAfter && guest.IsConvergedForCombat &&
                    guest.AcceptedStop == 2 && h1.AcceptedStop == 1 && h2.AcceptedStop == 2,
                    $"eqBefore={eqBefore}, combatBlocked={combatBlocked}, eqAfter={eqAfter}, gStop={guest.AcceptedStop}");
            }
        }
    }
}
