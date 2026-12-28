/* MIT - Red Performance G: deterministic ordinary rescue rolls and conservative late matching. */
namespace COTLMP.Game
{
    internal static class RescueEncounterPolicy
    {
        internal static bool CanSeed(bool session, bool dungeon, int run, bool forced, bool quest)
            => session && dungeon && run != 0 && !forced && !quest;

        internal static int Seed(int roomSeed, int run, int x, int y, int index)
        {
            unchecked
            {
                uint hash = 2166136261;
                foreach (int item in new[] { roomSeed, run, x, y, index, 0x52455343 })
                    hash = (hash ^ (uint)item) * 16777619;
                return (int)hash;
            }
        }

        internal static bool MissionaryRoll(bool session, bool dungeon, int run, int state)
            => session && dungeon && run != 0 && (state == 0 || state == 1);

        internal static int MissionarySeed(int roomSeed, int run, int x, int y, int state)
            => Seed(roomSeed, run, x, y, unchecked(0x4d495300 + state));

        // Native missionary dialog has exactly two lines and neither responses nor a callback.
        // Normal/Injured differ only by the native text, not by the shared line progression.
        internal static bool IsMissionaryTalk(string first, string second, int count, bool hasResponses, bool hasCallback)
            => count == 2 && !hasResponses && !hasCallback &&
               ((first == "Conversation_NPC/MissionaryTrapped/Normal/0" && second == "Conversation_NPC/MissionaryTrapped/Normal/1") ||
                (first == "Conversation_NPC/MissionaryTrapped/Injured/0" && second == "Conversation_NPC/MissionaryTrapped/Injured/1"));

        internal const int MissionaryEncounterLimit = 16;
        internal static int MissionaryTalkKey(string place, int run, int ordinal)
        {
            unchecked
            {
                uint hash = 2166136261;
                foreach (char item in "missionary-trapped|" + place)
                    hash = (hash ^ item) * 16777619;
                return (int)((((hash ^ (uint)run) * 16777619) ^ (uint)ordinal) * 16777619);
            }
        }

        internal static bool IsMissionaryTalkKey(string place, int run, int key)
        {
            if (run == 0 || string.IsNullOrEmpty(place) || !place.Contains("#")) return false;
            for (int ordinal = 0; ordinal < MissionaryEncounterLimit; ordinal++)
                if (MissionaryTalkKey(place, run, ordinal) == key) return true;
            return false;
        }
        // Missionary coroutine must finish its native scaled one-second departure after LetterBox.Hide.
        // Non-missionary barriers retain their established behavior.
        internal static bool MayFreezeScene(bool localMissionary, bool partnerMissionary, bool matchingTalk, bool existingMatch)
            => !localMissionary && (!partnerMissionary || matchingTalk) && existingMatch;
    }
}
