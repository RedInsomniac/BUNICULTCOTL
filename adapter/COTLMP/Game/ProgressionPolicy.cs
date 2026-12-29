using System;

namespace COTLMP.Game
{
    // Only native earned evidence permits recovery. Neither recovery path advances a counter,
    // invents objectives, discovers a destination, changes ritual effects, or skips a cutscene.
    internal static class ProgressionPolicy
    {
        internal static bool RestoreMap(bool host, bool free, float stable, bool locked,
            bool ritual, bool finished, bool loyalty, bool doctrine, bool ratauDiscovered,
            int knownLocations, bool restrictedMode, bool earlierGate)
            => host && free && stable >= 3f && locked && ritual && finished && loyalty &&
               doctrine && ratauDiscovered && knownLocations > 1 && !restrictedMode && !earlierGate;

        internal static bool RestoreDoctrineUi(bool host, bool free, float stable,
            bool first, int total, int current, int completed)
            => host && free && stable >= 3f && !first && total >= 3 && current == 0 && completed > 0;

        internal static bool FirstStoneMember(string member)
            => member == "DoctrineStoneTotalCount" || member == "DoctrineCurrentCount" ||
               member == "CompletedDoctrineStones" || member == "FirstDoctrineStone" ||
               member == "InitialDoctrineStone" || member == "ShowFirstDoctrineStone";

        internal static bool HostOnlyStoneMember(string member, bool initial)
            => member == "FirstDoctrineStone" ||
               member == "InitialDoctrineStone" || member == "ShowFirstDoctrineStone" ||
               (initial && (member == "DoctrineStoneTotalCount" || member == "DoctrineCurrentCount" || member == "CompletedDoctrineStones"));

        internal static bool AcceptStoneMember(string member, bool host, bool initial, bool nativeBusy)
            => !FirstStoneMember(member) || (!nativeBusy &&
                (!host || !HostOnlyStoneMember(member, initial)));

        // A native pickup from another instance is only replayed against an actual local
        // matching stone, not against guessed count state.
        internal static bool StoneEventScope(bool compatible, bool peer, int incomingRun, int localRun,
            string incomingPlace, string localPlace, int previousTotal, int localTotal, int matches)
            => compatible && peer && incomingRun != 0 && incomingRun == localRun &&
               !string.IsNullOrEmpty(localPlace) && localPlace == incomingPlace &&
               previousTotal >= 0 && previousTotal == localTotal && matches == 1;

        internal static bool PendingStoneLive(bool accepted, long eventEpoch, long epoch,
            uint sender, uint peer, int eventRun, int run, float age, int previousTotal, int localTotal)
            => !accepted && eventEpoch == epoch && sender == peer &&
               eventRun != 0 && eventRun == run && age >= 0f && age <= 30f &&
               previousTotal >= 0 && localTotal <= previousTotal;
        internal static bool NativeStoneActor(bool localState, bool localMagnet, bool noState, bool localNearby)
            => localState || localMagnet || (noState && localNearby);
    }
}
