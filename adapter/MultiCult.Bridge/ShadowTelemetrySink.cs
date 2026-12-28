// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// Bounded, rate-limited, zero-PII aggregate telemetry sink for M2 shadow mode (MC-005 / MC-007).
// Pure net472, zero Unity/BepInEx/Steam dependencies.

using System;
using System.Globalization;

namespace MultiCult.Bridge
{
    /// <summary>
    /// Rate-limited, bounded aggregate telemetry sink.
    /// Emits concise single-line numeric summaries at most once per configured interval (5-60s, default 10s),
    /// capped per session, plus at most once on clean shutdown or fail-open disable.
    /// Never accepts or logs player names, Steam IDs, lobby IDs, chat, raw packets, or save paths.
    /// </summary>
    public sealed class ShadowTelemetrySink
    {
        public const ulong DefaultIntervalMs = 10_000ul;
        public const ulong MinIntervalMs = 5_000ul;
        public const ulong MaxIntervalMs = 60_000ul;
        public const int DefaultMaxPeriodicEmissions = 720; // 2 hours at 10s interval
        public const int MaxLineLength = 320;

        private readonly Action<string> _emitLine;
        private readonly ulong _intervalMs;
        private readonly int _maxPeriodicEmissions;

        private ulong _lastPeriodicEmitMs;
        private bool _hasPeriodicEmit;
        private int _periodicEmissions;
        private bool _finalEmitted;

        public ShadowTelemetrySink(
            Action<string> emitLine,
            ulong intervalMs = DefaultIntervalMs,
            int maxPeriodicEmissions = DefaultMaxPeriodicEmissions)
        {
            _emitLine = emitLine;
            _intervalMs = ClampInterval(intervalMs);
            _maxPeriodicEmissions = maxPeriodicEmissions < 1
                ? 1
                : (maxPeriodicEmissions > 10_000 ? 10_000 : maxPeriodicEmissions);
        }

        public ulong IntervalMs => _intervalMs;
        public int PeriodicEmissions => _periodicEmissions;
        public bool FinalEmitted => _finalEmitted;
        public int TotalEmissions => _periodicEmissions + (_finalEmitted ? 1 : 0);

        public static ulong ClampInterval(ulong intervalMs)
        {
            if (intervalMs < MinIntervalMs) return MinIntervalMs;
            if (intervalMs > MaxIntervalMs) return MaxIntervalMs;
            return intervalMs;
        }

        /// <summary>
        /// Emits a periodic summary if at least IntervalMs have elapsed and the session cap is not reached.
        /// First periodic emission occurs once nowMs >= IntervalMs.
        /// </summary>
        public bool TryEmitPeriodic(ulong nowMs, in ShadowTelemetrySnapshot snapshot)
        {
            if (_finalEmitted || _periodicEmissions >= _maxPeriodicEmissions)
                return false;

            if (!_hasPeriodicEmit)
            {
                if (nowMs < _intervalMs)
                    return false;
            }
            else
            {
                if (nowMs < _lastPeriodicEmitMs || (nowMs - _lastPeriodicEmitMs) < _intervalMs)
                    return false;
            }

            _hasPeriodicEmit = true;
            _lastPeriodicEmitMs = nowMs;
            _periodicEmissions++;
            EmitSafe(FormatSummaryLine(in snapshot, "periodic", nowMs));
            return true;
        }

        /// <summary>
        /// Emits the final summary at most once per sink instance (clean shutdown or fail-open disable).
        /// </summary>
        public bool EmitFinal(ulong nowMs, in ShadowTelemetrySnapshot snapshot, string trigger = "shutdown")
        {
            if (_finalEmitted)
                return false;

            _finalEmitted = true;
            string safeTrigger = SanitizeTrigger(trigger);
            EmitSafe(FormatSummaryLine(in snapshot, safeTrigger, nowMs));
            return true;
        }

        public static string FormatSummaryLine(in ShadowTelemetrySnapshot s, string trigger, ulong uptimeMs)
        {
            string safeTrigger = SanitizeTrigger(trigger);
            double avgStepUs = s.FramesStepped > 0 ? (double)s.TotalStepUs / s.FramesStepped : 0.0;
            double avgDrainUs = s.FramesStepped > 0 ? (double)s.TotalDrainUs / s.FramesStepped : 0.0;

            string line = string.Format(
                CultureInfo.InvariantCulture,
                "[MultiCult.Shadow.Telemetry] trig={0} up_ms={1} act={2} rsn={3} frm={4} q_hwm={5}/{6}B obs={7} leg={8}(sup={9},unk={10}) mal_in={11} diff={12}(id={13},spw={14},dmg={15},own={16},scn={17},clk={18},mal={19}) drop={20}/{21}/{22}/{23}/{24} stp_us={25}/{26}/{27:F1} drn_us={28}/{29}/{30:F1} forb={31}",
                safeTrigger,
                uptimeMs,
                s.IsActive ? 1 : 0,
                s.DisableReason,
                s.FramesStepped,
                s.QueueHighWaterRecords,
                s.QueueHighWaterBytes,
                s.ObservationsQueued,
                s.LegacyInboundQueued,
                s.LegacySupportedCount,
                s.LegacyUnknownCount,
                s.LegacyMalformedCount,
                s.TelemetryDiffRecords,
                s.DiffUnknownIdentity,
                s.DiffMissingSpawn,
                s.DiffDamageMismatch,
                s.DiffOwnerDivergence,
                s.DiffSceneMismatchOrStall,
                s.DiffClockDivergence,
                s.DiffMalformedOrStale,
                s.LocalDroppedRecords,
                s.LastStats.DropsQueueFull,
                s.LastStats.DropsDecode,
                (s.LastStats.DropsStaleEpoch + s.LastStats.DropsFutureEpoch + s.LastStats.DropsDuplicate),
                s.LastStats.DropsVersion + s.LastStats.DropsAuth,
                s.LastStepUs,
                s.MaxStepUs,
                avgStepUs,
                s.LastDrainUs,
                s.MaxDrainUs,
                avgDrainUs,
                s.ForbiddenOutputCount);

            if (line.Length > MaxLineLength)
                line = line.Substring(0, MaxLineLength);
            return line;
        }

        private static string SanitizeTrigger(string trigger)
        {
            switch (trigger)
            {
                case "periodic":
                case "shutdown":
                case "disabled":
                case "init_disabled":
                    return trigger;
                default:
                    return "final";
            }
        }

        private void EmitSafe(string line)
        {
            try
            {
                _emitLine?.Invoke(line);
            }
            catch
            {
                // Telemetry emission must never throw into game loop.
            }
        }
    }
}