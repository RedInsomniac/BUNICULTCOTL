namespace COTLMP.Game
{
    // Positive per-actor pose evidence only; exact generation and run must match.
    internal static class CombatRoomPolicy
    {
        internal static bool SameRoom(int local, int remote, string mine, string theirs) =>
            local != 0 && local == remote && mine != null && mine.Contains("#") && mine == theirs;
        internal static bool Finite(params float[] values)
        {
            foreach (float value in values)
                if (float.IsNaN(value) || float.IsInfinity(value)) return false;
            return true;
        }
        internal static bool CurrentActor(int packetRun, int localRun, string place, string actor) =>
            packetRun != 0 && packetRun == localRun && !string.IsNullOrEmpty(place) && actor != null &&
            actor.StartsWith(place + "|", System.StringComparison.Ordinal);
        internal static bool CanApplyNativeDamage(bool roomReady, bool active, bool invincible, bool untouchable, bool spawning, bool live) =>
            roomReady && active && !invincible && !untouchable && !spawning && live;
        internal static bool KillScope(bool session, int run, int currentRun, string room, string currentRoom, int epoch, int currentEpoch, float maxHp, float currentMaxHp) =>
            session && run != 0 && run == currentRun && !string.IsNullOrEmpty(room) && room == currentRoom &&
            epoch == currentEpoch && maxHp > 0 && maxHp == currentMaxHp;
        internal static bool CanFollow(bool roomReady, bool seen, float poseAge, float age, bool visible, bool spawning, bool live, float timeout, float settle) =>
            roomReady && seen && poseAge >= 0 && poseAge <= timeout && age >= settle && visible && !spawning && live;
    }
}
