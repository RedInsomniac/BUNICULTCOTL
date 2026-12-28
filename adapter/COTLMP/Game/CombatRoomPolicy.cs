using System;
using System.Collections.Generic;

namespace COTLMP.Game
{
    // Positive per-actor pose evidence only; exact generation and run must match.
    internal static class CombatRoomPolicy
    {
        internal static bool SameRoom(int local, int remote, string mine, string theirs) =>
            local != 0 && local == remote && IsCombatPlace(mine) && mine == theirs;

        internal static bool Finite(params float[] values)
        {
            foreach (float value in values)
                if (float.IsNaN(value) || float.IsInfinity(value)) return false;
            return true;
        }

        internal static bool CurrentActor(int packetRun, int localRun, string place, string actor) =>
            packetRun != 0 && packetRun == localRun && !string.IsNullOrEmpty(place) && actor != null &&
            actor.StartsWith(place + "|", StringComparison.Ordinal);

        internal static bool CanApplyNativeDamage(bool roomReady, bool active, bool invincible, bool untouchable, bool spawning, bool live) =>
            roomReady && active && !invincible && !untouchable && !spawning && live;

        internal static bool KillScope(bool session, int run, int currentRun, string room, string currentRoom, int epoch, int currentEpoch, float maxHp, float currentMaxHp) =>
            session && run != 0 && run == currentRun && !string.IsNullOrEmpty(room) && room == currentRoom &&
            epoch == currentEpoch && maxHp > 0 && maxHp == currentMaxHp;

        internal static bool CanFollow(bool roomReady, bool seen, float poseAge, float age, bool visible, bool spawning, bool live, float timeout, float settle) =>
            roomReady && seen && poseAge >= 0 && poseAge <= timeout && age >= settle && visible && !spawning && live;

        // Pooled enemies reused across rooms (ObjectPool.Spawn) or respawned at full HP after death
        // must drop their stale sync id so guest hits always match the current room and fresh HP.
        internal static bool NeedsReregistration(string place, string existingId, float sentFraction, float hp, float totalHp)
        {
            if (string.IsNullOrEmpty(place))
                return false;
            if (string.IsNullOrEmpty(existingId) || !existingId.StartsWith(place + "|", StringComparison.Ordinal))
                return true;
            return sentFraction <= 0.01f && totalHp > 0f && hp > 0.01f && hp >= totalHp * 0.99f;
        }

        internal static bool ShouldRegisterOnDamage(bool inSession, bool isPlayer, bool isTeam2, bool applyingRemote, float totalHp) =>
            inSession && !isPlayer && isTeam2 && !applyingRemote && totalHp > 0f;

        internal static bool CanRetryNonLethalDamage(bool inSession, int ticketRun, int currentRun, string ticketPlace, string currentPlace,
            int ticketEpoch, int currentEpoch, float ticketMaxHp, float currentMaxHp, float targetHp, float currentHp) =>
            KillScope(inSession, ticketRun, currentRun, ticketPlace, currentPlace, ticketEpoch, currentEpoch, ticketMaxHp, currentMaxHp) &&
            targetHp > 0.01f && currentHp > targetHp + 0.01f;

        // Compute native DealDamage amount for a synced kill so HasShield (0.2x), protector,
        // MeleeAttackVulnerability, or DamageModifier (e.g. Wolf phase 3 0.2x) cannot leave a
        // killed enemy alive at 80% HP and lock room doors. Never uses ForceKill.
        internal static float ComputeLethalDamage(float currentHp, bool hasShield, float protectorMultiplier, float meleeVulnerability, float damageModifier)
        {
            if (currentHp <= 0f) return 0f;
            float scale = 1f;
            if (hasShield) scale *= 0.2f;
            if (protectorMultiplier > 0f && protectorMultiplier < 1f) scale *= protectorMultiplier;
            if (meleeVulnerability > 0f && meleeVulnerability < 1f) scale *= meleeVulnerability;
            if (damageModifier > 0f && damageModifier < 1f) scale *= damageModifier;
            float safeScale = Math.Max(0.02f, scale);
            return (currentHp + 1f) / safeScale;
        }

