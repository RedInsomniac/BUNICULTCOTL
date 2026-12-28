using System.Collections.Generic;
namespace COTLMP.Game
{
    internal static class RecruitTravelPolicy
    {
        internal static bool LocalLifecycleMember(string member) =>
            member == "CurrentLocation" || member == "VisitedLocations" || member == "followerRecruitWaiting";
        internal static bool PublishData(bool returningToCult, string member, bool hosting) =>
            (member != "UnlockBaseTeleporter" || hosting) &&
            (!returningToCult || member == "DiscoveredLocations" || member == "UnlockBaseTeleporter");
        internal static bool NormalizeMapCursor(bool localPlayer, bool matchingManager, bool discovered, bool validLocation, bool mismatch) =>
            localPlayer && matchingManager && discovered && validLocation && mismatch;
        internal static bool AcceptUnlock(bool hosting) => !hosting;
        internal static bool DeferWhole(bool localActive, bool alreadyRecruited) => localActive && !alreadyRecruited;
        internal static IEnumerable<T> NewDiscoveries<T>(IEnumerable<T> local, IEnumerable<T> remote)
        {
            var seen = new HashSet<T>(local);
            foreach (var value in remote)
                if (seen.Add(value)) yield return value;
        }
    }
}
