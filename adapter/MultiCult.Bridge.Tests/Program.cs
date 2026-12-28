// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// Offline L0 ABI layout, batch-framing, M2 shadow invariants, and standalone C# <-> Rust P/Invoke smoke harness (x64 net472).

using System;
using System.Runtime.InteropServices;
using System.Collections.Generic;
using System.Threading;
using MultiCult.Bridge;

namespace MultiCult.Bridge.Tests
{
    internal static class Program
    {
        private static int _passed;
        private static int _failed;

        private static int Main(string[] args)
        {
            bool runFfi = args.Length > 0 && string.Equals(args[0], "--ffi", StringComparison.OrdinalIgnoreCase);

            Check("x64_process", IntPtr.Size == 8, $"Expected 64-bit process, got IntPtr.Size={IntPtr.Size}");
            TestAbiLayouts();
            TestBatchFraming();
            TestShadowFailOpenAndInvariants();
            TestTelemetrySinkStandalone();
            CultReconcileArbiterTests.Run(Check);
            MapPathArbiterTests.Run(Check);

            if (runFfi)
            {
                TestFfiRoundTrip();
                TestFfiShadowLiveReplay();
            }
            else
            {
                Console.WriteLine("[SKIP] Live multicult_ffi.dll P/Invoke smoke test (pass --ffi once 80-byte McStepStats cdylib is built).");
            }

            Console.WriteLine($"SUMMARY: {_passed} passed, {_failed} failed");
            return _failed == 0 ? 0 : 1;
        }

        private static void TestAbiLayouts()
        {
            int cfgSize = Marshal.SizeOf<McConfig>();
            int statsSize = Marshal.SizeOf<McStepStats>();
            int sessionIdOff = (int)Marshal.OffsetOf<McConfig>(nameof(McConfig.SessionId));
            int flagsOff = (int)Marshal.OffsetOf<McConfig>(nameof(McConfig.Flags));
            int dropsVerOff = (int)Marshal.OffsetOf<McStepStats>(nameof(McStepStats.DropsVersion));
            int dropsAuthOff = (int)Marshal.OffsetOf<McStepStats>(nameof(McStepStats.DropsAuth));
            int causalityOff = (int)Marshal.OffsetOf<McStepStats>(nameof(McStepStats.LastCausalityId));

            Check("McConfig_size_88", cfgSize == 88, $"Expected 88, got {cfgSize}");
            Check("McConfig_SessionId_offset_16", sessionIdOff == 16, $"Expected 16, got {sessionIdOff}");
            Check("McConfig_Flags_offset_80", flagsOff == 80, $"Expected 80, got {flagsOff}");
            Check("McStepStats_size_80", statsSize == 80, $"Expected 80, got {statsSize}");
            Check("McStepStats_DropsVersion_offset_28", dropsVerOff == 28, $"Expected 28, got {dropsVerOff}");
            Check("McStepStats_DropsAuth_offset_32", dropsAuthOff == 32, $"Expected 32, got {dropsAuthOff}");
            Check("McStepStats_LastCausalityId_offset_72", causalityOff == 72, $"Expected 72, got {causalityOff}");
        }

