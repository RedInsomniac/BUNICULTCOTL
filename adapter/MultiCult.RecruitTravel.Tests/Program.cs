using System;
using System.Linq;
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
        Expect(RecruitTravelPolicy.LocalLifecycleMember("CurrentLocation"), "per-player travel position");
        Expect(RecruitTravelPolicy.LocalLifecycleMember("VisitedLocations"), "per-player visits");
        Expect(RecruitTravelPolicy.LocalLifecycleMember("followerRecruitWaiting"), "native recruit lifecycle flag");
        Expect(!RecruitTravelPolicy.LocalLifecycleMember("DiscoveredLocations"), "discoveries shared");
        Expect(!RecruitTravelPolicy.LocalLifecycleMember("UnlockBaseTeleporter"), "native unlock state shared");
        Expect(RecruitTravelPolicy.PublishData(true,"DiscoveredLocations",false), "guest native discovery after crusade");
        Expect(RecruitTravelPolicy.PublishData(true,"DiscoveredLocations",true), "host native discovery after crusade");
        Expect(RecruitTravelPolicy.PublishData(true,"UnlockBaseTeleporter",true), "native host unlock after return");
        Expect(!RecruitTravelPolicy.PublishData(true,"UnlockBaseTeleporter",false), "guest cannot unlock host gate");
        Expect(!RecruitTravelPolicy.PublishData(false,"UnlockBaseTeleporter",false), "guest cannot relock host gate");
        Expect(!RecruitTravelPolicy.PublishData(true,"OtherDungeonState",true), "other return state remains suppressed");
        Expect(RecruitTravelPolicy.PublishData(false,"OtherCultState",true), "normal cult data still syncs");
        Expect(!RecruitTravelPolicy.AcceptUnlock(true), "host refuses guest gate writes");
        Expect(RecruitTravelPolicy.AcceptUnlock(false), "guest applies explicit native host gate");
        Expect(RecruitTravelPolicy.NewDiscoveries(new[]{1,2},new[]{2,3,3}).SequenceEqual(new[]{3}), "only positive new discovered IDs");
        Expect(!RecruitTravelPolicy.NewDiscoveries(new[]{1,2},new[]{1}).Any(), "stale remote list cannot undiscover");
        Expect(!RecruitTravelPolicy.NewDiscoveries(new[]{1,2},new int[0]).Any(), "empty list cannot reset progression");
        Expect(RecruitTravelPolicy.DeferWhole(true,false), "active local recruit defers remote body");
        Expect(!RecruitTravelPolicy.DeferWhole(false,false), "inactive recruit may be replaced through ordinary sync");
        Expect(!RecruitTravelPolicy.DeferWhole(true,true), "already recruited no duplicate body");
        Expect(RecruitTravelPolicy.NormalizeMapCursor(true,true,true,true,true), "local native map cursor correction");
        Expect(!RecruitTravelPolicy.NormalizeMapCursor(false,true,true,true,true), "no local player");
        Expect(!RecruitTravelPolicy.NormalizeMapCursor(true,false,true,true,true), "wrong scene manager");
        Expect(!RecruitTravelPolicy.NormalizeMapCursor(true,true,false,true,true), "undiscovered location");
        Expect(!RecruitTravelPolicy.NormalizeMapCursor(true,true,true,false,true), "invalid location");
        Expect(!RecruitTravelPolicy.NormalizeMapCursor(true,true,true,true,false), "already accurate");
        Expect(ProgressionPolicy.RestoreMap(true,true,3,true,true,true,true,true,true,4,false,false), "earned map permission");
        Expect(!ProgressionPolicy.RestoreMap(false,true,3,true,true,true,true,true,true,4,false,false), "guest cannot repair map");
        Expect(!ProgressionPolicy.RestoreMap(true,false,3,true,true,true,true,true,true,4,false,false), "active native scene remains untouched");
        Expect(!ProgressionPolicy.RestoreMap(true,true,2,true,true,true,true,true,true,4,false,false), "quiet window");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,false,true,true,true,true,true,4,false,false), "already unlocked");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,false,true,true,true,true,4,false,false), "ritual not earned");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,false,true,true,true,4,false,false), "onboarding incomplete");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,true,false,true,true,4,false,false), "loyalty not earned");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,true,true,false,true,4,false,false), "doctrine missing");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,true,true,true,false,4,false,false), "Ratau not discovered");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,true,true,true,true,1,false,false), "no destination");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,true,true,true,true,4,true,false), "restricted native mode");
        Expect(!ProgressionPolicy.RestoreMap(true,true,3,true,true,true,true,true,true,4,false,true), "earlier native gate");
        Expect(ProgressionPolicy.RestoreDoctrineUi(true,true,3,false,3,0,1), "earned doctrine UI");
        Expect(!ProgressionPolicy.RestoreDoctrineUi(true,true,3,false,2,2,0), "third stone missing");
        Expect(!ProgressionPolicy.RestoreDoctrineUi(true,true,3,false,3,3,0), "native animation not finished");
        Expect(!ProgressionPolicy.RestoreDoctrineUi(false,true,3,false,3,0,1), "guest does not repair UI");
        Expect(!ProgressionPolicy.RestoreDoctrineUi(true,true,3,true,3,0,1), "already granted");
        Expect(!ProgressionPolicy.AcceptStoneMember("DoctrineStoneTotalCount",true,true,false), "guest does not overwrite host initial total");
        Expect(!ProgressionPolicy.AcceptStoneMember("DoctrineCurrentCount",true,true,false), "guest does not overwrite pending first counter");
        Expect(!ProgressionPolicy.AcceptStoneMember("CompletedDoctrineStones",true,true,false), "guest does not overwrite pending first stone");
        Expect(ProgressionPolicy.AcceptStoneMember("CompletedDoctrineStones",true,false,false), "preserve later guest doctrine spending");
        Expect(!ProgressionPolicy.AcceptStoneMember("FirstDoctrineStone",false,false,true), "keep pending native guest UI animation intact");
        Expect(ProgressionPolicy.AcceptStoneMember("FirstDoctrineStone",false,true,false), "quiescent guest accepts host gate");
        Expect(ProgressionPolicy.StoneEventScope(true,true,5,5,"room","room",2,2,1), "exact native third pickup");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,5,5,"room","room",2,3,1), "same pickup already consumed");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,5,5,"room","room",2,2,0), "missing native stone");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,5,5,"room","room",2,2,2), "ambiguous stone");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,5,6,"room","room",2,2,1), "stale run");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,5,5,"room","other",2,2,1), "wrong room");
        Expect(!ProgressionPolicy.StoneEventScope(false,true,5,5,"room","room",2,2,1), "different build");
        Expect(!ProgressionPolicy.StoneEventScope(true,false,5,5,"room","room",2,2,1), "different peer");
        Expect(ProgressionPolicy.NativeStoneActor(true,false,false,false), "native local actor");
        Expect(ProgressionPolicy.NativeStoneActor(false,true,false,false), "local magnet callback must run");
        Expect(ProgressionPolicy.NativeStoneActor(false,false,true,true), "local unbound autocollect");
        Expect(!ProgressionPolicy.NativeStoneActor(false,false,false,true), "puppet cannot increment without local callback");
        Expect(!ProgressionPolicy.NativeStoneActor(false,false,true,false), "not a valid local collection");
        Expect(ProgressionPolicy.PendingStoneLive(false,3,3,1,1,9,9,10,2,2), "queued real event stays eligible during room transition");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,9,9,"target","loading",2,2,1), "cannot replay during room transition");
        Expect(ProgressionPolicy.StoneEventScope(true,true,9,9,"target","target",2,2,1), "retry after room arrival with exact native object");
        Expect(!ProgressionPolicy.PendingStoneLive(false,3,4,1,1,9,9,10,2,2), "reconnect epoch invalidates delayed event");
        Expect(!ProgressionPolicy.PendingStoneLive(false,3,3,1,2,9,9,10,2,2), "new peer invalidates delayed event");
        Expect(!ProgressionPolicy.PendingStoneLive(false,3,3,1,1,9,10,10,2,2), "new run invalidates delayed event");
        Expect(!ProgressionPolicy.PendingStoneLive(false,3,3,1,1,9,9,31,2,2), "expired delayed event");
        Expect(!ProgressionPolicy.PendingStoneLive(true,3,3,1,1,9,9,10,2,2), "native local host or guest collection deduplicates queued event");
        Expect(!ProgressionPolicy.PendingStoneLive(false,3,3,1,1,9,9,10,2,3), "simultaneous collection already advanced count");
        Expect(ProgressionPolicy.PendingStoneLive(false,3,3,1,1,9,9,10,2,1), "out of order event waits for prior native fragment");
        Expect(!ProgressionPolicy.StoneEventScope(true,true,9,9,"target","target",2,1,1), "out of order fragment cannot leapfrog");
        Console.WriteLine($"MC016/017 recruit/travel policy: {Checks} checks passed");
    }
}
