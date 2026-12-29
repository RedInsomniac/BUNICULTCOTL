/* MIT - Red Performance F: restore the inactive native time HUD after verified clock recovery. */
using System;
using System.Collections;
using System.IO;
using System.Linq;
using MMTools;
using HarmonyLib;
using System.Reflection;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace COTLMP.Game
{
    internal static class CultClock
    {
        // Matches HUD_Manager.ShowBaseHUD in the installed game: activate this container
        // before invoking its native transition. Don't activate unrelated HUD parents.
        private static readonly FieldInfo TimeContainerField = AccessTools.Field(typeof(HUD_Manager), "_timeContainer");

        internal static IEnumerator Watch()
        {
            float quietSince = -1f, localQuietSince = -1f, frozenSince = -1f, reportAt = 0f, progressionQuietSince = -1f;
            bool repaired = false;
            // MoveBackInFunction calls StopAllCoroutines and takes one second to finish.
            // Don't restart it each watchdog tick; verify real state after three seconds.
            UI_Transitions lastHudWidget = null;
            float lastHudAttempt = -1000f;
            int hudAttempts = 0;
            bool verifyHud = false;
            int lastDay = -1; float lastMinute = -1f, lastMovedAt = -1000f;
            int lastSeason = int.MinValue, lastWeather = int.MinValue, lastSeasonTs = int.MinValue, lastWinterSev = int.MinValue;
            float lastSeasonSentAt = -1000f;
            while (true)
            {
                yield return new WaitForSecondsRealtime(1f);
                try { DoctrineStoneSync.Tick(); }
                catch (Exception e) { Plugin.Logger?.LogWarning("[MC021] Native stone reconciliation failed: " + e.Message); }
                if (!CoopSync.InSession || !CultSync.IsReady || DataManager.Instance == null)
                {
                    quietSince = localQuietSince = frozenSince = progressionQuietSince = -1f;
                    repaired = false; lastDay = -1; lastMinute = -1f; lastMovedAt = -1000f;
                    lastSeason = lastWeather = lastSeasonTs = lastWinterSev = int.MinValue;
                    lastSeasonSentAt = -1000f;
                    reportAt = 0f;
                    lastHudWidget = null; lastHudAttempt = -1000f; hudAttempts = 0; verifyHud = false;
                    continue;
                }
                try
                {
                    var data = DataManager.Instance;
                    var hud = HUD_Manager.Instance;
                    var now = Time.realtimeSinceStartup;
                    bool baseScene = SceneManager.GetActiveScene().name == "Base Biome 1";
                    bool quest = ObjectiveManager.GroupExists("Objectives/GroupTitles/BonesAndRitual", false) ||
                                 ObjectiveManager.GroupExists("Objectives/GroupTitles/PreachSermon", false);
                    bool temple = data.BaseStructures != null && data.BaseStructures.Any(x => x != null &&
                        (x.Type == StructureBrain.TYPES.TEMPLE || x.Type == StructureBrain.TYPES.TEMPLE_II || x.Type == StructureBrain.TYPES.TEMPLE_III || x.Type == StructureBrain.TYPES.TEMPLE_IV));
                    int bosses = data.KilledBosses?.Count ?? 0;
                    int day = TimeManager.CurrentDay; float minute = TimeManager.CurrentGameTime;
                    bool paused = TimeManager.PauseGameTime;
                    bool creditedSermon = data.PreviousSermonDayIndex >= 1 && data.PreviousSermonDayIndex <= day;
                    bool changed = lastDay != day || Math.Abs(lastMinute - minute) > 0.01f;
                    if (lastDay >= 0 && (day > lastDay || (day == lastDay && minute > lastMinute + 0.01f))) lastMovedAt = now;
                    if (!baseScene || !paused || !CultSync.Hosting) frozenSince = -1f;
                    else if (changed || frozenSince < 0f) frozenSince = now;
                    lastDay = day; lastMinute = minute;
                    var player = PlayerFarming.Instance;
                    var state = player?.state?.CURRENT_STATE;
                    bool alive = player != null && player.health != null && player.health.HP > 0f;
                    bool moving = state == StateMachine.State.Idle || state == StateMachine.State.Moving;
                    bool transition = MMTransition.IsPlaying;
                    bool letterbox = LetterBox.IsPlaying;
                    bool conversation = MMConversation.isPlaying;
                    bool holding = SceneEnds.Waiting || SharedScenes.HoldingRoom;
                    bool menu = Lamb.UI.UIMenuBase.ActiveMenus.Any(m => m != null && m.gameObject.activeInHierarchy);
                    bool altar = Interaction_TempleAltar.Instance != null && Interaction_TempleAltar.Instance.Activated;
                    bool hudVisible = hud != null && !hud.Hidden;
                    bool hudTransition = HUD_Manager.IsTransitioning;
                    var timeWidget = hud != null ? hud.TimeTransitions : null;
                    var timeContainer = hud != null && TimeContainerField != null ? TimeContainerField.GetValue(hud) as GameObject : null;
                    bool inIntro = IntroCoop.Apart;
                    int friendHands = CultHands.FriendCount;
                    // CultSync makes the host's clock authoritative even when the partner is loading.
                    // Do not confuse a remote transition with a local dialogue or a follower in their hands.
                    bool localSafe = CultClockPolicy.LocalFreePlay(baseScene, alive, moving, !inIntro, !transition,
                        !letterbox, !conversation, !holding, Time.timeScale > 0f, hudVisible, !menu, !altar, friendHands == 0);
                    // The native ritual callbacks complete the quest before marking the ritual.
                    // A completed loyalty/map reveal may therefore leave the permission false.
                    // Recover only the earned gate, outside either player's active scene.
                    if (!localSafe) progressionQuietSince = -1f;
                    else if (progressionQuietSince < 0f) progressionQuietSince = now;
                    float progressionStable = progressionQuietSince < 0f ? 0f : now - progressionQuietSince;
                    bool earlyGate = ObjectiveManager.GroupExists("Objectives/GroupTitles/GoToDungeon", false) ||
                        ObjectiveManager.GroupExists("Objectives/GroupTitles/WarmCult", false) ||
                        ObjectiveManager.GroupExists("Objectives/GroupTitles/Temple", false);
                    if (ProgressionPolicy.RestoreMap(CultSync.Hosting, localSafe, progressionStable, !data.UnlockBaseTeleporter,
                        data.HasPerformedRitual, data.OnboardingFinished, data.ShowLoyaltyBars, data.FirstDoctrineStone,
                        data.DiscoveredLocations != null && data.DiscoveredLocations.Contains(FollowerLocation.Hub1_RatauOutside),
                        data.DiscoveredLocations?.Count ?? 0, data.WinterModeActive || data.SurvivalModeActive, earlyGate))
                    {
                        data.UnlockBaseTeleporter = true;
                        Plugin.Logger?.LogWarning("[MC021] Restored earned native map permission after completed ritual and Ratau reveal.");
                    }
                    if (ProgressionPolicy.RestoreDoctrineUi(CultSync.Hosting, localSafe, progressionStable,
                        data.FirstDoctrineStone, data.DoctrineStoneTotalCount, data.DoctrineCurrentCount, data.CompletedDoctrineStones))
                    {
                        data.FirstDoctrineStone = true;
                        Plugin.Logger?.LogWarning("[MC021] Restored earned first doctrine UI gate from completed stone.");
                    }
                    bool safe = localSafe && RoomSync.PartnerPlace == "Base Biome 1";
                    if (!safe || !paused) quietSince = -1f;
                    else if (quietSince < 0f) quietSince = now;
                    if (!localSafe || !paused) localQuietSince = -1f;
                    else if (localQuietSince < 0f) localQuietSince = now;
                    float stable = quietSince < 0f ? 0f : now - quietSince;
                    float localStable = localQuietSince < 0f ? 0f : now - localQuietSince;
                    float frozen = frozenSince < 0f ? 0f : now - frozenSince;
                    if (baseScene && now >= reportAt)
                    {
                        reportAt = now + 5f;
                        Plugin.Logger?.LogInfo($"[CLOCK] host={CultSync.Hosting} day={day} minute={minute:F1} phase={TimeManager.CurrentPhase} paused={paused} finished={data.OnboardingFinished} ritual={data.HasPerformedRitual} tutorial={data.InTutorial} pending={quest} quiet={safe} localQuiet={localSafe} localStable={localStable:F1} frozen={frozen:F1} partner={RoomSync.PartnerPlace ?? "loading"} state={state} alive={alive} intro={inIntro} transition={transition} letterbox={letterbox} talk={conversation} holding={holding} ts={Time.timeScale:F2} hudVisible={hudVisible} menu={menu} altar={altar} friendHands={friendHands} sermonDay={data.PreviousSermonDayIndex} indicator={timeWidget?.Revealed} timeActiveSelf={timeContainer?.activeSelf} timeActiveHierarchy={timeContainer?.activeInHierarchy} transitionActiveHierarchy={timeWidget?.gameObject?.activeInHierarchy} hudTransition={hudTransition} temple={temple} bosses={bosses} winter={data.WinterModeActive}");
                    }
                    bool normal = CultClockPolicy.CanRecover(CultSync.Hosting, data.OnboardingFinished, data.HasPerformedRitual, data.InTutorial, quest, safe, paused, stable);
                    bool stranded = CultClockPolicy.CanRecoverStrandedHost(CultSync.Hosting, data.OnboardingFinished, data.HasPerformedRitual, data.InTutorial, quest, temple, bosses > 0, data.WinterModeActive, localSafe, paused, creditedSermon, frozen, localStable);
                    if (!repaired && (normal || stranded))
                    {
                        // Only release the native pause; never change day, quests, sermon/ritual cooldown or tutorial flags.
                        TimeManager.PauseGameTime = false;
                        repaired = true;
                        Plugin.Logger?.LogWarning(stranded ? "[CLOCK] Released stranded tutorial pause on authoritative host after verified progress and local free play." : "[CLOCK] Released stranded post-onboarding pause; normal host simulation resumes.");
                    }
                    // Do not require the other player to be in the same room merely to display a clock.
                    // Mirrors still need proof that the host's clock advanced; no synthetic clock ticks.
                    bool normalHud = safe && data.OnboardingFinished && data.HasPerformedRitual && !data.InTutorial && !quest &&
                        (CultSync.Mirror || !TimeManager.PauseGameTime);
                    bool recoveredHud = CultClockPolicy.CanRevealRecoveredClock(localSafe, temple, bosses > 0, creditedSermon, !data.WinterModeActive,
                        CultSync.Hosting && !TimeManager.PauseGameTime && (repaired || now - lastMovedAt < 5f), CultSync.Mirror && now - lastMovedAt < 5f);
                    bool eligibleHud = (normalHud || recoveredHud) && !hudTransition;
                    bool exists = timeWidget != null && timeContainer != null;
                    if (timeWidget != lastHudWidget)
                    {
                        lastHudWidget = timeWidget;
                        verifyHud = false;
                        hudAttempts = 0;
                    }
                    // Observe only; a real native Hide/Show cycle or an actual new widget
                    // permits a future bounded repair but never interrupts an active menu.
                    if (!eligibleHud || !exists)
                    {
                        verifyHud = false;
                        hudAttempts = 0;
                    }
                    else
                    {
                        bool shown = CultClockPolicy.HudActuallyRevealed(timeContainer.activeSelf,
                            timeContainer.activeInHierarchy, timeWidget.gameObject.activeInHierarchy, timeWidget.Revealed, !timeWidget.Hidden);
                        float elapsed = now - lastHudAttempt;
                        if (verifyHud && elapsed >= CultClockPolicy.HudSettleSeconds)
                        {
                            verifyHud = false;
                            string actual = $"activeSelf={timeContainer.activeSelf} activeInHierarchy={timeContainer.activeInHierarchy} transitionActiveInHierarchy={timeWidget.gameObject.activeInHierarchy} Revealed={timeWidget.Revealed} Hidden={timeWidget.Hidden}";
                            if (shown) Plugin.Logger?.LogInfo("[CLOCK] Native time indicator verified after animation: " + actual);
                            else Plugin.Logger?.LogWarning("[CLOCK] Native time indicator still hidden after animation: " + actual);
                        }
                        if (shown && !verifyHud) hudAttempts = 0;
                        if (CultClockPolicy.CanStartHudRepair(eligibleHud, exists, shown, elapsed, hudAttempts))
                        {
                            // The native ShowBaseHUD does exactly this before MoveBackInFunction.
                            // It originally deactivated _timeContainer while time was paused; changing the
                            // clock flag did NOT reactivate it. Mirror time remains host-authoritative.
                            if (!timeContainer.activeSelf) timeContainer.SetActive(true);
                            if (timeContainer.activeInHierarchy && timeWidget.gameObject.activeInHierarchy &&
                                (!timeWidget.Revealed || timeWidget.Hidden)) timeWidget.MoveBackInFunction();
                            hudAttempts++;
                            lastHudAttempt = now;
                            verifyHud = true;
                            Plugin.Logger?.LogInfo($"[CLOCK] Native time indicator activation requested ({hudAttempts}/2); awaiting completion.");
                        }
                    }
                    if (CultSync.Hosting && SeasonsManager.Active)
                    {
                        int curSeason = (int)SeasonsManager.CurrentSeason;
                        int curWeather = (int)SeasonsManager.CurrentWeatherEvent;
                        int curTs = SeasonsManager.SeasonTimestamp;
                        int curSev = SeasonsManager.WinterSeverity;
                        bool seasonChanged = curSeason != lastSeason || curWeather != lastWeather || curTs != lastSeasonTs || curSev != lastWinterSev;
                        if (seasonChanged || now - lastSeasonSentAt >= 10f)
                        {
                            lastSeason = curSeason; lastWeather = curWeather; lastSeasonTs = curTs; lastWinterSev = curSev;
                            lastSeasonSentAt = now;
                            CoopSync.Send(CoopSync.Kind.SeasonWeather, Writer =>
                            {
                                Writer.Write(curSeason);
                                Writer.Write(curWeather);
                                Writer.Write(curTs);
                                Writer.Write(curSev);
                            });
                        }
                    }
                }
                catch (Exception e)
                {
                    Plugin.Logger?.LogWarning("[CLOCK] Reading clock state failed: " + e.Message);
                    quietSince = localQuietSince = frozenSince = progressionQuietSince = -1f;
                }
            }
        }

        internal static void OnSeasonWeather(BinaryReader Reader)
        {
            int seasonRaw = Reader.ReadInt32();
            int weatherRaw = Reader.ReadInt32();
            int timestamp = Reader.ReadInt32();
            int winterSeverity = Reader.ReadInt32();

            if (!CultSync.Mirror || !SeasonsManager.Active || DataManager.Instance == null)
                return;

            try
            {
                if (SeasonsManager.SeasonTimestamp != timestamp)
                    SeasonsManager.SeasonTimestamp = timestamp;
                if (SeasonsManager.WinterSeverity != winterSeverity)
                    SeasonsManager.WinterSeverity = winterSeverity;

                var hostSeason = (SeasonsManager.Season)seasonRaw;
                if (SeasonsManager.CurrentSeason != hostSeason)
                {
                    bool prevInstant = SeasonsManager.SetSeasonInstant;
                    SeasonsManager.SetSeasonInstant = true;
                    try
                    {
                        SeasonsManager.SetSeason(hostSeason);
                    }
                    finally
                    {
                        SeasonsManager.SetSeasonInstant = prevInstant;
                    }
                }

                var hostWeather = (SeasonsManager.WeatherEvent)weatherRaw;
                if (SeasonsManager.CurrentWeatherEvent != hostWeather)
                {
                    if (hostWeather == SeasonsManager.WeatherEvent.None)
                    {
                        SeasonsManager.StopWeatherEvent();
                    }
                    else
                    {
                        SeasonsManager.TriggerWeatherEvent(hostWeather, displayName: true);
                        if (SeasonsManager.CurrentWeatherEvent != hostWeather)
                            SeasonsManager.CurrentWeatherEvent = hostWeather;
                    }
                }
            }
            catch (Exception e)
            {
                Plugin.Logger?.LogWarning("[CLOCK] Applying host season/weather failed: " + e.Message);
            }
        }
    }
}
