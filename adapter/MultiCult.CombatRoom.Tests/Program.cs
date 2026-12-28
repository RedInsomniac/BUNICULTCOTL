using System;
using System.Collections.Generic;
using COTLMP.Game;

class Program
{
    static int Checks;
    static void Expect(bool value, string name)
    {
        if (!value) throw new Exception(name);
        Checks++;
    }

    static void Main()
    {
        const string Room = "Dungeon2#2.3.2@2,-2";
        const string OtherRoom = "Dungeon2#2.3.2@2,-1";

        Expect(CombatRoomPolicy.SameRoom(123, 123, Room, Room), "same generation");
        Expect(!CombatRoomPolicy.SameRoom(123, 123, Room, "Dungeon2#2.3.3@2,-2"), "different generation");
        Expect(!CombatRoomPolicy.SameRoom(123, 321, Room, Room), "different run");
        Expect(!CombatRoomPolicy.SameRoom(0, 0, Room, Room), "unknown run");
        Expect(!CombatRoomPolicy.SameRoom(123, 123, null, Room), "transition");
        Expect(!CombatRoomPolicy.SameRoom(123, 123, "Dungeon2", "Dungeon2"), "not generated");

        Expect(CombatRoomPolicy.CanFollow(true, true, .1f, 2, true, false, true, 1, 0.35f), "fresh active pose");
        Expect(!CombatRoomPolicy.CanFollow(true, false, .1f, 100, true, false, true, 1, 0.35f), "never observed");
        Expect(!CombatRoomPolicy.CanFollow(true, true, 1.01f, 100, true, false, true, 1, 0.35f), "stale pose");
        Expect(!CombatRoomPolicy.CanFollow(true, true, .1f, 100, false, false, true, 1, 0.35f), "invisible after timeout");
        Expect(!CombatRoomPolicy.CanFollow(true, true, .1f, 100, true, true, true, 1, 0.35f), "spawning or invulnerable after timeout");
        Expect(!CombatRoomPolicy.CanFollow(false, true, .1f, 100, true, false, true, 1, 0.35f), "cutscene");
        Expect(!CombatRoomPolicy.CanFollow(true, true, .1f, 100, true, false, false, 1, 0.35f), "dead");
        Expect(!CombatRoomPolicy.CanFollow(true, true, .1f, .2f, true, false, true, 1, 0.35f), "settling");
        Expect(!CombatRoomPolicy.CanFollow(true, true, -1, 2, true, false, true, 1, 0.35f), "future timestamp");

        Expect(CombatRoomPolicy.Finite(0, 1, -2), "finite");
        Expect(!CombatRoomPolicy.Finite(float.NaN), "NaN");
        Expect(!CombatRoomPolicy.Finite(float.PositiveInfinity), "infinity");

        Expect(CombatRoomPolicy.CurrentActor(123, 123, Room, Room + "|boss|0"), "current actor");
        Expect(!CombatRoomPolicy.CurrentActor(123, 321, Room, Room + "|boss|0"), "wrong actor run");
        Expect(!CombatRoomPolicy.CurrentActor(123, 123, Room, "Dungeon2#2.3.3@2,-2|boss|0"), "wrong actor generation");

        Expect(CombatRoomPolicy.CanApplyNativeDamage(true, true, false, false, false, true), "native ready");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(false, true, false, false, false, true), "native scene busy");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true, true, true, false, false, true), "native invincible");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true, true, false, true, false, true), "native untouchable");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true, true, false, false, true, true), "native spawning");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true, false, false, false, false, true), "native inactive");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true, true, false, false, false, false), "native dead");

        Expect(CombatRoomPolicy.KillScope(true, 123, 123, Room, Room, 1, 1, 100, 100), "current kill scope");
        Expect(!CombatRoomPolicy.KillScope(false, 123, 123, Room, Room, 1, 1, 100, 100), "disconnected");
        Expect(!CombatRoomPolicy.KillScope(true, 123, 321, Room, Room, 1, 1, 100, 100), "stale kill run");
        Expect(!CombatRoomPolicy.KillScope(true, 123, 123, Room, "Dungeon2#2.3.3@2,-2", 1, 1, 100, 100), "stale generation");
        Expect(!CombatRoomPolicy.KillScope(true, 123, 123, Room, Room, 1, 2, 100, 100), "registry reset");
        Expect(!CombatRoomPolicy.KillScope(true, 123, 123, Room, Room, 1, 1, 100, 200), "native max HP phase changed");

        // MC-018: Pooled-enemy & fast-registration policy checks
        Expect(CombatRoomPolicy.NeedsReregistration(Room, null, 1f, 50f, 50f), "missing id needs registration");
        Expect(CombatRoomPolicy.NeedsReregistration(Room, OtherRoom + "|EnemySwordsman|0", 1f, 50f, 50f), "pooled enemy from previous room must reregister");
        Expect(CombatRoomPolicy.NeedsReregistration(Room, Room + "|EnemySwordsman|0", 0f, 50f, 50f), "pooled enemy respawned at full HP after death must reregister");
        Expect(!CombatRoomPolicy.NeedsReregistration(Room, Room + "|EnemySwordsman|0", 0.5f, 25f, 50f), "active damaged enemy keeps id");
        Expect(!CombatRoomPolicy.NeedsReregistration(null, Room + "|EnemySwordsman|0", 1f, 50f, 50f), "no place skips reregistration");

        Expect(CombatRoomPolicy.ShouldRegisterOnDamage(true, false, true, false, 50f), "on-demand register for team2 enemy hit");
        Expect(!CombatRoomPolicy.ShouldRegisterOnDamage(false, false, true, false, 50f), "not in session skips on-demand register");
        Expect(!CombatRoomPolicy.ShouldRegisterOnDamage(true, true, true, false, 50f), "player skips on-demand register");
        Expect(!CombatRoomPolicy.ShouldRegisterOnDamage(true, false, false, false, 50f), "non-team2 skips on-demand register");
        Expect(!CombatRoomPolicy.ShouldRegisterOnDamage(true, false, true, true, 50f), "remote apply skips on-demand register");

        Expect(CombatRoomPolicy.CanRetryNonLethalDamage(true, 123, 123, Room, Room, 1, 1, 100f, 100f, 75f, 100f), "non-lethal retry allowed when still above target");
        Expect(!CombatRoomPolicy.CanRetryNonLethalDamage(true, 123, 123, Room, Room, 1, 1, 100f, 100f, 75f, 75f), "non-lethal retry stops once at target");
        Expect(!CombatRoomPolicy.CanRetryNonLethalDamage(true, 123, 123, Room, Room, 1, 1, 100f, 100f, 0f, 100f), "lethal damage uses kill path not non-lethal retry");
        Expect(!CombatRoomPolicy.CanRetryNonLethalDamage(true, 123, 123, Room, OtherRoom, 1, 1, 100f, 100f, 75f, 100f), "non-lethal retry cancels on room change");

        var batch = new List<string> { "stream-1", "hit-1", "stream-2", "hit-2", "spawn-3", "stream-3" };
        var high = new List<string>();
        var stream = new List<string>();
        CombatRoomPolicy.PartitionPriority(batch, s => s.StartsWith("stream-", StringComparison.Ordinal), high, stream);
        Expect(high.Count == 3 && high[0] == "hit-1" && high[1] == "hit-2" && high[2] == "spawn-3", "reliable combat/control drained first in FIFO order");
        Expect(stream.Count == 3 && stream[0] == "stream-1" && stream[1] == "stream-2" && stream[2] == "stream-3", "stream snapshots drained second in FIFO order");

        Expect(CombatRoomPolicy.ShouldFlushImmediately(0f, 3, 0.002f, 0.016f), "lethal hit flushes immediately even inside batch window");
        Expect(CombatRoomPolicy.ShouldFlushImmediately(0.8f, 1, 0.020f, 0.016f), "first hit after idle flushes immediately");
        Expect(!CombatRoomPolicy.ShouldFlushImmediately(0.8f, 2, 0.004f, 0.016f), "rapid multi-enemy AoE non-lethal hits still batch");
        Expect(!CombatRoomPolicy.ShouldFlushImmediately(0f, 0, 1f, 0.016f), "empty outgoing queue does not flush");

        // MC-018 P0/P1: standalone boss place recognition + simultaneous floor-pickup dedup
        Expect(CombatRoomPolicy.IsCombatPlace("Boss_5"), "Boss_5 recognized as combat place by name");
        Expect(CombatRoomPolicy.IsCombatPlace("Boss_Wolf"), "Boss_Wolf recognized as combat place by name");
        Expect(CombatRoomPolicy.IsCombatPlace("Boss_Yngya"), "Boss_Yngya recognized as combat place by name");
        Expect(CombatRoomPolicy.IsCombatPlace("Yngya_Room"), "Yngya_Room recognized as combat place by name");
        Expect(!CombatRoomPolicy.IsCombatPlace("Base"), "Base is not a combat place");
        Expect(CombatRoomPolicy.SameRoom(1, 1, "Boss_5", "Boss_5"), "SameRoom matches standalone Boss_5 arena");
        Expect(CombatRoomPolicy.SameRoom(1, 1, "Boss_Wolf", "Boss_Wolf"), "SameRoom matches standalone Boss_Wolf arena");
        Expect(CombatRoomPolicy.SameRoom(1, 1, "Yngya_Room", "Yngya_Room"), "SameRoom matches standalone Yngya_Room arena");
        Expect(!CombatRoomPolicy.SameRoom(1, 1, "Base", "Base"), "SameRoom rejects Base");

        var recentPickups = new List<CombatRoomPolicy.RecentPickupEntry>
        {
            new CombatRoomPolicy.RecentPickupEntry { Place = Room, ItemType = 20, Quantity = 1, X = 1.0f, Y = 2.0f, Time = 10.0f }
        };
        Expect(CombatRoomPolicy.TryConsumeSimultaneousLocalPickup(recentPickups, Room, 20, 1, 1.5f, 2.2f, 10.2f, 1.5f, 3f), "simultaneous same-drop pickup deduplicates");
        Expect(recentPickups.Count == 0, "consumed simultaneous pickup entry is removed");
        Expect(!CombatRoomPolicy.TryConsumeSimultaneousLocalPickup(recentPickups, Room, 20, 1, 1.5f, 2.2f, 10.2f, 1.5f, 3f), "second distinct remote pickup is not suppressed");
        recentPickups.Add(new CombatRoomPolicy.RecentPickupEntry { Place = Room, ItemType = 20, Quantity = 1, X = 1.0f, Y = 2.0f, Time = 10.0f });
        Expect(!CombatRoomPolicy.TryConsumeSimultaneousLocalPickup(recentPickups, Room, 20, 1, 1.0f, 2.0f, 12.0f, 1.5f, 3f), "expired local pickup window does not suppress later remote pickup");

        // P0 Blocker #1: Fail-closed mixed-build compatibility gate (exp.3 0.9.4.2 vs exp.4 0.9.5.4)
        Expect(VersionGatePolicy.IsValidVersionToken("0.9.5.4"), "0.9.5.4 is a valid numeric-dot version token");
        Expect(VersionGatePolicy.IsValidVersionToken("0.9.4.2"), "0.9.4.2 is a valid numeric-dot version token");
        Expect(!VersionGatePolicy.IsValidVersionToken(null), "null version token rejected");
        Expect(!VersionGatePolicy.IsValidVersionToken(""), "empty version token rejected");
        Expect(!VersionGatePolicy.IsValidVersionToken(" 0.9.5.4 "), "whitespace-padded version token rejected");
        Expect(!VersionGatePolicy.IsValidVersionToken("0.9.5-exp.4"), "non-numeric suffix rejected by wire validator");
        Expect(!VersionGatePolicy.IsValidVersionToken("0..9.5"), "double-dot malformed version rejected");
        Expect(!VersionGatePolicy.IsValidVersionToken("0.9.5.4.1"), "too many dot segments rejected");
        Expect(VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.5.4"), "exact exp.4 0.9.5.4 == 0.9.5.4 passes");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.4.2"), "new host 0.9.5.4 rejects old guest 0.9.4.2");
        Expect(!VersionGatePolicy.AreCompatible("0.9.4.2", "0.9.5.4"), "old host 0.9.4.2 rejects new guest 0.9.5.4");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", null), "unknown/null partner version fails closed");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", "bad"), "malformed partner version fails closed");
        Expect(VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.5-exp.4", "0.9.5.4", "0.9.5-exp.4"), "exact version + build identity passes");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.5-exp.4", "0.9.5.4", null), "missing remote build identity fails closed");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.5-exp.4", "0.9.5.4", "0.9.5-exp.3"), "same numeric version with different build identity fails closed");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.5-exp.4", "0.9.4.2", null), "exp.4 host rejects legacy exp.3 guest without build identity");
        Expect(!VersionGatePolicy.AreCompatible("0.9.5.4", "0.9.5-exp.4", "0.9.5.4", "bad build!"), "malformed build identity fails closed");
        Expect(!VersionGatePolicy.IsValidBuildIdentity(new string('a', 33)), "oversized build identity rejected");

        // P0 Blocker #2: CoopLifePolicy disconnect/away/revive/epoch/exactly-once fault tests
        var discAttempt = new CoopDeathAttempt(1, CoopDeathReason.SessionEnded, Room);
        Expect(CoopLifePolicy.ShouldProceedAfterFirstWait(discAttempt, 1, mineIsDown: true, playerIsKnockedOut: true, inSession: false, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "disconnected player with Partner reset to Alive proceeds to die (no softlock)");
        Expect(!CoopLifePolicy.ShouldProceedAfterFirstWait(discAttempt, 1, mineIsDown: true, playerIsKnockedOut: true, inSession: true, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "reconnected player with living partner present cancels SessionEnded death");

        var absentAttempt = new CoopDeathAttempt(2, CoopDeathReason.PartnerAbsent, Room);
        Expect(CoopLifePolicy.ShouldProceedAfterFirstWait(absentAttempt, 2, mineIsDown: true, playerIsKnockedOut: true, inSession: true, partnerIsAlive: true, hostAlone: true, partnerOutOfRun: false, currentPlace: Room),
            "host alone with Partner==Alive proceeds to die");

        var awayAttempt = new CoopDeathAttempt(3, CoopDeathReason.PartnerOutOfRun, Room);
        Expect(CoopLifePolicy.ShouldProceedAfterFirstWait(awayAttempt, 3, mineIsDown: true, playerIsKnockedOut: true, inSession: true, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: true, currentPlace: Room),
            "partner out of dungeon with Partner==Alive proceeds to die");
        Expect(!CoopLifePolicy.ShouldProceedAfterFirstWait(awayAttempt, 3, mineIsDown: true, playerIsKnockedOut: true, inSession: true, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "partner returned to dungeon before 1.2s wait cancels PartnerOutOfRun death");

        var bothDownAttempt = new CoopDeathAttempt(4, CoopDeathReason.PartnerDownOrDead, Room);
        Expect(CoopLifePolicy.ShouldProceedAfterFirstWait(bothDownAttempt, 4, mineIsDown: true, playerIsKnockedOut: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "both down proceeds to die");
        Expect(!CoopLifePolicy.ShouldProceedAfterFirstWait(bothDownAttempt, 4, mineIsDown: false, playerIsKnockedOut: false, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "valid revive during 1.2s first window cancels death");
        Expect(!CoopLifePolicy.ShouldProceedAfterFirstWait(bothDownAttempt, 5, mineIsDown: true, playerIsKnockedOut: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "stale epoch after GetUp/ResetSession/rejoin cannot proceed after first wait");

        // HostSave deferred/immediate send gate tests (Faye 14:14 ET P0 edge + Protocol PartnerEpoch/PartnerPeerId contract)
        Expect(VersionGatePolicy.ShouldSendHostSave(1, 1, 10, 10, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 42),
            "valid same-build lobby deferred send passes");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 2, 10, 10, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 42),
            "disconnect/rejoin during deferred delay invalidates SaveEpoch and blocks send");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 1, 10, 11, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 42),
            "PartnerEpoch bump during deferred delay blocks send even for same version");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 1, 0, 0, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 42),
            "uninitialized PartnerEpoch==0 fails closed");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 1, 10, 10, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: false, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 42),
            "mismatched/unknown partner replacement during deferred delay blocks send");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 1, 10, 10, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 99, currentPartnerPeerId: 42),
            "stale peer target mismatch blocks deferred send");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 1, 10, 10, inSession: true, isServerCreator: true, gameUp: true, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 99),
            "different current PartnerPeerId during deferred delay blocks send");
        Expect(!VersionGatePolicy.ShouldSendHostSave(1, 1, 10, 10, inSession: true, isServerCreator: true, gameUp: false, hasDataManager: true, versionCompatible: true, requestedFrom: 42, activeTarget: 42, currentPartnerPeerId: 42),
            "host not Up blocks send");
        Expect(!VersionGatePolicy.ShouldScheduleDeferredSave(alreadyDeferred: true, currentTarget: 42, requestedFrom: 42),
            "duplicate deferred SaveRequest for same peer is suppressed");
        Expect(VersionGatePolicy.ShouldScheduleDeferredSave(alreadyDeferred: true, currentTarget: 42, requestedFrom: 99),
            "new peer replaces pending deferred target with fresh epoch");

        // Second 0.5s fallback window + reason-specific eligibility + exactly-once + stale Dying clear guard
        Expect(CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 4, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "active epoch proceeds to GameOnDie fallback when first hit did not kill");
        Expect(CoopLifePolicy.ShouldProceedFallback(discAttempt, 1, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: false, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "disconnected fallback still proceeds even when Partner reset to Alive");
        Expect(CoopLifePolicy.ShouldProceedFallback(awayAttempt, 3, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: true, currentPlace: Room),
            "away partner fallback still proceeds even when Partner is Alive");
        Expect(!CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 4, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "partner revived during 0.5s fallback cancels GameOnDie");
        Expect(!CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 4, mineIsDead: false, mineIsAlive: true, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "local player alive during 0.5s fallback cancels GameOnDie");
        Expect(!CoopLifePolicy.ShouldProceedFallback(discAttempt, 1, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: true, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "session reconnected with living present partner during 0.5s fallback cancels GameOnDie");
        Expect(!CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 4, mineIsDead: true, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "already-dead player skips fallback (exactly-once game over)");
        Expect(!CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 5, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "revive or reset during 0.5s fallback window increments epoch and blocks GameOnDie");
        Expect(!CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 4, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: false, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: Room),
            "replaced PlayerFarming instance blocks stale fallback");
        Expect(!CoopLifePolicy.ShouldProceedFallback(bothDownAttempt, 4, mineIsDead: false, mineIsAlive: false, playerStillValid: true, samePlayerInstance: true, inSession: true, partnerIsAlive: false, hostAlone: false, partnerOutOfRun: false, currentPlace: "Base"),
            "scene/place change blocks stale fallback");
        Expect(CoopLifePolicy.ShouldClearDying(bothDownAttempt, 4), "matching epoch clears Dying");
        Expect(!CoopLifePolicy.ShouldClearDying(bothDownAttempt, 5), "stale coroutine does not clear Dying for newer epoch");

        Console.WriteLine($"MC013/MC018 combat-room + P0 gate/life policy: {Checks} checks passed");
    }
}