        private static void TestBatchFraming()
        {
            byte[] buf = new byte[256];
            var writer = new BatchWriter(buf, maxBytes: 64, maxRecords: 2);
            byte[] p1 = new byte[] { 0x4D, 0x43, 0x50, 0x32 };
            byte[] p2 = new byte[] { 0x01, 0x02, 0x03 };

            Check("batch_write_1", writer.TryWriteRecord(McRecordKind.InboundTransport, 0x0001, p1, 0, p1.Length), "write 1 failed");
            Check("batch_write_2", writer.TryWriteRecord(McRecordKind.LocalAdapterEvent, 0x0002, p2, 0, p2.Length), "write 2 failed");
            Check("batch_reject_record_cap", !writer.TryWriteRecord(McRecordKind.TransportLifecycle, 0, p2, 0, p2.Length), "exceeded maxRecords should fail");

            Check("batch_reader_create", BatchReader.TryCreate(buf, writer.Length, 2, out var reader), "reader create failed");
            Check("batch_reader_count", reader.RecordCount == 2, $"expected 2, got {reader.RecordCount}");
            Check("batch_read_1", reader.TryReadNext(out var r1) && r1.Kind == McRecordKind.InboundTransport && r1.Length == 4 && r1.Buffer[r1.Offset] == 0x4D, "read 1 mismatch");
            Check("batch_read_2", reader.TryReadNext(out var r2) && r2.Kind == McRecordKind.LocalAdapterEvent && r2.Length == 3 && r2.Buffer[r2.Offset + 2] == 0x03, "read 2 mismatch");
            Check("batch_read_eof", !reader.TryReadNext(out _), "expected EOF");

            byte[] bad = new byte[] { 1, 0, 0, 0, 1, 0, 0, 0, 99, 0, 0, 0, 0xAA };
            Check("batch_reject_truncated", BatchReader.TryCreate(bad, bad.Length, 4, out var badReader) && !badReader.TryReadNext(out _), "truncated record should fail");
        }

        private sealed class ThrowingFactory : IShadowBackendFactory
        {
            private readonly Func<McStatus> _fn;
            public int Calls;
            public ThrowingFactory(Func<McStatus> fn) => _fn = fn;
            public McStatus Create(in McConfig config, out IShadowBackend backend)
            {
                Calls++;
                backend = null;
                return _fn();
            }
        }

        private sealed class MockShadowBackend : IShadowBackend
        {
            private readonly byte[] _outBuf = new byte[512];
            private readonly McRecordKind? _emitKind;
            public bool Disposed;

            public MockShadowBackend(McRecordKind? emitKind) => _emitKind = emitKind;
            public byte[] OutputBuffer => _outBuf;

            public McStatus Step(ulong nowMs, byte[] inBuf, int inLen, out int outLen, out McStepStats stats)
            {
                stats = default;
                var w = new BatchWriter(_outBuf, (uint)_outBuf.Length, 8u);
                if (_emitKind.HasValue)
                {
                    byte[] payload = new byte[] { 1, 2, 3, 4 };
                    w.TryWriteRecord(_emitKind.Value, 0, payload, 0, payload.Length);
                    stats.OutputsEmitted = 1;
                }
                outLen = w.Length;
                return McStatus.Ok;
            }

            public void Dispose() => Disposed = true;
        }

        private sealed class MockFactory : IShadowBackendFactory
        {
            private readonly MockShadowBackend _backend;
            public MockFactory(MockShadowBackend backend) => _backend = backend;
            public McStatus Create(in McConfig config, out IShadowBackend backend)
            {
                backend = _backend;
                return McStatus.Ok;
            }
        }

