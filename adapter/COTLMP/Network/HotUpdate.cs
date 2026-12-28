/*
 * PROJECT:     MultiCult / BUNICULT (Cult of the Lamb Multiplayer Fork)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     In-process hot-update stub — disabled by policy in BUNICULT (MC-010)
 * COPYRIGHT:   Copyright 2026 MultiCult contributors (derived from MIT COTLMP)
 */

using System.Collections;

namespace COTLMP.Network
{
    /// <summary>
    /// In-process DLL replacement is disabled in BUNICULT (MC-010).
    /// Updates must be staged offline after clean game shutdown with verified SHA-256 hashes and atomic rollback.
    /// </summary>
    internal static class HotUpdate
    {
        internal const int Contract = 1;
        internal const string PackageName = "CotlCoopMod.zip";
        internal const string MenuScene = "Main Menu";

        internal static string Staged => null;
        internal static string CameFrom => null;
        internal static bool Restarted => false;
        internal static bool CanSwapNow => false;

        internal static void Initialize()
        {
            // Disabled by policy: no in-process loader swap hooks.
        }

        internal static IEnumerator Arrive()
        {
            yield break;
        }

        internal static bool Swap() => false;
    }
}