        // Both generated dungeon rooms (place contains "#") and standalone boss arenas
        // (e.g. Boss_1..Boss_5, Boss_Wolf, Boss_Yngya where BiomeGenerator has no CurrentRoom) sync combat.
        internal static bool IsStandaloneBossPlaceName(string place)
        {
            if (string.IsNullOrEmpty(place)) return false;
            return place.StartsWith("Boss_", StringComparison.Ordinal) ||
                   string.Equals(place, "Yngya_Room", StringComparison.Ordinal);
        }

        internal static bool IsCombatPlace(string place, bool isStandaloneBossArena = false)
        {
            if (string.IsNullOrEmpty(place)) return false;
            return place.Contains("#") || isStandaloneBossArena || IsStandaloneBossPlaceName(place);
        }

        // Detect native multi-phase boss HP/totalHP resets or healing jumps (e.g. Frog/Worm/Wolf/Yngya/Brogy/Dorry)
        // so stale Phase-1 min-fractions never swallow Phase-2 guest hits.
        internal static bool DetectBossPhaseOrHealReset(float prevMaxHp, float currentMaxHp, float prevFraction, float currentFraction)
        {
            if (currentMaxHp <= 0f) return false;
            if (prevMaxHp > 0f && Math.Abs(currentMaxHp - prevMaxHp) > 0.01f) return true;
            return prevFraction >= 0f && currentFraction > prevFraction + 0.15f;
        }

        // Latest-wins coalescing for single-packet stream traffic (key >= 0), preserving multi-chunk packets (key < 0).
        internal static void CoalesceLatestByKey<T>(IList<T> input, Func<T, int> keySelector, List<T> output)
        {
            output.Clear();
            if (input == null || input.Count == 0) return;
            var lastIndexByKey = new Dictionary<int, int>();
            var keys = new int[input.Count];
            for (int i = 0; i < input.Count; i++)
            {
                int key = keySelector != null ? keySelector(input[i]) : -1;
                keys[i] = key;
                if (key >= 0)
                    lastIndexByKey[key] = i;
            }
            for (int i = 0; i < input.Count; i++)
            {
                int key = keys[i];
                if (key < 0 || lastIndexByKey[key] == i)
                    output.Add(input[i]);
            }
        }

        // Flush lethal hits immediately and flush the first hit after idle without waiting for the next tick.
        internal static bool ShouldFlushImmediately(float fraction, int outgoingCount, float elapsedSinceFlush, float minInterval) =>
            outgoingCount > 0 && (fraction <= 0.001f || (outgoingCount == 1 && elapsedSinceFlush >= minInterval));

        // Drain reliable combat/control packets ahead of replaceable movement/pose snapshots while preserving FIFO per lane.
        internal static void PartitionPriority<T>(IList<T> batch, Func<T, bool> isStream, List<T> highPriority, List<T> stream)
        {
            highPriority.Clear();
            stream.Clear();
            if (batch == null) return;
            for (int i = 0; i < batch.Count; i++)
            {
                T item = batch[i];
                if (isStream != null && isStream(item))
                    stream.Add(item);
                else
                    highPriority.Add(item);
            }
        }

        internal struct RecentPickupEntry
        {
            internal string Place;
            internal int ItemType;
            internal int Quantity;
            internal float X;
            internal float Y;
            internal float Time;
        }

        // Deduplicates simultaneous floor pickups when both players collect the same drop in the same RTT window.
        internal static bool TryConsumeSimultaneousLocalPickup(
            List<RecentPickupEntry> recent,
            string place,
            int itemType,
            int quantity,
            float x,
            float y,
            float now,
            float windowSeconds,
            float matchRadius)
        {
            if (recent == null || recent.Count == 0)
                return false;
            float maxDistSq = matchRadius * matchRadius;
            int bestIndex = -1;
            float bestDistSq = maxDistSq;
            for (int i = recent.Count - 1; i >= 0; i--)
            {
                RecentPickupEntry entry = recent[i];
                if (now - entry.Time > windowSeconds)
                {
                    recent.RemoveAt(i);
                    continue;
                }
                if (entry.ItemType != itemType || entry.Quantity != quantity || !string.Equals(entry.Place, place, StringComparison.Ordinal))
                    continue;
                float dx = entry.X - x;
                float dy = entry.Y - y;
                float distSq = dx * dx + dy * dy;
                if (distSq <= bestDistSq)
                {
                    bestDistSq = distSq;
                    bestIndex = i;
                }
            }
            if (bestIndex < 0)
                return false;
            recent.RemoveAt(bestIndex);
            return true;
        }
    }
}