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
        Console.WriteLine($"MC016/017 recruit/travel policy: {Checks} checks passed");
    }
}