        private static void TestShadowFailOpenAndInvariants()
        {
            // 1. Default OFF never invokes factory or loads DLL
            var offFactory = new ThrowingFactory(() => throw new InvalidOperationException("Must not be called"));
            using (var offRunner = new ShadowSessionRunner(false, McRole.Host, 1ul, 1u, 1u, offFactory))
            {
                Check("shadow_default_off_never_loads_dll",
                    !offRunner.IsActive && offRunner.DisableReason == ShadowDisableReason.FeatureFlagOff && offFactory.Calls == 0,
                    $"IsActive={offRunner.IsActive}, reason={offRunner.DisableReason}, calls={offFactory.Calls}");
            }

            // 2. Missing DLL fails open cleanly
            var missingFactory = new ThrowingFactory(() => throw new DllNotFoundException("multicult_ffi.dll"));
            using (var missingRunner = new ShadowSessionRunner(true, McRole.Host, 1ul, 1u, 1u, missingFactory))
            {
                Check("shadow_missing_dll_fails_open",
                    !missingRunner.IsActive && missingRunner.DisableReason == ShadowDisableReason.MissingNativeLibrary,
                    $"IsActive={missingRunner.IsActive}, reason={missingRunner.DisableReason}");
            }

            // 3. ABI mismatch fails open cleanly
            var abiFactory = new ThrowingFactory(() => McStatus.ErrAbiMismatch);
            using (var abiRunner = new ShadowSessionRunner(true, McRole.Host, 1ul, 1u, 1u, abiFactory))
            {
                Check("shadow_abi_mismatch_fails_open",
                    !abiRunner.IsActive && abiRunner.DisableReason == ShadowDisableReason.AbiMismatch,
                    $"IsActive={abiRunner.IsActive}, reason={abiRunner.DisableReason}");
            }

            // 4. Hard refusal of GameMutation (0x1002) in shadow mode
            var mutBackend = new MockShadowBackend(McRecordKind.GameMutation);
            using (var mutRunner = new ShadowSessionRunner(true, McRole.Host, 1ul, 1u, 1u, new MockFactory(mutBackend)))
            {
                bool ok = mutRunner.StepFrame(1000ul);
                var snap = mutRunner.GetSnapshot();
                Check("shadow_refuses_game_mutation",
                    !ok && !snap.IsActive && snap.DisableReason == ShadowDisableReason.ForbiddenShadowOutput && snap.ForbiddenOutputCount == 1 && mutBackend.Disposed,
                    $"ok={ok}, active={snap.IsActive}, reason={snap.DisableReason}, forbidden={snap.ForbiddenOutputCount}");
            }

            // 5. Hard refusal of OutboundTransport (0x1001) in shadow mode
            var netBackend = new MockShadowBackend(McRecordKind.OutboundTransport);
            using (var netRunner = new ShadowSessionRunner(true, McRole.Host, 1ul, 1u, 1u, new MockFactory(netBackend)))
            {
                bool ok = netRunner.StepFrame(1000ul);
                var snap = netRunner.GetSnapshot();
                Check("shadow_refuses_outbound_transport",
                    !ok && !snap.IsActive && snap.DisableReason == ShadowDisableReason.ForbiddenShadowOutput && snap.ForbiddenOutputCount == 1 && netBackend.Disposed,
                    $"ok={ok}, active={snap.IsActive}, reason={snap.DisableReason}, forbidden={snap.ForbiddenOutputCount}");
            }

            // 6. Accepts TelemetryShadowDiff (0x1003) and stays active
            var diffBackend = new MockShadowBackend(McRecordKind.TelemetryShadowDiff);
            using (var diffRunner = new ShadowSessionRunner(true, McRole.Host, 1ul, 1u, 1u, new MockFactory(diffBackend)))
            {
                bool ok = diffRunner.StepFrame(1000ul);
                var snap = diffRunner.GetSnapshot();
                Check("shadow_accepts_telemetry_diff_only",
                    ok && snap.IsActive && snap.TelemetryDiffRecords == 1 && snap.ForbiddenOutputCount == 0,
                    $"ok={ok}, active={snap.IsActive}, diffs={snap.TelemetryDiffRecords}, forbidden={snap.ForbiddenOutputCount}");
            }

            // 7. Bounded queue drops excess records cleanly instead of growing unboundedly
            var capBackend = new MockShadowBackend(null);
            using (var capRunner = new ShadowSessionRunner(true, McRole.Host, 1ul, 1u, 1u, new MockFactory(capBackend)))
            {
                int accepted = 0;
                for (int i = 0; i < (int)McAbi.DefaultBatchRecords + 10; i++)
                {
                    if (capRunner.EnqueueUnknownLegacyEvent(1))
                        accepted++;
                }
                var snap = capRunner.GetSnapshot();
                Check("shadow_bounded_queue_drops_excess",
                    accepted == (int)McAbi.DefaultBatchRecords && snap.LocalDroppedRecords == 10,
                    $"accepted={accepted}, dropped={snap.LocalDroppedRecords}");
            }
        }

