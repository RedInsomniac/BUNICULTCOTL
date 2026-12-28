/*
 * PROJECT:     BUNICULT (Cult of the Lamb Multiplayer Fork)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Epoch-scoped, reason-specific downed-death lifecycle policy (P0 release blocker #2)
 * COPYRIGHT:   Copyright 2026 MultiCult contributors
 */

using System;

namespace COTLMP.Game
{
    public enum CoopDeathReason
    {
        PartnerDownOrDead = 0,
        SessionEnded = 1,
        PartnerAbsent = 2,
        PartnerOutOfRun = 3
    }

    public readonly struct CoopDeathAttempt
    {
        public readonly int Epoch;
        public readonly CoopDeathReason Reason;
        public readonly string Place;

        public CoopDeathAttempt(int epoch, CoopDeathReason reason, string place)
        {
            Epoch = epoch;
            Reason = reason;
            Place = place ?? string.Empty;
        }
    }

    /// <summary>
    /// Pure decision rules for CoopLife's two-stage DieForReal coroutine so disconnects,
    /// absent/out-of-run living partners, mid-window revives, resets, and rejoin epochs
    /// never softlock or fire stale/duplicate game-overs.
    /// </summary>
    public static class CoopLifePolicy
    {
        private static bool IsReasonStillEligible(
            CoopDeathReason reason,
            bool inSession,
            bool partnerIsAlive,
            bool hostAlone,
            bool partnerOutOfRun)
        {
            return reason switch
            {
                CoopDeathReason.SessionEnded => !inSession || !partnerIsAlive || hostAlone || partnerOutOfRun,
                CoopDeathReason.PartnerAbsent => !inSession || hostAlone || !partnerIsAlive,
                CoopDeathReason.PartnerOutOfRun => !inSession || partnerOutOfRun || !partnerIsAlive,
                _ => !inSession || !partnerIsAlive
            };
        }

        public static bool ShouldProceedAfterFirstWait(
            CoopDeathAttempt attempt,
            int currentEpoch,
            bool mineIsDown,
            bool playerIsKnockedOut,
            bool inSession,
            bool partnerIsAlive,
            bool hostAlone,
            bool partnerOutOfRun,
            string currentPlace)
        {
            if (attempt.Epoch != currentEpoch)
                return false;
            if (!mineIsDown || !playerIsKnockedOut)
                return false;
            if (!string.IsNullOrEmpty(attempt.Place) &&
                !string.Equals(attempt.Place, currentPlace ?? string.Empty, StringComparison.Ordinal))
                return false;

            return IsReasonStillEligible(attempt.Reason, inSession, partnerIsAlive, hostAlone, partnerOutOfRun);
        }

        public static bool ShouldProceedFallback(
            CoopDeathAttempt attempt,
            int currentEpoch,
            bool mineIsDead,
            bool mineIsAlive,
            bool playerStillValid,
            bool samePlayerInstance,
            bool inSession,
            bool partnerIsAlive,
            bool hostAlone,
            bool partnerOutOfRun,
            string currentPlace)
        {
            if (attempt.Epoch != currentEpoch)
                return false;
            if (mineIsDead || mineIsAlive || !playerStillValid || !samePlayerInstance)
                return false;
            if (!string.IsNullOrEmpty(attempt.Place) &&
                !string.Equals(attempt.Place, currentPlace ?? string.Empty, StringComparison.Ordinal))
                return false;
            return IsReasonStillEligible(attempt.Reason, inSession, partnerIsAlive, hostAlone, partnerOutOfRun);
        }

        public static bool ShouldClearDying(CoopDeathAttempt attempt, int currentEpoch) =>
            attempt.Epoch == currentEpoch;
    }
}