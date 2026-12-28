/*
 * PROJECT:     MultiCult / BUNICULT (Cult of the Lamb Multiplayer Fork)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Version comparison helpers with upstream auto-update/installer paths disabled (MC-010)
 * COPYRIGHT:   Copyright 2026 MultiCult contributors (derived from MIT COTLMP)
 */

using BepInEx;
using System;
using System.IO;
using System.Linq;

namespace COTLMP.Network
{
    /// <summary>
    /// BUNICULT version identity and comparison helper.
    /// Upstream GitHub release fetching, peer-supplied release URLs, automatic installer execution,
    /// and in-process DLL hot-swaps are intentionally disabled (MC-010).
    /// </summary>
    internal static class Updater
    {
        internal const bool UpstreamUpdaterDisabled = true;

        /* Retained as null: upstream auto-check is disabled */
        internal static string Latest => null;

        /* Retained fields for TestHarness source compatibility (no network/installer action taken) */
        internal static string PretendVersion, ReleaseFrom, OfferShot, ProgressShot;
        internal static bool TakeOffer, QuietInstaller, NoHotUpdate = true;

        internal static string TakenMark => Path.Combine(Paths.ConfigPath, "cotlmp-update-taken");

        /// <summary>
        /// This mod's version (or the one the test harness has it pretend)
        /// </summary>
        internal static string Version => PretendVersion ?? Data.Version.CotlMpVer;

        /// <summary>
        /// A newer version than ours ("0.2.10" is newer than "0.2.9")
        /// </summary>
        internal static bool Newer(string Theirs, string Ours)
        {
            int[] Parse(string Text) => (Text ?? "").TrimStart('v', 'V').Split('.', '-').Select(Part => int.TryParse(Part, out int Number) ? Number : 0).ToArray();
            int[] A = Parse(Theirs), B = Parse(Ours);
            for (int Index = 0; Index < Math.Max(A.Length, B.Length); Index++)
            {
                int Left = Index < A.Length ? A[Index] : 0, Right = Index < B.Length ? B[Index] : 0;
                if (Left != Right)
                    return Left > Right;
            }
            return false;
        }

        /// <summary>
        /// Disabled in BUNICULT (MC-010): never contacts upstream release endpoints from OnlineMenu.
        /// </summary>
        internal static void Initialize()
        {
            Plugin.Logger?.LogInfo("[BUNICULT.Update] Upstream auto-updater disabled (MC-010).");
        }

        internal static void OnlineOpened()
        {
            // Intentionally a no-op: upstream GitHub polling is disabled.
        }

        /// <summary>
        /// Disabled in BUNICULT (MC-010): never downloads upstream releases, accepts peer-supplied URLs,
        /// executes installers, or hot-swaps DLLs while the game runs.
        /// </summary>
        internal static void TakeVersion(string Target, ulong Rejoin, Action OnFailed = null)
        {
            Plugin.Logger?.LogWarning(
                $"[BUNICULT.Update] Blocked automatic update request (target={Target ?? "unknown"}): upstream/peer-triggered downloads and installers are disabled. Update manually via a verified BUNICULT release package.");
            // Fail closed: do not invoke OnFailed to auto-continue a mismatched join.
        }

        internal static void TellReady()
        {
            // No-op: in-process hot-update staging is disabled.
        }

        internal static void MarkRejoin(ulong Host)
        {
            // No-op: forced restart/rejoin from automatic updater is disabled.
        }

        internal static void Welcome()
        {
            // No-op: in-process hot-update welcome is disabled.
        }
    }
}