        private static void TestFfiRoundTrip()
        {
            var cfg = McConfig.CreateDefault(McRole.Host, McSessionMode.Shadow, 42ul, 1u, 1u);
            var createStatus = MultiCultSessionHandle.Create(in cfg, out var session);
            Check("ffi_create_ok", createStatus == McStatus.Ok && session != null, $"create returned {createStatus}");
            if (session == null) return;

            byte[] inBuf = new byte[128];
            var writer = new BatchWriter(inBuf, 128, 8);
            var stepStatus = session.Step(1000ul, inBuf, writer.Length, out int outLen, out var stats);
            Check("ffi_empty_step_ok", stepStatus == McStatus.Ok && outLen >= 4, $"step returned {stepStatus}, outLen={outLen}");

            McStatus wrongThreadStatus = McStatus.Ok;
            var t = new Thread(() =>
            {
                wrongThreadStatus = session.Step(1016ul, inBuf, writer.Length, out _, out _);
            });
            t.Start();
            t.Join();
            Check("ffi_wrong_thread_rejected", wrongThreadStatus == McStatus.ErrWrongThread, $"expected ErrWrongThread, got {wrongThreadStatus}");

            session.Dispose();
            session.Dispose();
            var afterDispose = session.Step(1032ul, inBuf, writer.Length, out _, out _);
            Check("ffi_after_dispose_invalid", afterDispose == McStatus.ErrInvalidHandle, $"expected ErrInvalidHandle, got {afterDispose}");
        }

