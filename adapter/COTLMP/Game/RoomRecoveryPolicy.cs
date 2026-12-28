/* MIT - Red Performance B: non-destructive recovery gate. */
namespace COTLMP.Game
{
    internal static class RoomRecoveryPolicy
    {
        // An empty enemy list is ambiguous: intro, inter-wave delay, or truly cleared.
        // Only the game-confirmed completed state authorizes a door repair.
        internal static bool CanRepair(bool inSession, bool completed, bool hasPlace, bool sceneBusy, bool boss)
            => inSession && completed && hasPlace && !sceneBusy && !boss;
    }
}
