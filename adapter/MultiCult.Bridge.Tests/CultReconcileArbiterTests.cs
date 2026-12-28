// MultiCult — MC-012 offline L0 regression suite for bidirectional offering/structure sync (MIT License)

using System;
using System.Collections.Generic;
using MultiCult.Bridge;

namespace MultiCult.Bridge.Tests
{
    internal static class CultReconcileArbiterTests
    {
        public static void Run(Action<string, bool, string> check)
        {
            // 1. Bidirectional 7/11 -> empty conservation + UI refresh (P2 -> P1 and P1 -> P2)
            {
                var host = new CultReconcileArbiter(isHost: true);
                var guest = new CultReconcileArbiter(isHost: false);

                // Seed 3 offering shrines (7, 11, 5)
                var s7 = new[] { new CultStockEntry(10, 7) };
                var s11 = new[] { new CultStockEntry(12, 11) };
                var sEnd = new[] { new CultStockEntry(15, 5) };
                host.SeedStructure(101, 50, 1, s7);
                host.SeedStructure(102, 50, 1, s11);
                host.SeedStructure(103, 50, 1, sEnd);
                guest.SeedStructure(101, 50, 1, s7);
                guest.SeedStructure(102, 50, 1, s11);
                guest.SeedStructure(103, 50, 1, sEnd);

                // P2 collects 101 (7 -> 0) and 102 (11 -> 0)
                PendingGuestCollect p101 = guest.BeginGuestCollect(101, 50, 1000, Array.Empty<CultStockEntry>());
                PendingGuestCollect p102 = guest.BeginGuestCollect(102, 50, 1010, Array.Empty<CultStockEntry>());
                CultStructureSnapshot ack101 = host.SubmitGuestCollect(p101.TxId, 101, 50, p101.ExpectedRevision, Array.Empty<CultStockEntry>());
                CultStructureSnapshot ack102 = host.SubmitGuestCollect(p102.TxId, 102, 50, p102.ExpectedRevision, Array.Empty<CultStockEntry>());

                guest.ApplyHostSnapshotOnGuest(in ack101, out bool a1, out bool ui1);
                guest.ApplyHostSnapshotOnGuest(in ack102, out bool a2, out bool ui2);

                // P1 collects end shrine 103 (5 -> 0) -> P2 must update immediately with UI refresh
                CultStructureSnapshot host103 = host.CommitHostMutation(103, 50, Array.Empty<CultStockEntry>());
                guest.ApplyHostSnapshotOnGuest(in host103, out bool a3, out bool ui3);

                host.TryGetSnapshot(101, out var h101);
                host.TryGetSnapshot(102, out var h102);
                guest.TryGetSnapshot(103, out var g103);

                check("mc012_bidirectional_7_11_and_end_shrine_conservation_with_ui_refresh",
                    ack101.Status == CultCollectStatus.Applied && ack102.Status == CultCollectStatus.Applied &&
                    h101.TotalStockCount() == 0 && h102.TotalStockCount() == 0 && g103.TotalStockCount() == 0 &&
                    a1 && ui1 && a2 && ui2 && a3 && ui3 && guest.PendingAckCount == 0,
                    $"h101={h101.TotalStockCount()}, h102={h102.TotalStockCount()}, g103={g103.TotalStockCount()}, pending={guest.PendingAckCount}");
            }

            // 2. Lost/late ack bounded retry + duplicate tx_id suppression (exactly-once conservation)
            {
                var host = new CultReconcileArbiter(isHost: true);
                var guest = new CultReconcileArbiter(isHost: false);
                host.SeedStructure(201, 50, 1, new[] { new CultStockEntry(9, 7) });
                guest.SeedStructure(201, 50, 1, new[] { new CultStockEntry(9, 7) });

                PendingGuestCollect p = guest.BeginGuestCollect(201, 50, 1000, Array.Empty<CultStockEntry>());
                // First request reaches host, but ack is lost on the wire
                CultStructureSnapshot first = host.SubmitGuestCollect(p.TxId, 201, 50, p.ExpectedRevision, Array.Empty<CultStockEntry>());
                // Guest retries after 500ms
                List<PendingGuestCollect> retries = guest.CollectDueRetries(1600);
                CultStructureSnapshot dup = host.SubmitGuestCollect(retries[0].TxId, 201, 50, retries[0].ExpectedRevision, Array.Empty<CultStockEntry>());
                // Delayed ack arrives at guest -> clears pending without double apply
                guest.ApplyHostSnapshotOnGuest(in dup, out bool applied, out bool uiRefresh);

                check("mc012_lost_ack_bounded_retry_and_duplicate_suppression",
                    first.Status == CultCollectStatus.Applied && first.HostRevision == 2 &&
                    retries.Count == 1 && dup.Status == CultCollectStatus.Duplicate && dup.HostRevision == 2 &&
                    applied && uiRefresh && guest.PendingAckCount == 0,
                    $"first={first.Status}/r{first.HostRevision}, dup={dup.Status}/r{dup.HostRevision}, pending={guest.PendingAckCount}");
            }

            // 3. Simultaneous host + guest collect resolves cleanly without stale overwrite
            {
                var host = new CultReconcileArbiter(isHost: true);
                var guest = new CultReconcileArbiter(isHost: false);
                host.SeedStructure(301, 50, 1, new[] { new CultStockEntry(20, 11) });
                guest.SeedStructure(301, 50, 1, new[] { new CultStockEntry(20, 11) });

                // Host collects first -> rev 2 (empty); guest simultaneously sends expectedRev=1
                CultStructureSnapshot hostCommit = host.CommitHostMutation(301, 50, Array.Empty<CultStockEntry>());
                PendingGuestCollect gp = guest.BeginGuestCollect(301, 50, 2000, Array.Empty<CultStockEntry>());
                CultStructureSnapshot guestReply = host.SubmitGuestCollect(gp.TxId, 301, 50, gp.ExpectedRevision, Array.Empty<CultStockEntry>());

                guest.ApplyHostSnapshotOnGuest(in guestReply, out bool applied, out bool ui);
                // Older rev 1 snapshot arriving late is rejected
                var staleSnap = new CultStructureSnapshot { StructureId = 301, StructureType = 50, HostRevision = 1, Stock = new[] { new CultStockEntry(20, 11) } };
                bool staleAccepted = guest.ApplyHostSnapshotOnGuest(in staleSnap, out _, out _);

                check("mc012_simultaneous_collect_and_stale_rev_rejection",
                    hostCommit.HostRevision == 2 && guestReply.Status == CultCollectStatus.Stale &&
                    guestReply.HostRevision == 2 && guestReply.TotalStockCount() == 0 &&
                    applied && ui && !staleAccepted && guest.PendingAckCount == 0,
                    $"reply={guestReply.Status}/r{guestReply.HostRevision}, staleAccepted={staleAccepted}");
            }

            // 4. Host-only rate-limited manual Resync Cult (guest denied, cooldown enforced)
            {
                var host = new CultReconcileArbiter(isHost: true);
                var guest = new CultReconcileArbiter(isHost: false);

                bool guestAllowed = guest.TryBeginManualResync(10_000, out _);
                bool h1 = host.TryBeginManualResync(10_000, out ulong seq1);
                bool hTooSoon = host.TryBeginManualResync(12_000, out _);
                bool hAfterCooldown = host.TryBeginManualResync(15_000, out ulong seq2);

                check("mc012_host_only_rate_limited_manual_resync",
                    !guestAllowed && h1 && seq1 == 1 && !hTooSoon && hAfterCooldown && seq2 == 2,
                    $"guest={guestAllowed}, h1={h1}/{seq1}, soon={hTooSoon}, after={hAfterCooldown}/{seq2}");
            }
        }
    }
}