        private static void TestFfiShadowLiveReplay()
        {
            using (var runner = new ShadowSessionRunner(true, McRole.Host, 99ul, 1u, 1u, NativeShadowBackendFactory.Instance))
            {
                Check("ffi_shadow_runner_active", runner.IsActive, $"reason={runner.DisableReason}");
                if (!runner.IsActive) return;

                // Send aligned obs_tag 1..6 records into the live Rust multicult_ffi.dll in Shadow mode:
                // - RoomObserved (unknown room_gen -> has_gen=false)
                // - ActorObserved (identity_known=false -> triggers UNKNOWN_IDENTITY 0x0001 diff)
                // - DamageObserved (missing actor -> triggers MISSING_ACTOR / DAMAGE diff)
                // - SceneObserved (active=true, elapsed=35000ms)
                // - ClockObserved (guest peer 2 -> triggers CLOCK_DIVERGENCE diff)
                // - UnknownLegacyEvent (legacy_kind=42 -> triggers UNKNOWN_LEGACY diff)
                bool q1 = runner.EnqueueRoomObserved(7u, 1, 2, -1, 1, false, 0u);
                bool q2 = runner.EnqueueActorObserved(7u, 1, 2, -1, 1001ul, 50.0f, true, false);
                bool q3 = runner.EnqueueDamageObserved(7u, 1, 2, -1, 9999ul, 10.0f, 40.0f, 2);
                bool q4 = runner.EnqueueSceneObserved(0xCAFEBABEul, true, 35000u);
                bool q5 = runner.EnqueueClockObserved(3u, 12000u, 2);
                bool q6 = runner.EnqueueUnknownLegacyEvent(42);

                bool s1 = runner.StepFrame(1000ul);
                bool s2 = runner.StepFrame(1016ul);
                bool s3 = runner.StepFrame(1032ul);

                var snap = runner.GetSnapshot();
                Check("ffi_shadow_live_replay_zero_side_effects",
                    q1 && q2 && q3 && q4 && q5 && q6 && s1 && s2 && s3 && snap.IsActive && snap.FramesStepped == 3 && snap.ForbiddenOutputCount == 0 && snap.QueueHighWaterRecords >= 6,
                    $"active={snap.IsActive}, frames={snap.FramesStepped}, forbidden={snap.ForbiddenOutputCount}, hwm={snap.QueueHighWaterRecords}, reason={snap.DisableReason}");
                Check("ffi_shadow_live_emits_telemetry_diffs",
                    snap.TelemetryDiffRecords >= 2 && snap.LastDiffKind != 0 && snap.LastDiffCausalityId != 0,
                    $"diffs={snap.TelemetryDiffRecords}, lastKind=0x{snap.LastDiffKind:X4}, lastCausality={snap.LastDiffCausalityId}");
            }

            // Live C# -> Rust raw legacy v0.9.4 0x0001 (InboundTransport) relay ingestion test against DC12B246+ DLL
            using (var legacyRunner = new ShadowSessionRunner(
                enabled: true,
                role: McRole.Host,
                sessionId: 0x0000123400005679ul,
                localPeerId: 1u,
                connectionIncarnation: 2u,
                factory: NativeShadowBackendFactory.Instance))
            {
                // Raw CoopSync.Kind.Place (3): [kind=3][7-bit len=19]["Dungeon1#1.1.0@2,-1"]
                byte[] placeStr = System.Text.Encoding.UTF8.GetBytes("Dungeon1#1.1.0@2,-1");
                byte[] placePayload = new byte[2 + placeStr.Length];
                placePayload[0] = 3;
                placePayload[1] = (byte)placeStr.Length;
                Buffer.BlockCopy(placeStr, 0, placePayload, 2, placeStr.Length);

                // Raw CoopSync.Kind.Hello (17): [kind=17][u8=1]
                byte[] helloPayload = new byte[] { 17, 1 };

                // Raw CoopSync.Kind.CultTime (28, currently unsupported -> non-fatal Unsupported diff)
                byte[] cultTimePayload = new byte[] { 28, 1, 0, 0, 0 };

                bool lq1 = legacyRunner.EnqueueInboundLegacyRelay(2u, helloPayload, 0, helloPayload.Length);
                bool lq2 = legacyRunner.EnqueueInboundLegacyRelay(2u, placePayload, 0, placePayload.Length);
                bool lq3 = legacyRunner.EnqueueInboundLegacyRelay(2u, cultTimePayload, 0, cultTimePayload.Length);
                bool ls1 = legacyRunner.StepFrame(2000ul);
                var lsnap = legacyRunner.GetSnapshot();
                Check("ffi_shadow_live_raw_legacy_v094_relay_diffs",
                    lq1 && lq2 && lq3 && ls1 && lsnap.IsActive && lsnap.ForbiddenOutputCount == 0 && lsnap.TelemetryDiffRecords >= 1 && lsnap.LastDiffKind != 0,
                    $"active={lsnap.IsActive}, diffs={lsnap.TelemetryDiffRecords}, lastKind=0x{lsnap.LastDiffKind:X4}, forbidden={lsnap.ForbiddenOutputCount}");

                // Standalone L0 C# <-> Rust cross-boundary cost measurement (N = 1000 frames each)
                const int N = 1000;
                double[] noopUs = new double[N];
                double[] shadowUs = new double[N];
                double ticksToUs = 1_000_000.0 / System.Diagnostics.Stopwatch.Frequency;

                for (int i = 0; i < N; i++)
                {
                    long t0 = System.Diagnostics.Stopwatch.GetTimestamp();
                    legacyRunner.StepFrame(3000ul + (ulong)i);
                    noopUs[i] = (System.Diagnostics.Stopwatch.GetTimestamp() - t0) * ticksToUs;
                }

                for (int i = 0; i < N; i++)
                {
                    legacyRunner.EnqueueInboundLegacyRelay(2u, placePayload, 0, placePayload.Length);
                    legacyRunner.EnqueueActorObserved(7u, 1, 2, -1, 1001ul, 40.0f, true, false);
                    legacyRunner.EnqueueDamageObserved(7u, 1, 2, -1, 1001ul, 5.0f, 35.0f, 2);
                    long t0 = System.Diagnostics.Stopwatch.GetTimestamp();
                    legacyRunner.StepFrame(5000ul + (ulong)i);
                    shadowUs[i] = (System.Diagnostics.Stopwatch.GetTimestamp() - t0) * ticksToUs;
                }

                Array.Sort(noopUs);
                Array.Sort(shadowUs);
                var bsnap = legacyRunner.GetSnapshot();
                Console.WriteLine($"[BENCH] csharp_ffi_noop (N={N}): p50={noopUs[500]:F3} us, p95={noopUs[950]:F3} us, p99={noopUs[990]:F3} us, max={noopUs[N - 1]:F3} us");
                Console.WriteLine($"[BENCH] csharp_ffi_shadow_3x (N={N}): p50={shadowUs[500]:F3} us, p95={shadowUs[950]:F3} us, p99={shadowUs[990]:F3} us, max={shadowUs[N - 1]:F3} us | q_hwm_rec={bsnap.QueueHighWaterRecords}, q_hwm_B={bsnap.QueueHighWaterBytes}, diffs={bsnap.TelemetryDiffRecords}, forbidden={bsnap.ForbiddenOutputCount}");
                Check("ffi_shadow_bench_zero_forbidden", bsnap.IsActive && bsnap.ForbiddenOutputCount == 0 && bsnap.FramesStepped >= (ulong)(2 * N + 1),
                    $"active={bsnap.IsActive}, frames={bsnap.FramesStepped}, forbidden={bsnap.ForbiddenOutputCount}");
            }

            // Live Slice 2 aggregate telemetry + sink overhead benchmark (N = 1000 frames)
            using (var sinkRunner = new ShadowSessionRunner(
                enabled: true,
                role: McRole.Host,
                sessionId: 0x0000123400009999ul,
                localPeerId: 1u,
                connectionIncarnation: 3u,
                factory: NativeShadowBackendFactory.Instance))
            {
                var sinkLines = new List<string>();
                var sink = new ShadowTelemetrySink(line => sinkLines.Add(line), ShadowTelemetrySink.DefaultIntervalMs, 10);

                // Supported Slice 2 kinds: CultTime(28) malformed, Dialog(10), Recruit(43), plus unknown kind 99 and empty malformed
                byte[] badCultTime = new byte[] { 28, 1 };
                byte[] dialogPayload = new byte[] { 10, 1 };
                byte[] recruitPayload = new byte[] { 43, 1, 7, 0, 0, 0 };
                byte[] unknownPayload = new byte[] { 99, 1, 2 };
                byte[] emptyPayload = new byte[0];

                sinkRunner.EnqueueInboundLegacyRelay(2u, badCultTime, 0, badCultTime.Length);
                sinkRunner.EnqueueInboundLegacyRelay(2u, dialogPayload, 0, dialogPayload.Length);
                sinkRunner.EnqueueInboundLegacyRelay(2u, recruitPayload, 0, recruitPayload.Length);
                sinkRunner.EnqueueInboundLegacyRelay(2u, unknownPayload, 0, unknownPayload.Length);
                bool emptyRejected = !sinkRunner.EnqueueInboundLegacyRelay(2u, emptyPayload, 0, 0);
                sinkRunner.EnqueueClockObserved(1u, 1000u, 1);
                sinkRunner.EnqueueUnknownLegacyEvent(77);

                bool stepOk = sinkRunner.StepFrame(10_000ul);
                var snap = sinkRunner.GetSnapshot();
                bool periodicOk = sink.TryEmitPeriodic(10_000ul, in snap);

                Check("ffi_shadow_live_slice2_aggregate_counts",
                    stepOk && emptyRejected && periodicOk &&
                    snap.IsActive &&
                    snap.ObservationsQueued == 2 &&
                    snap.LegacyInboundQueued == 4 &&
                    snap.LegacySupportedCount == 3 &&
                    snap.LegacyUnknownCount == 1 &&
                    snap.LegacySupportedCount + snap.LegacyUnknownCount == snap.LegacyInboundQueued && snap.LegacyMalformedCount == 1 && snap.DiffMalformedOrStale >= 1 &&
                    snap.TelemetryDiffRecords >= 1 &&
                    snap.ForbiddenOutputCount == 0,
                    $"obs={snap.ObservationsQueued}, leg={snap.LegacyInboundQueued}, sup={snap.LegacySupportedCount}, unk={snap.LegacyUnknownCount}, mal={snap.LegacyMalformedCount}, diffs={snap.TelemetryDiffRecords}");

                const int N2 = 1000;
                double[] sinkBenchUs = new double[N2];
                double ticksToUs2 = 1_000_000.0 / System.Diagnostics.Stopwatch.Frequency;
                for (int i = 0; i < N2; i++)
                {
                    ulong tMs = 10_000ul + (ulong)(i * 16); // ~60 FPS -> ~16s total -> 1 extra periodic emit
                    sinkRunner.EnqueueInboundLegacyRelay(2u, dialogPayload, 0, dialogPayload.Length);
                    sinkRunner.EnqueueClockObserved(1u, (uint)(2000 + i), 1);
                    long t0 = System.Diagnostics.Stopwatch.GetTimestamp();
                    sinkRunner.StepFrame(tMs);
                    var s = sinkRunner.GetSnapshot();
                    sink.TryEmitPeriodic(tMs, in s);
                    sinkBenchUs[i] = (System.Diagnostics.Stopwatch.GetTimestamp() - t0) * ticksToUs2;
                }

                var finalSnap = sinkRunner.GetSnapshot();
                bool finalOk = sink.EmitFinal(26_000ul, in finalSnap, "shutdown");
                bool finalDupBlocked = !sink.EmitFinal(26_001ul, in finalSnap, "shutdown");
                Array.Sort(sinkBenchUs);
                Console.WriteLine($"[BENCH] csharp_ffi_shadow_2x_with_sink (N={N2}): p50={sinkBenchUs[500]:F3} us, p95={sinkBenchUs[950]:F3} us, p99={sinkBenchUs[990]:F3} us, max={sinkBenchUs[N2 - 1]:F3} us | emits={sinkLines.Count}");
                Console.WriteLine($"[SAMPLE] {sinkLines[sinkLines.Count - 1]}");

                Check("ffi_shadow_live_sink_bounded_and_clean_shutdown",
                    finalOk && finalDupBlocked && sinkLines.Count == 3 && sinkLines[sinkLines.Count - 1].Contains("trig=shutdown") && sinkLines[sinkLines.Count - 1].Length <= ShadowTelemetrySink.MaxLineLength,
                    $"emits={sinkLines.Count}, lastLen={sinkLines[sinkLines.Count - 1].Length}");
            }
        }

