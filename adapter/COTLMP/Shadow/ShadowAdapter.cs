/*
 * PROJECT:     MultiCult (Cult of the Lamb Multiplayer Fork)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     M2 read-only observational shadow adapter (default OFF, fail-open)
 * COPYRIGHT:   Copyright 2026 MultiCult contributors (derived from MIT COTLMP)
 */

using System;
using System.Collections;
using System.Diagnostics;
using MultiCult.Bridge;
using UnityEngine;

namespace COTLMP.Shadow
{
    /// <summary>
    /// Thin Unity main-thread observational adapter for M2 shadow mode.
    /// Strictly read-only: never mutates native game state, Time.timeScale, input, or saves,
    /// never sends MCP2 gameplay packets, and fails open on missing DLL / ABI mismatch / error.
    /// </summary>
    internal static class ShadowAdapter
    {
        private static ShadowSessionRunner _runner;
        private static ShadowTelemetrySink _sink;
        private static Stopwatch _clock;
        private static Coroutine _pumpCoroutine;
        private static bool _disconnectSubscribed;
        private static bool _wasConnected;
        private static bool _hadPriorConnection;
        private static string _lastPlace;
        private static int _lastDay = -1;
        private static uint _lastClockBucket = uint.MaxValue;

        public static bool IsActive => _runner != null && _runner.IsActive;

        public static ShadowTelemetrySnapshot GetTelemetrySnapshot()
        {
            return _runner != null
                ? _runner.GetSnapshot()
                : new ShadowTelemetrySnapshot
                {
                    IsActive = false,
                    DisableReason = ShadowDisableReason.FeatureFlagOff
                };
        }

        public static void Initialize(bool enabled)
        {
            Shutdown();

            if (!enabled)
            {
                _runner = new ShadowSessionRunner(
                    enabled: false,
                    role: McRole.Host,
                    sessionId: 0ul,
                    localPeerId: 0u,
                    connectionIncarnation: 0u);
                return;
            }

            _clock = Stopwatch.StartNew();
            _wasConnected = false;
            _hadPriorConnection = false;
            _lastPlace = null;
            _lastDay = -1;
            _lastClockBucket = uint.MaxValue;

            ulong anonymizedSessionId = unchecked((ulong)Stopwatch.GetTimestamp()) | 1ul;
            _sink = new ShadowTelemetrySink(
                line => Plugin.Logger?.LogInfo(line),
                ShadowTelemetrySink.DefaultIntervalMs,
                ShadowTelemetrySink.DefaultMaxPeriodicEmissions);

            _runner = new ShadowSessionRunner(
                enabled: true,
                role: McRole.Host,
                sessionId: anonymizedSessionId,
                localPeerId: 1u,
                connectionIncarnation: 1u,
                factory: NativeShadowBackendFactory.Instance,
                logWarning: msg => Plugin.Logger?.LogWarning($"[MultiCult.Shadow] {msg}"));

            if (!_runner.IsActive)
            {
                _sink.EmitFinal(0ul, _runner.GetSnapshot(), "init_disabled");
                _sink = null;
                return;
            }

            if (!_disconnectSubscribed)
            {
                COTLMP.Network.Network.OnDisconnect += ObserveDisconnect;
                _disconnectSubscribed = true;
            }

            if (Plugin.MonoInstance != null)
                _pumpCoroutine = Plugin.MonoInstance.StartCoroutine(PumpLoop());

            Plugin.Logger?.LogInfo("[MultiCult.Shadow] Read-only shadow adapter initialized (fail-open, zero mutations).");
        }

        public static void Shutdown()
        {
            if (_disconnectSubscribed)
            {
                COTLMP.Network.Network.OnDisconnect -= ObserveDisconnect;
                _disconnectSubscribed = false;
            }

            if (_pumpCoroutine != null && Plugin.MonoInstance != null)
            {
                try { Plugin.MonoInstance.StopCoroutine(_pumpCoroutine); } catch { }
                _pumpCoroutine = null;
            }

            if (_runner != null)
            {
                if (_sink != null)
                {
                    ulong upMs = _clock != null ? (ulong)_clock.ElapsedMilliseconds : 0ul;
                    _sink.EmitFinal(upMs, _runner.GetSnapshot(), "shutdown");
                    _sink = null;
                }
                _runner.Dispose();
                _runner = null;
            }
            else
            {
                _sink = null;
            }

            _clock = null;
            _wasConnected = false;
            _hadPriorConnection = false;
            _lastPlace = null;
            _lastDay = -1;
            _lastClockBucket = uint.MaxValue;
        }

        public static void ObserveInboundLegacyRelay(uint fromPeerId, byte[] data)
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive || data == null || data.Length == 0)
                return;

