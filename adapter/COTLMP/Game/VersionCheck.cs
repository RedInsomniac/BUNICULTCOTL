/*
 * PROJECT:     Cult of the Lamb Multiplayer Mod
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Both players' mod versions compared on joining, with a way to the same one
 * COPYRIGHT:	Copyright 2026 COTLMP contributors
 */

/* IMPORTS ********************************************************************/

using COTLMP.Debug;
using COTLMP.Network;
using HarmonyLib;
using I2.Loc;
using Lamb.UI;
using src.Extensions;
using src.UI;
using System;
using System.Collections;
using System.IO;
using TMPro;
using UnityEngine;

/* CLASSES & CODE *************************************************************/

namespace COTLMP.Game
{
    /// <summary>
    /// The mod versions of the host and the player joining.
    /// </summary>
    /// <remarks>
    /// Both send theirs on joining. Before the host's save is taken, the joining player sees any
    /// difference, with both versions: playing on is allowed, but different versions may break things
    /// or a save. With the host on a newer version the joining player can take exactly that version:
    /// the game updates, starts again and joins the host again by itself. With the host on an older one,
    /// the host can be asked to update: the host's game then offers the same, and the host opens the
    /// game online again afterwards. A host older than this check (0.2.8 and before) sends nothing.
    /// </remarks>
    internal static class VersionCheck
    {
        /* How long the joining player waits for the host's version */
        private const float WaitForHost = 6f;

        /* The partner's version and build identity this session, null while unknown */
        internal static string Partner;
        internal static string PartnerBuildIdentity;
        internal static long PartnerEpoch;
        internal static uint PartnerPeerId;

        /* The test harness: what the joining player picks by itself, and where the windows' frames go */
        internal static string AutoChoice, ShotsDir;

        /* Counters for the test harness report */
        internal static int Warned;
        internal static int Suggested => 0;
        internal static int SuggestionsTaken => 0;

        private static string Ours => Updater.Version;
        private static string OurBuildIdentity => COTLMP.Data.Version.BuildIdentity;

        internal static bool IsPartnerCompatible() =>
            VersionGatePolicy.AreCompatible(Ours, OurBuildIdentity, Partner, PartnerBuildIdentity);

        internal static void Reset()
        {
            Partner = null;
            PartnerBuildIdentity = null;
            PartnerPeerId = 0;
            ++PartnerEpoch;
            HostSave.CancelDeferredSend();
        }

        /// <summary>
        /// Ours, to the partner: the joining player on joining, the host in answer
        /// </summary>
        internal static void Announce()
        {
            CoopSync.Send(CoopSync.Kind.ModVersion, Writer =>
            {
                Writer.Write(Ours);
                Writer.Write(OurBuildIdentity);
            });
            PatchCheck.Announce();
        }

        internal static void OnVersion(uint From, BinaryReader Reader)
        {
            string Theirs = Reader.ReadString();
            /* Only a version that can name a release: anything else is an unknown one (no update to it) */
            if (!COTLMPServer.Data.ModVersionText.IsValid(Theirs) || !VersionGatePolicy.IsValidVersionToken(Theirs))
            {
                Plugin.Logger?.LogWarning($"[COOP] The partner's mod version doesn't read as one ({Theirs?.Length ?? 0} characters): taken as unknown");
                Theirs = null;
            }
            string TheirBuild = null;
            if (Reader.BaseStream.Position < Reader.BaseStream.Length)
            {
                string Candidate = Reader.ReadString();
                if (VersionGatePolicy.IsValidBuildIdentity(Candidate))
                    TheirBuild = Candidate;
                else
                    Plugin.Logger?.LogWarning($"[BUNICULT.Version] Partner build identity invalid ({Candidate?.Length ?? 0} chars): taken as unknown");
            }
            Partner = Theirs;
            PartnerBuildIdentity = TheirBuild;
            PartnerPeerId = From;
            ++PartnerEpoch;
            if (!IsPartnerCompatible())
                HostSave.CancelDeferredSend();
            Plugin.Logger?.LogInfo($"[COOP] The partner's mod is {Theirs ?? "unknown"} ({TheirBuild ?? "no-build-id"}), ours {Ours} ({OurBuildIdentity})");
            if (!Plugin.GlobalsInternal.IsServerCreator)
                return;

            /* The host answers every joining (the friend may come back on another version), says where it
               is (in the lobby or in a game), and hears of a different version as a note: the joining
               player decides */
            Lobby.Send();
            Announce();
            if (!IsPartnerCompatible())
            {
                try
                {
                    NotificationCentre.Instance?.PlayGenericNotificationNonLocalizedParams("Multiplayer/Version/FriendHas",
                        Theirs ?? LocalizationManager.GetTranslation("Multiplayer/Version/Unknown"), Ours);
                }
                catch (Exception e)
                {
                    PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.NETWORK_STACK_COMPONENT, $"Can't show the friend's version: {e.Message}");
                }
            }
        }