        private static void TestTelemetrySinkStandalone()
        {
            var lines = new List<string>();
            var sink = new ShadowTelemetrySink(line => lines.Add(line), intervalMs: 10_000ul, maxPeriodicEmissions: 2);
            var snap = new ShadowTelemetrySnapshot
            {
                IsActive = true,
                DisableReason = ShadowDisableReason.None,
                FramesStepped = 600,
                QueueHighWaterRecords = 6,
                QueueHighWaterBytes = 192,
                ObservationsQueued = 42,
                LegacyInboundQueued = 17,
                LegacySupportedCount = 15,
                LegacyUnknownCount = 2,
                LegacyMalformedCount = 1,
                TelemetryDiffRecords = 3,
                DiffUnknownIdentity = 1,
                DiffDamageMismatch = 1,
                DiffSceneMismatchOrStall = 1,
                LastStepUs = 2,
                MaxStepUs = 14,
                TotalStepUs = 1080,
                LastDrainUs = 1,
                MaxDrainUs = 4,
                TotalDrainUs = 300,
                ForbiddenOutputCount = 0
            };

            bool e0 = sink.TryEmitPeriodic(0ul, in snap);
            bool e1 = sink.TryEmitPeriodic(9_999ul, in snap);
            bool e2 = sink.TryEmitPeriodic(10_000ul, in snap);
            bool e3 = sink.TryEmitPeriodic(15_000ul, in snap);
            bool e4 = sink.TryEmitPeriodic(20_000ul, in snap);
            bool e5 = sink.TryEmitPeriodic(30_000ul, in snap); // blocked by maxPeriodicEmissions=2
            bool ef1 = sink.EmitFinal(35_000ul, in snap, "shutdown");
            bool ef2 = sink.EmitFinal(35_001ul, in snap, "shutdown");

            Check("telemetry_sink_rate_limit_cap_and_shutdown_once",
                !e0 && !e1 && e2 && !e3 && e4 && !e5 && ef1 && !ef2 && lines.Count == 3 && sink.PeriodicEmissions == 2 && sink.FinalEmitted,
                $"e0={e0},e1={e1},e2={e2},e3={e3},e4={e4},e5={e5},ef1={ef1},ef2={ef2},count={lines.Count}");

            bool allBoundedAscii = true;
            foreach (string l in lines)
            {
                if (l.Length == 0 || l.Length > ShadowTelemetrySink.MaxLineLength || l.Contains("\n") || l.Contains("\r"))
                    allBoundedAscii = false;
                for (int i = 0; i < l.Length; i++)
                {
                    if (l[i] < 0x20 || l[i] > 0x7E)
                        allBoundedAscii = false;
                }
            }

            string last = lines[lines.Count - 1];
            Check("telemetry_sink_format_zero_pii_and_fields",
                allBoundedAscii &&
                last.StartsWith("[MultiCult.Shadow.Telemetry] ", StringComparison.Ordinal) &&
                last.Contains("trig=shutdown") &&
                last.Contains("rsn=None") &&
                last.Contains("q_hwm=6/192B") &&
                last.Contains("obs=42") &&
                last.Contains("leg=17(sup=15,unk=2) mal_in=1") &&
                last.Contains("diff=3(id=1,spw=0,dmg=1,own=0,scn=1,clk=0,mal=0)") &&
                last.Contains("stp_us=2/14/1.8") &&
                last.Contains("drn_us=1/4/0.5") &&
                last.Contains("forb=0"),
                last);

            // Interval clamping bounds check
            var fastSink = new ShadowTelemetrySink(_ => { }, intervalMs: 100ul);
            var slowSink = new ShadowTelemetrySink(_ => { }, intervalMs: 999_999ul);
            Check("telemetry_sink_interval_clamped_5s_to_60s",
                fastSink.IntervalMs == ShadowTelemetrySink.MinIntervalMs && slowSink.IntervalMs == ShadowTelemetrySink.MaxIntervalMs,
                $"fast={fastSink.IntervalMs}, slow={slowSink.IntervalMs}");

            // Disabled reason emitted once on fail-open
            var disabledLines = new List<string>();
            var disabledSink = new ShadowTelemetrySink(l => disabledLines.Add(l));
            var disabledSnap = new ShadowTelemetrySnapshot { IsActive = false, DisableReason = ShadowDisableReason.MissingNativeLibrary };
            bool d1 = disabledSink.EmitFinal(0ul, in disabledSnap, "init_disabled");
            bool d2 = disabledSink.TryEmitPeriodic(20_000ul, in disabledSnap);
            Check("telemetry_sink_disabled_reason_once",
                d1 && !d2 && disabledLines.Count == 1 && disabledLines[0].Contains("trig=init_disabled") && disabledLines[0].Contains("rsn=MissingNativeLibrary"),
                disabledLines.Count > 0 ? disabledLines[0] : "none");
        }

        private static void Check(string name, bool condition, string detail)
        {
            if (condition)
            {
                _passed++;
                Console.WriteLine($"[PASS] {name}");
            }
            else
            {
                _failed++;
                Console.WriteLine($"[FAIL] {name}: {detail}");
            }
        }
    }
}