            runner.EnqueueInboundLegacyRelay(fromPeerId, data, 0, data.Length);
        }

        public static void ObserveOutboundLegacyKind(byte legacyKind, int payloadLength)
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            runner.EnqueueUnknownLegacyEvent(legacyKind);
        }

        public static void ObserveLocalEnemyDamage(string enemyKey, float postHp)
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            try
            {
                int floor = GameManager.CurrentDungeonFloor;
                int rx = MMBiomeGeneration.BiomeGenerator.Instance?.CurrentRoom?.x ?? 0;
                int ry = MMBiomeGeneration.BiomeGenerator.Instance?.CurrentRoom?.y ?? 0;
                ulong entityHash = ShadowSessionRunner.HashFnv1a64(enemyKey ?? string.Empty);
                runner.EnqueueDamageObserved(
                    (uint)Math.Max(0, COTLMP.Game.CoopSync.CurrentRunId),
                    (ushort)Math.Max(0, floor),
                    (short)rx,
                    (short)ry,
                    entityHash,
                    0.0f,
                    postHp,
                    1);
            }
            catch
            {
                // Strictly observational.
            }
        }

                public static void ObserveLocalRecruit(byte step, int followerId)
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            ulong recruitHash = ShadowSessionRunner.HashFnv1a64($"recruit:{followerId}");
            uint elapsedMs = _clock != null ? (uint)Math.Min(uint.MaxValue, _clock.ElapsedMilliseconds) : 0u;
            // step 1 = Start (active=true), step 2 = Done (active=false)
            runner.EnqueueSceneObserved(recruitHash, step == 1, elapsedMs);
        }

        public static void ObserveSceneLifecycle(ShadowScenePhase phase, string sceneKey, uint peerId = 0u)
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            ulong sceneHash = ShadowSessionRunner.HashFnv1a64(sceneKey ?? string.Empty);
            runner.EnqueueSceneObserved(sceneHash, phase != ShadowScenePhase.Reset, _clock != null ? (uint)Math.Min(uint.MaxValue, _clock.ElapsedMilliseconds) : 0u);
        }

        public static void ObserveDisconnect()
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            _wasConnected = false;
            runner.EnqueueTransportLifecycle(ShadowTransportEventKind.Disconnected, 0u);
        }

        private static void ObserveTransportConnectedIfChanged()
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            bool connected = COTLMP.Network.Network.IsConnected;
            if (connected && !_wasConnected)
            {
                _wasConnected = true;
                runner.EnqueueTransportLifecycle(
                    _hadPriorConnection ? ShadowTransportEventKind.Rejoined : ShadowTransportEventKind.Connected,
                    1u);
                _hadPriorConnection = true;
            }
            else if (!connected && _wasConnected)
            {
                _wasConnected = false;
            }
        }

        private static void ObserveCultClockIfChanged()
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            try
            {
                int day = TimeManager.CurrentDay;
                uint timeMs = (uint)Math.Max(0, Math.Min(600000, (int)(TimeManager.CurrentDayProgress * 600000f)));
                uint bucket = timeMs / 1000u; // 1s granularity to avoid per-frame noise
                if (day == _lastDay && bucket == _lastClockBucket)
                    return;

                _lastDay = day;
                _lastClockBucket = bucket;
                runner.EnqueueClockObserved((uint)Math.Max(0, day), timeMs, 1);
            }
            catch
            {
                // Strictly observational.
            }
        }

        private static void ObserveCurrentRoomIfChanged()
        {
            ShadowSessionRunner runner = _runner;
            if (runner == null || !runner.IsActive)
                return;

            try
            {
                string place = COTLMP.Game.CoopSync.CurrentPlace();
                if (string.Equals(place, _lastPlace, StringComparison.Ordinal))
                    return;

                _lastPlace = place;
                int floor = GameManager.CurrentDungeonFloor;
                int rx = MMBiomeGeneration.BiomeGenerator.Instance?.CurrentRoom?.x ?? 0;
                int ry = MMBiomeGeneration.BiomeGenerator.Instance?.CurrentRoom?.y ?? 0;
                runner.EnqueueRoomObserved((uint)Math.Max(0, COTLMP.Game.CoopSync.CurrentRunId), (ushort)Math.Max(0, floor), (short)rx, (short)ry, 0, false, 0u);
            }
            catch
            {
                // Strictly observational.
            }
        }

        private static IEnumerator PumpLoop()
        {
            while (_runner != null && _runner.IsActive)
            {
                ObserveTransportConnectedIfChanged();
                ObserveCurrentRoomIfChanged();
                ObserveCultClockIfChanged();
                ulong nowMs = _clock != null ? (ulong)_clock.ElapsedMilliseconds : 0ul;
                _runner.StepFrame(nowMs);
                ShadowTelemetrySink sink = _sink;
                if (sink != null)
                {
                    ShadowTelemetrySnapshot snap = _runner.GetSnapshot();
                    if (_runner.IsActive)
                        sink.TryEmitPeriodic(nowMs, in snap);
                    else
                        sink.EmitFinal(nowMs, in snap, "disabled");
                }
                yield return null;
            }
            _pumpCoroutine = null;
        }
    }
}