        /// <summary>
        /// The joining player, before taking the host's save: true to go on, false when updating instead
        /// </summary>
        internal static IEnumerator Gate(Action<bool> Done)
        {
            float Until = Time.realtimeSinceStartup + WaitForHost;
            while (Partner == null && Time.realtimeSinceStartup < Until && CoopSync.InSession)
                yield return null;
            if (!CoopSync.InSession)
            {
                Done(false);
                yield break;
            }
            if (IsPartnerCompatible())
            {
                Done(true);
                yield break;
            }

            ++Warned;
            string Host = Partner ?? LocalizationManager.GetTranslation("Multiplayer/Version/Unknown");
            string Lines = $"BUNICULT version mismatch: host has {Host}, yours is {Ours}.\n\n" +
                           "Joining is blocked to protect saves and sync. Install the matching verified BUNICULT release package on both PCs, then relaunch.";
            Plugin.Logger?.LogWarning($"[BUNICULT.Version] Mismatch fail-closed: host={Host}, local={Ours} (automatic upstream/peer download disabled).");

            bool Acknowledged = false;
            UIMenuConfirmationWindow Window = Open(Lines, "UI/Generic/Accept", null, "BUNICULT Version Mismatch");
            Window.OnConfirm += () => Acknowledged = true;
            Window.OnCancel += () => Acknowledged = true;

            if (AutoChoice != null)
            {
                yield return Shoot("join");
                Acknowledged = true;
                Window.Hide();
            }
            while (!Acknowledged && CoopSync.InSession)
                yield return null;

            // Fail closed on mismatched BUNICULT build/channel: never download arbitrary code or continue mismatched save sync.
            Done(false);
        }

        /// <summary>
        /// The host: the friend asks us to update to their version
        /// </summary>
        internal static void OnSuggest(BinaryReader Reader)
        {
            string Theirs = Reader.ReadString();
            if (!Plugin.GlobalsInternal.IsServerCreator)
                return;
            if (!COTLMPServer.Data.ModVersionText.IsValid(Theirs) || !VersionGatePolicy.IsValidVersionToken(Theirs))
            {
                Plugin.Logger?.LogWarning($"[BUNICULT.Version] Ignored invalid peer update suggestion ({Theirs?.Length ?? 0} chars).");
                return;
            }
            Plugin.Logger?.LogWarning($"[BUNICULT.Version] Peer suggested version {Theirs} (ours {Ours}); peer-triggered automatic updates are disabled in BUNICULT.");
        }

        /// <summary>
        /// The game's own confirmation window, with our words on its buttons
        /// </summary>
        internal static UIMenuConfirmationWindow Open(string Body, string Yes, string No, string Header = null)
        {
            UIMenuConfirmationWindow Window = MonoSingleton<UIManager>.Instance.ConfirmationWindowTemplate.Instantiate();
            Window.Show();
            Window.Configure(Header ?? LocalizationManager.GetTranslation("Multiplayer/Version/Title"), Body, acceptOnly: No == null);
            Label(Window, "_confirmButton", Yes);
            if (No != null)
                Label(Window, "_cancelButton", No);
            return Window;
        }

        private static void Label(UIMenuConfirmationWindow Window, string Button, string Key)
        {
            try
            {
                Component Found = AccessTools.Field(typeof(UIMenuConfirmationWindow), Button)?.GetValue(Window) as Component;
                TMP_Text Text = Found?.GetComponentInChildren<TMP_Text>(true);
                if (Text == null)
                    return;
                Localize Translated = Text.GetComponent<Localize>();
                if (Translated != null)
                    Translated.enabled = false;
                Text.text = LocalizationManager.GetTranslation(Key);
            }
            catch (Exception e)
            {
                PrintLogger.Print(DebugLevel.WARNING_LEVEL, DebugComponent.UI_COMPONENT, $"Can't label {Button}: {e.Message}");
            }
        }

        private static IEnumerator Shoot(string Name)
        {
            yield return new WaitForSecondsRealtime(1.5f);
            if (ShotsDir == null)
                yield break;
            Directory.CreateDirectory(ShotsDir);
            ScreenCapture.CaptureScreenshot(Path.Combine(ShotsDir, $"version-{(Plugin.GlobalsInternal.IsServerCreator ? "host" : "client")}-{Name}.png"));
        }
    }
}

/* EOF */
