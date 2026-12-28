using System;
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
        Expect(CombatRoomPolicy.SameRoom(123,123,Room,Room), "same generation");
        Expect(!CombatRoomPolicy.SameRoom(123,123,Room,"Dungeon2#2.3.3@2,-2"), "different generation");
        Expect(!CombatRoomPolicy.SameRoom(123,321,Room,Room), "different run");
        Expect(!CombatRoomPolicy.SameRoom(0,0,Room,Room), "unknown run");
        Expect(!CombatRoomPolicy.SameRoom(123,123,null,Room), "transition");
        Expect(!CombatRoomPolicy.SameRoom(123,123,"Dungeon2","Dungeon2"), "not generated");
        Expect(CombatRoomPolicy.CanFollow(true,true,.1f,2,true,false,true,1,1.5f), "fresh active pose");
        Expect(!CombatRoomPolicy.CanFollow(true,false,.1f,100,true,false,true,1,1.5f), "never observed");
        Expect(!CombatRoomPolicy.CanFollow(true,true,1.01f,100,true,false,true,1,1.5f), "stale pose");
        Expect(!CombatRoomPolicy.CanFollow(true,true,.1f,100,false,false,true,1,1.5f), "invisible after timeout");
        Expect(!CombatRoomPolicy.CanFollow(true,true,.1f,100,true,true,true,1,1.5f), "spawning or invulnerable after timeout");
        Expect(!CombatRoomPolicy.CanFollow(false,true,.1f,100,true,false,true,1,1.5f), "cutscene");
        Expect(!CombatRoomPolicy.CanFollow(true,true,.1f,100,true,false,false,1,1.5f), "dead");
        Expect(!CombatRoomPolicy.CanFollow(true,true,.1f,.5f,true,false,true,1,1.5f), "settling");
        Expect(!CombatRoomPolicy.CanFollow(true,true,-1,2,true,false,true,1,1.5f), "future timestamp");
        Expect(CombatRoomPolicy.Finite(0,1,-2), "finite");
        Expect(!CombatRoomPolicy.Finite(float.NaN), "NaN");
        Expect(!CombatRoomPolicy.Finite(float.PositiveInfinity), "infinity");
        Expect(CombatRoomPolicy.CurrentActor(123,123,Room,Room+"|boss|0"), "current actor");
        Expect(!CombatRoomPolicy.CurrentActor(123,321,Room,Room+"|boss|0"), "wrong actor run");
        Expect(!CombatRoomPolicy.CurrentActor(123,123,Room,"Dungeon2#2.3.3@2,-2|boss|0"), "wrong actor generation");
        Expect(CombatRoomPolicy.CanApplyNativeDamage(true,true,false,false,false,true), "native ready");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(false,true,false,false,false,true), "native scene busy");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true,true,true,false,false,true), "native invincible");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true,true,false,true,false,true), "native untouchable");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true,true,false,false,true,true), "native spawning");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true,false,false,false,false,true), "native inactive");
        Expect(!CombatRoomPolicy.CanApplyNativeDamage(true,true,false,false,false,false), "native dead");
        Expect(CombatRoomPolicy.KillScope(true,123,123,Room,Room,1,1,100,100), "current kill scope");
        Expect(!CombatRoomPolicy.KillScope(false,123,123,Room,Room,1,1,100,100), "disconnected");
        Expect(!CombatRoomPolicy.KillScope(true,123,321,Room,Room,1,1,100,100), "stale kill run");
        Expect(!CombatRoomPolicy.KillScope(true,123,123,Room,"Dungeon2#2.3.3@2,-2",1,1,100,100), "stale generation");
        Expect(!CombatRoomPolicy.KillScope(true,123,123,Room,Room,1,2,100,100), "registry reset");
        Expect(!CombatRoomPolicy.KillScope(true,123,123,Room,Room,1,1,100,200), "native max HP phase changed");
        Console.WriteLine($"MC013 combat-room policy: {Checks} checks passed");
    }
}
