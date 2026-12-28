using HarmonyLib;
using UnityEngine.SceneManagement;
using System;
namespace COTLMP.Game
{
    // Normalize the map's local cursor only at the actual native teleporter entry point.
    // Never change native discovery/eligibility, trigger destinations or initiate travel.
    [HarmonyPatch(typeof(Interaction_BaseTeleporter), nameof(Interaction_BaseTeleporter.OnInteract))]
    internal static class OverworldTravel
    {
        [HarmonyPrefix]
        private static void PrepareLocalMap(Interaction_BaseTeleporter __instance)
        {
            if (!CoopSync.InSession || MMTools.MMTransition.IsPlaying || __instance == null ||
                __instance.gameObject.scene != SceneManager.GetActiveScene() || DataManager.Instance == null)
                return;
            try
            {
                var Player = PlayerFarming.Instance;
                var Actual = PlayerFarming.Location;
                var Save = DataManager.Instance;
                bool ManagerMatches = LocationManager.LocationManagers.TryGetValue(Actual, out var Manager) &&
                    Manager != null && Manager.gameObject.scene == SceneManager.GetActiveScene();
                if (RecruitTravelPolicy.NormalizeMapCursor(Player != null, ManagerMatches,
                    Save.DiscoveredLocations.Contains(Actual), Actual != FollowerLocation.None, Save.CurrentLocation != Actual))
                {
                    // Previous versions mirrored another player's location. At genuine local
                    // teleporter use the native location manager is stronger evidence than stale cursor data.
                    Save.CurrentLocation = Actual;
                    Plugin.Logger?.LogInfo($"[MC017] Local overworld map cursor restored to native location {Actual}");
                }
            }
            catch (Exception e) { Plugin.Logger?.LogWarning($"[MC017] Map cursor preparation failed: {e.Message}"); }
        }
    }
}
