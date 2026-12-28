/*
 * PROJECT:     BUNICULT (Cult of the Lamb Multiplayer Fork)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Fail-closed mixed-build compatibility gate policy (P0 release blocker #1)
 * COPYRIGHT:   Copyright 2026 MultiCult contributors
 */

using System;

namespace COTLMP.Game
{
    /// <summary>
    /// Strict fail-closed compatibility gate between local and remote BUNICULT builds.
    /// Rejects null, empty, malformed, or mismatched numeric-dot version strings or
    /// build identities before host-save transfer or character hydration.
    /// </summary>
    public static class VersionGatePolicy
    {
        public static bool IsValidVersionToken(string version)
        {
            if (string.IsNullOrWhiteSpace(version))
                return false;
            string s = version.Trim();
            if (s.Length != version.Length || s.Length > 32)
                return false;

            int dots = 0;
            bool needDigit = true;
            for (int i = 0; i < s.Length; ++i)
            {
                char c = s[i];
                if (c >= '0' && c <= '9')
                {
                    needDigit = false;
                }
                else if (c == '.')
                {
                    if (needDigit)
                        return false;
                    ++dots;
                    needDigit = true;
                }
                else
                {
                    return false;
                }
            }
            return !needDigit && dots >= 1 && dots <= 3;
        }

        public static bool IsValidBuildIdentity(string buildIdentity)
        {
            if (string.IsNullOrEmpty(buildIdentity) || buildIdentity.Length > 32)
                return false;
            for (int i = 0; i < buildIdentity.Length; ++i)
            {
                char c = buildIdentity[i];
                bool ok = (c >= '0' && c <= '9') ||
                          (c >= 'A' && c <= 'Z') ||
                          (c >= 'a' && c <= 'z') ||
                          c == '.' || c == '_' || c == '-';
                if (!ok)
                    return false;
            }
            return true;
        }

        public static bool AreCompatible(string localVersion, string remoteVersion)
        {
            if (!IsValidVersionToken(localVersion) || !IsValidVersionToken(remoteVersion))
                return false;
            return string.Equals(localVersion, remoteVersion, StringComparison.Ordinal);
        }

        public static bool AreCompatible(
            string localVersion,
            string localBuildIdentity,
            string remoteVersion,
            string remoteBuildIdentity)
        {
            if (!AreCompatible(localVersion, remoteVersion))
                return false;
            if (!IsValidBuildIdentity(localBuildIdentity) || !IsValidBuildIdentity(remoteBuildIdentity))
                return false;
            return string.Equals(localBuildIdentity, remoteBuildIdentity, StringComparison.Ordinal);
        }

        /// <summary>
        /// Authoritative gate at HostSave.SendSave entry (covers both immediate and deferred lobby sends).
        /// </summary>
        public static bool ShouldSendHostSave(
            int capturedEpoch,
            int currentEpoch,
            long expectedPartnerEpoch,
            long currentPartnerEpoch,
            bool inSession,
            bool isServerCreator,
            bool gameUp,
            bool hasDataManager,
            bool versionCompatible,
            uint requestedFrom,
            uint activeTarget,
            uint currentPartnerPeerId)
        {
            if (capturedEpoch != currentEpoch)
                return false;
            if (expectedPartnerEpoch <= 0 || expectedPartnerEpoch != currentPartnerEpoch)
                return false;
            if (!inSession || !isServerCreator || !gameUp || !hasDataManager || !versionCompatible)
                return false;
            if (requestedFrom == 0 || requestedFrom != activeTarget || requestedFrom != currentPartnerPeerId)
                return false;
            return true;
        }

        /// <summary>
        /// Prevents duplicate deferred lobby send coroutines for the same peer while allowing
        /// a fresh epoch if a different peer replaces the pending target.
        /// </summary>
        public static bool ShouldScheduleDeferredSave(bool alreadyDeferred, uint currentTarget, uint requestedFrom)
        {
            if (requestedFrom == 0)
                return false;
            if (alreadyDeferred && currentTarget == requestedFrom)
                return false;
            return true;
        }
    }
}