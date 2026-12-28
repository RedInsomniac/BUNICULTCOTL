/* MIT - Red Performance D: recover stranded day-one tutorial clock without skipping objectives. */
namespace COTLMP.Game
{
    internal static class CultClockPolicy
    {
        internal static bool CanRecover(bool host, bool finished, bool performedRitual,
            bool tutorial, bool pendingQuest, bool quiet, bool paused, float stableSeconds)
            => host && finished && performedRitual && !tutorial && !pendingQuest && quiet && paused && stableSeconds >= 15f;

        // A temple, a recorded boss defeat, and a credited sermon are concrete evidence of progress.
        // Only recover the stuck early-tutorial clock; no quest, reward or cooldown is fabricated.
        internal static bool CanRecoverStrandedTutorial(bool host, bool finished, bool ritual,
            bool tutorial, bool pending, bool temple, bool bossDefeated, bool winter,
            bool quiet, bool paused, bool creditedSermon, float stableSeconds)
            => host && !finished && !ritual && tutorial && pending && temple && bossDefeated && !winter &&
               quiet && paused && creditedSermon && stableSeconds >= 15f;

        // A quiet local world matters; a remote room announcement does not control host time.
        internal static bool LocalFreePlay(bool baseScene, bool alive, bool moving, bool notIntro,
            bool noTransition, bool noLetterbox, bool noConversation, bool notHolding, bool playing,
            bool hudVisible, bool noMenu, bool noAltar, bool noFriendHands)
            => baseScene && alive && moving && notIntro && noTransition && noLetterbox &&
               noConversation && notHolding && playing && hudVisible && noMenu && noAltar && noFriendHands;

        // Verify a long-running paused/frozen clock before waiting for a short safe local window.
        // Partner presence is deliberately not a gate: CultSync owns the clock on the host.
        internal static bool CanRecoverStrandedHost(bool host, bool finished, bool ritual,
            bool tutorial, bool pending, bool temple, bool bossDefeated, bool winter,
            bool localQuiet, bool paused, bool creditedSermon, float frozenSeconds, float quietSeconds)
            => quietSeconds >= 3f && CanRecoverStrandedTutorial(host, finished, ritual, tutorial,
               pending, temple, bossDefeated, winter, localQuiet, paused, creditedSermon, frozenSeconds);

        internal static bool CanRevealRecoveredClock(bool localQuiet, bool temple, bool bossDefeated,
            bool creditedSermon, bool notWinter, bool hostRepaired, bool mirrorObservedTime)
            => localQuiet && temple && bossDefeated && creditedSermon && notWinter &&
               (hostRepaired || mirrorObservedTime);

        // Installed UI_Transitions.MoveBarIn requires a whole second. We wait longer
        // and cap retries rather than StopAllCoroutines on each one-second watch tick.
        internal const float HudSettleSeconds = 3f;
        internal static bool HudActuallyRevealed(bool containerSelf, bool containerHierarchy,
            bool transitionHierarchy, bool revealed, bool notHidden)
            => containerSelf && containerHierarchy && transitionHierarchy && revealed && notHidden;

        internal static bool CanStartHudRepair(bool eligible, bool exists, bool alreadyShown,
            float sincePreviousAttempt, int priorAttempts)
            => eligible && exists && !alreadyShown && sincePreviousAttempt >= HudSettleSeconds && priorAttempts < 2;
    }
}

