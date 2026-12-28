// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// M2 Read-Only Shadow Session Runner (MC-005 / MC-007).
// Pure net472, zero Unity/BepInEx/Steam dependencies, byte-aligned with multicult-ffi obs_tag 1..6 & 0x1003 diffs.

using System;
using System.Diagnostics;

namespace MultiCult.Bridge
{
    public enum ShadowDisableReason : int
    {
        None = 0,
        FeatureFlagOff = 1,
        MissingNativeLibrary = 2,
        AbiMismatch = 3,
        CreateFailed = 4,
        StepError = 5,
        ForbiddenShadowOutput = 6,
        UnexpectedException = 7,
        Disposed = 8
    }

    public enum ShadowObsTag : byte
    {
        RoomObserved = 1,
        ActorObserved = 2,
        DamageObserved = 3,
        SceneObserved = 4,
        ClockObserved = 5,
        UnknownLegacyEvent = 6
    }

    public enum ShadowTransportEventKind : ushort
    {
        Connected = 0x0001,
        Disconnected = 0x0002,
        Rejoined = 0x0003
    }

    public enum ShadowScenePhase : byte
    {
        Relay = 1,
        Pull = 2,
        Hold = 3,
        Reset = 4
    }

    public struct ShadowTelemetrySnapshot
    {
        public bool IsActive;
        public ShadowDisableReason DisableReason;
        public ulong FramesStepped;
        public ulong RecordsQueued;
        public ulong LocalDroppedRecords;
        public ulong TelemetryDiffRecords;
        public ushort LastDiffKind;
        public ulong LastDiffCausalityId;
        public ulong ForbiddenOutputCount;
        public uint QueueHighWaterRecords;
        public uint QueueHighWaterBytes;
        public ulong ObservationsQueued;
        public ulong LegacyInboundQueued;
        public ulong LegacySupportedCount;
        public ulong LegacyUnknownCount;
        public ulong LegacyMalformedCount;
        public ulong DiffUnknownIdentity;
        public ulong DiffMissingSpawn;
        public ulong DiffDamageMismatch;
        public ulong DiffOwnerDivergence;
        public ulong DiffSceneMismatchOrStall;
        public ulong DiffClockDivergence;
        public ulong DiffMalformedOrStale;
        public ulong DiffOther;
        public uint LastStepUs;
        public uint MaxStepUs;
        public ulong TotalStepUs;
        public uint LastDrainUs;
        public uint MaxDrainUs;
        public ulong TotalDrainUs;
        public McStepStats LastStats;
    }

    public interface IShadowBackend : IDisposable
    {
        byte[] OutputBuffer { get; }
        McStatus Step(ulong nowMs, byte[] inBuf, int inLen, out int outLen, out McStepStats stats);
    }

    public interface IShadowBackendFactory
    {
        McStatus Create(in McConfig config, out IShadowBackend backend);
    }

    public sealed class NativeShadowBackendFactory : IShadowBackendFactory
    {
        public static readonly NativeShadowBackendFactory Instance = new NativeShadowBackendFactory();

        private sealed class NativeShadowBackend : IShadowBackend
        {
            private readonly MultiCultSessionHandle _handle;

            public NativeShadowBackend(MultiCultSessionHandle handle)
            {
                _handle = handle;
            }

            public byte[] OutputBuffer => _handle.OutputBuffer;

            public McStatus Step(ulong nowMs, byte[] inBuf, int inLen, out int outLen, out McStepStats stats)
            {
                return _handle.Step(nowMs, inBuf, inLen, out outLen, out stats);
            }

            public void Dispose()
            {
                _handle.Dispose();
            }
        }

        public McStatus Create(in McConfig config, out IShadowBackend backend)
        {
            backend = null;
            McStatus status = MultiCultSessionHandle.Create(in config, out MultiCultSessionHandle handle);
            if (status != McStatus.Ok || handle == null)
                return status == McStatus.Ok ? McStatus.ErrInternal : status;

            backend = new NativeShadowBackend(handle);
            return McStatus.Ok;
        }
    }

    public sealed class ShadowSessionRunner : IDisposable
    {
        private readonly IShadowBackendFactory _factory;
        private readonly Action<string> _logWarning;
        private readonly ulong _sessionId;
        private readonly byte[] _inBuf;
        private readonly byte[] _scratch;
        private BatchWriter _writer;
        private IShadowBackend _backend;

        private volatile bool _active;
        private ShadowDisableReason _disableReason;
        private ulong _nextCausalityId;
        private ulong _framesStepped;
        private ulong _recordsQueued;
        private ulong _localDroppedRecords;
        private ulong _telemetryDiffRecords;
        private ushort _lastDiffKind;
        private ulong _lastDiffCausalityId;
        private ulong _forbiddenOutputCount;
        private uint _queueHighWaterRecords;
        private uint _queueHighWaterBytes;
        private ulong _observationsQueued;
        private ulong _legacyInboundQueued;
        private ulong _legacySupportedCount;
        private ulong _legacyUnknownCount;
        private ulong _legacyMalformedCount;
        private ulong _diffUnknownIdentity;
        private ulong _diffMissingSpawn;
        private ulong _diffDamageMismatch;
        private ulong _diffOwnerDivergence;
        private ulong _diffSceneMismatchOrStall;
        private ulong _diffClockDivergence;
        private ulong _diffMalformedOrStale;
        private ulong _diffOther;
        private uint _lastStepUs;
        private uint _maxStepUs;
        private ulong _totalStepUs;
        private uint _lastDrainUs;
        private uint _maxDrainUs;
        private ulong _totalDrainUs;
        private McStepStats _lastStats;

        public ShadowSessionRunner(
            bool enabled,
            McRole role,
            ulong sessionId,
            uint localPeerId,
            uint connectionIncarnation,
            IShadowBackendFactory factory = null,
            Action<string> logWarning = null)
        {
            _factory = factory ?? NativeShadowBackendFactory.Instance;
            _logWarning = logWarning;
            _sessionId = sessionId;
            _scratch = new byte[512];

            if (!enabled)
            {
                _active = false;
                _disableReason = ShadowDisableReason.FeatureFlagOff;
                return;
            }

            _inBuf = new byte[(int)McAbi.DefaultBatchBytes];
            _writer = new BatchWriter(_inBuf, McAbi.DefaultBatchBytes, McAbi.DefaultBatchRecords);

            try
            {
                McConfig cfg = McConfig.CreateDefault(
                    role,
                    McSessionMode.Shadow,
                    sessionId,
                    localPeerId,
                    connectionIncarnation);

                McStatus status = _factory.Create(in cfg, out IShadowBackend backend);
                if (status == McStatus.ErrAbiMismatch)
                {
                    TripKillSwitch(ShadowDisableReason.AbiMismatch, "Native multicult_ffi ABI mismatch; failing open.");
                    return;
                }

                if (status != McStatus.Ok || backend == null)
                {
                    TripKillSwitch(ShadowDisableReason.CreateFailed, $"Native shadow session create failed ({status}); failing open.");
                    return;
                }

                _backend = backend;
                _disableReason = ShadowDisableReason.None;
                _active = true;
            }
            catch (DllNotFoundException)
            {
                TripKillSwitch(ShadowDisableReason.MissingNativeLibrary, "multicult_ffi.dll not found; shadow mode disabled (fail-open).");
            }
            catch (BadImageFormatException)
            {
                TripKillSwitch(ShadowDisableReason.MissingNativeLibrary, "multicult_ffi.dll architecture mismatch; shadow mode disabled (fail-open).");
            }
            catch (EntryPointNotFoundException)
            {
                TripKillSwitch(ShadowDisableReason.AbiMismatch, "multicult_ffi.dll missing expected entry point; failing open.");
            }
            catch (Exception ex)
            {
                TripKillSwitch(ShadowDisableReason.UnexpectedException, $"Shadow init failed ({ex.GetType().Name}); failing open.");
            }
        }

        public bool IsActive => _active;
        public ShadowDisableReason DisableReason => _disableReason;

        public ShadowTelemetrySnapshot GetSnapshot()
        {
            return new ShadowTelemetrySnapshot
            {
                IsActive = _active,
                DisableReason = _disableReason,
                FramesStepped = _framesStepped,
                RecordsQueued = _recordsQueued,
                LocalDroppedRecords = _localDroppedRecords,
                TelemetryDiffRecords = _telemetryDiffRecords,
                LastDiffKind = _lastDiffKind,
                LastDiffCausalityId = _lastDiffCausalityId,
                ForbiddenOutputCount = _forbiddenOutputCount,
                QueueHighWaterRecords = _queueHighWaterRecords,
                QueueHighWaterBytes = _queueHighWaterBytes,
                ObservationsQueued = _observationsQueued,
                LegacyInboundQueued = _legacyInboundQueued,
                LegacySupportedCount = _legacySupportedCount,
                LegacyUnknownCount = _legacyUnknownCount,
                LegacyMalformedCount = _legacyMalformedCount,
                DiffUnknownIdentity = _diffUnknownIdentity,
                DiffMissingSpawn = _diffMissingSpawn,
                DiffDamageMismatch = _diffDamageMismatch,
                DiffOwnerDivergence = _diffOwnerDivergence,
                DiffSceneMismatchOrStall = _diffSceneMismatchOrStall,
                DiffClockDivergence = _diffClockDivergence,
                DiffMalformedOrStale = _diffMalformedOrStale,
                DiffOther = _diffOther,
                LastStepUs = _lastStepUs,
                MaxStepUs = _maxStepUs,
                TotalStepUs = _totalStepUs,
                LastDrainUs = _lastDrainUs,
                MaxDrainUs = _maxDrainUs,
                TotalDrainUs = _totalDrainUs,
                LastStats = _lastStats
            };
        }

        public bool EnqueueInboundLegacyRelay(uint fromPeerId, byte[] legacyPayload, int offset, int count)
        {
            if (!_active || _inBuf == null)
                return false;

            if (legacyPayload == null || offset < 0 || count <= 0 || offset + count > legacyPayload.Length)
            {
                _localDroppedRecords++;
                _legacyMalformedCount++;
                return false;
            }

            if (count > (int)McAbi.MaxFrameBytes - 4)
            {
                _localDroppedRecords++;
                _legacyMalformedCount++;
                return false;
            }

            byte[] buf = count + 4 <= _scratch.Length ? _scratch : new byte[count + 4];
            WriteU32(buf, 0, fromPeerId);
            Buffer.BlockCopy(legacyPayload, offset, buf, 4, count);
            bool written = TryWriteRecord(McRecordKind.InboundTransport, buf, 0, count + 4);
            if (written)
            {
                _legacyInboundQueued++;
                ClassifyLegacyInbound(legacyPayload, offset, count);
            }
            return written;
        }

        // obs_tag = 1 (RoomObserved, 33 B LE): [1][RoomKey:18][owner_peer:u8][has_gen:u8][room_gen:u32][causality_id:u64]
        public bool EnqueueRoomObserved(uint runId, ushort floorIndex, short roomX, short roomY, byte ownerPeer, bool hasGen, uint roomGen)
        {
            if (!_active || _inBuf == null)
                return false;

            _scratch[0] = (byte)ShadowObsTag.RoomObserved;
            WriteRoomKey(_scratch, 1, _sessionId, runId, floorIndex, roomX, roomY);
            _scratch[19] = ownerPeer;
            _scratch[20] = hasGen ? (byte)1 : (byte)0;
            WriteU32(_scratch, 21, roomGen);
            WriteU64(_scratch, 25, ++_nextCausalityId);
            bool ok = TryWriteRecord(McRecordKind.LocalAdapterEvent, _scratch, 0, 33); if (ok) _observationsQueued++; return ok;
        }

        // obs_tag = 2 (ActorObserved, 41 B LE): [2][RoomKey:18][entity_id:u64][hp:f32][alive:u8][identity_known:u8][causality_id:u64]
        public bool EnqueueActorObserved(uint runId, ushort floorIndex, short roomX, short roomY, ulong entityId, float hp, bool alive, bool identityKnown)
        {
            if (!_active || _inBuf == null)
                return false;

            _scratch[0] = (byte)ShadowObsTag.ActorObserved;
            WriteRoomKey(_scratch, 1, _sessionId, runId, floorIndex, roomX, roomY);
            WriteU64(_scratch, 19, entityId);
            WriteF32(_scratch, 27, hp);
            _scratch[31] = alive ? (byte)1 : (byte)0;
            _scratch[32] = identityKnown ? (byte)1 : (byte)0;
            WriteU64(_scratch, 33, ++_nextCausalityId);
            bool ok = TryWriteRecord(McRecordKind.LocalAdapterEvent, _scratch, 0, 41); if (ok) _observationsQueued++; return ok;
        }

        // obs_tag = 3 (DamageObserved, 45 B LE): [3][RoomKey:18][entity_id:u64][delta_hp:f32][post_hp:f32][source_peer:u8][pad:u8][causality_id:u64]
        public bool EnqueueDamageObserved(uint runId, ushort floorIndex, short roomX, short roomY, ulong entityId, float deltaHp, float postHp, byte sourcePeer)
        {
            if (!_active || _inBuf == null)
                return false;

            _scratch[0] = (byte)ShadowObsTag.DamageObserved;
            WriteRoomKey(_scratch, 1, _sessionId, runId, floorIndex, roomX, roomY);
            WriteU64(_scratch, 19, entityId);
            WriteF32(_scratch, 27, deltaHp);
            WriteF32(_scratch, 31, postHp);
            _scratch[35] = sourcePeer;
            _scratch[36] = 0;
            WriteU64(_scratch, 37, ++_nextCausalityId);
            bool ok = TryWriteRecord(McRecordKind.LocalAdapterEvent, _scratch, 0, 45); if (ok) _observationsQueued++; return ok;
        }

        // obs_tag = 4 (SceneObserved, 23 B LE): [4][scene_id:u64][active:u8][pad:u8][elapsed_ms:u32][causality_id:u64]
        public bool EnqueueSceneObserved(ulong sceneId, bool active, uint elapsedMs)
        {
            if (!_active || _inBuf == null)
                return false;

            _scratch[0] = (byte)ShadowObsTag.SceneObserved;
            WriteU64(_scratch, 1, sceneId);
            _scratch[9] = active ? (byte)1 : (byte)0;
            _scratch[10] = 0;
            WriteU32(_scratch, 11, elapsedMs);
            WriteU64(_scratch, 15, ++_nextCausalityId);
            bool ok = TryWriteRecord(McRecordKind.LocalAdapterEvent, _scratch, 0, 23); if (ok) _observationsQueued++; return ok;
        }

        // obs_tag = 5 (ClockObserved, 19 B LE): [5][day_number:u32][day_time_ms:u32][source_peer:u8][pad:u8][causality_id:u64]
        public bool EnqueueClockObserved(uint dayNumber, uint dayTimeMs, byte sourcePeer)
        {
            if (!_active || _inBuf == null)
                return false;

            _scratch[0] = (byte)ShadowObsTag.ClockObserved;
            WriteU32(_scratch, 1, dayNumber);
            WriteU32(_scratch, 5, dayTimeMs);
            _scratch[9] = sourcePeer;
            _scratch[10] = 0;
            WriteU64(_scratch, 11, ++_nextCausalityId);
            bool ok = TryWriteRecord(McRecordKind.LocalAdapterEvent, _scratch, 0, 19); if (ok) _observationsQueued++; return ok;
        }

        // obs_tag = 6 (UnknownLegacyEvent, 11 B LE): [6][legacy_kind:u16][causality_id:u64]
        public bool EnqueueUnknownLegacyEvent(ushort legacyKind)
        {
            if (!_active || _inBuf == null)
                return false;

            _scratch[0] = (byte)ShadowObsTag.UnknownLegacyEvent;
            WriteU16(_scratch, 1, legacyKind);
            WriteU64(_scratch, 3, ++_nextCausalityId);
            bool ok = TryWriteRecord(McRecordKind.LocalAdapterEvent, _scratch, 0, 11); if (ok) _observationsQueued++; return ok;
        }

        public bool EnqueueTransportLifecycle(ShadowTransportEventKind kind, uint peerId)
        {
            if (!_active || _inBuf == null)
                return false;

            WriteU16(_scratch, 0, (ushort)kind);
            WriteU16(_scratch, 2, 0);
            WriteU32(_scratch, 4, peerId);
            return TryWriteRecord(McRecordKind.TransportLifecycle, _scratch, 0, 8);
        }

        public bool StepFrame(ulong nowMs)
        {
            if (!_active || _backend == null || _inBuf == null)
                return false;

            uint queuedRecords = (uint)_writer.RecordCount;
            uint queuedBytes = (uint)_writer.Length;
            if (queuedRecords > _queueHighWaterRecords) _queueHighWaterRecords = queuedRecords;
            if (queuedBytes > _queueHighWaterBytes) _queueHighWaterBytes = queuedBytes;

            long t0 = Stopwatch.GetTimestamp();
            try
            {
                McStatus status = _backend.Step(
                    nowMs,
                    _inBuf,
                    _writer.Length,
                    out int outLen,
                    out McStepStats stats);

                _writer.Reset();

                long elapsedTicks = Stopwatch.GetTimestamp() - t0;
                uint stepUs = elapsedTicks > 0
                    ? (uint)Math.Min(uint.MaxValue, (elapsedTicks * 1_000_000L) / Stopwatch.Frequency)
                    : 0u;
                _lastStepUs = stepUs;
                if (stepUs > _maxStepUs) _maxStepUs = stepUs;
                _totalStepUs += stepUs;
                _lastStats = stats;

                if (status != McStatus.Ok)
                {
                    TripKillSwitch(ShadowDisableReason.StepError, $"Native shadow step failed ({status}); disabling shadow mode.");
                    return false;
                }

                _framesStepped++;

                long drainT0 = Stopwatch.GetTimestamp();
                if (outLen > 0)
                {
                    byte[] outBuf = _backend.OutputBuffer;
                    if (outBuf == null || !BatchReader.TryCreate(outBuf, outLen, (int)McAbi.MaxBatchRecords, out BatchReader reader))
                    {
                        TripKillSwitch(ShadowDisableReason.StepError, "Malformed shadow output batch from native core; disabling shadow mode.");
                        return false;
                    }

                    int readCount = 0;
                    while (reader.TryReadNext(out var rec))
                    {
                        readCount++;
                        McRecordKind kind = rec.Kind;
                        if (kind == McRecordKind.TelemetryShadowDiff)
                        {
                            _telemetryDiffRecords++;
                            if (rec.Length >= 12)
                            {
                                ushort dk = ReadU16(rec.Buffer, rec.Offset);
                                _lastDiffKind = dk;
                                _lastDiffCausalityId = ReadU64(rec.Buffer, rec.Offset + 4);
                                RecordDiffKind(dk);
                            }
                            else
                            {
                                _diffOther++;
                            }
                        }
                        else if (kind == McRecordKind.OutboundTransport || kind == McRecordKind.GameMutation)
                        {
                            _forbiddenOutputCount++;
                            TripKillSwitch(
                                ShadowDisableReason.ForbiddenShadowOutput,
                                $"Shadow invariant violation: native core emitted forbidden record {kind}; refused and disabled.");
                            return false;
                        }
                        else
                        {
                            _forbiddenOutputCount++;
                            TripKillSwitch(
                                ShadowDisableReason.ForbiddenShadowOutput,
                                $"Shadow invariant violation: unknown outbound record kind 0x{(ushort)kind:X4}; refused and disabled.");
                            return false;
                        }
                    }

                    if (readCount != reader.RecordCount)
                    {
                        TripKillSwitch(ShadowDisableReason.StepError, "Truncated shadow output batch; disabling shadow mode.");
                        return false;
                    }
                }

                long drainTicks = Stopwatch.GetTimestamp() - drainT0;
                uint drainUs = drainTicks > 0
                    ? (uint)Math.Min(uint.MaxValue, (drainTicks * 1_000_000L) / Stopwatch.Frequency)
                    : 0u;
                _lastDrainUs = drainUs;
                if (drainUs > _maxDrainUs) _maxDrainUs = drainUs;
                _totalDrainUs += drainUs;

                return true;
            }
            catch (Exception ex)
            {
                _writer.Reset();
                TripKillSwitch(ShadowDisableReason.UnexpectedException, $"Shadow step threw {ex.GetType().Name}; failing open.");
                return false;
            }
        }

        public static ulong HashFnv1a64(string text)
        {
            const ulong offsetBasis = 14695981039346656037ul;
            const ulong prime = 1099511628211ul;
            ulong hash = offsetBasis;
            if (string.IsNullOrEmpty(text))
                return hash;
            for (int i = 0; i < text.Length; i++)
            {
                char c = text[i];
                hash ^= (byte)(c & 0xFF);
                hash *= prime;
                hash ^= (byte)((c >> 8) & 0xFF);
                hash *= prime;
            }
            return hash;
        }

        public void Dispose()
        {
            if (_disableReason == ShadowDisableReason.None)
                _disableReason = ShadowDisableReason.Disposed;
            _active = false;
            if (_backend != null)
            {
                try { _backend.Dispose(); } catch { }
                _backend = null;
            }
        }

        private bool TryWriteRecord(McRecordKind kind, byte[] payload, int offset, int count)
        {
            if (_writer.TryWriteRecord(kind, 0, payload, offset, count))
            {
                _recordsQueued++;
                return true;
            }

            _localDroppedRecords++;
            return false;
        }

        private void TripKillSwitch(ShadowDisableReason reason, string message)
        {
            _active = false;
            _disableReason = reason;
            if (_backend != null)
            {
                try { _backend.Dispose(); } catch { }
                _backend = null;
            }
            _logWarning?.Invoke(message);
        }

        private void ClassifyLegacyInbound(byte[] payload, int offset, int count)
        {
            byte kind;
            // Detect 0x173495 LE forwarded frame ([0x95, 0x34, 0x17, 0x00, ...]) vs raw CoopSync.Kind byte
            if (count >= 5 && payload[offset] == 0x95 && payload[offset + 1] == 0x34 && payload[offset + 2] == 0x17 && payload[offset + 3] == 0x00)
            {
                kind = payload[offset + 4];
            }
            else
            {
                kind = payload[offset];
            }

            if (IsSupportedLegacyKind(kind))
                _legacySupportedCount++;
            else
                _legacyUnknownCount++;
        }

        private static bool IsSupportedLegacyKind(byte kind)
        {
            switch (kind)
            {
                case 3:  // Place
                case 10: // Dialog
                case 12: // EnemyHealth
                case 13: // EnemyState
                case 14: // EnemyDie
                case 15: // BossState
                case 17: // Hello
                case 28: // CultTime
                case 42: // SceneStep
                case 43: // Recruit
                case 44: // ScenePull
                case 45: // SceneState
                case 51: // SceneHold
                    return true;
                default:
                    return false;
            }
        }

        private void RecordDiffKind(ushort diffKind)
        {
            switch (diffKind)
            {
                case 0x0001: _diffUnknownIdentity++; break;
                case 0x0002: _diffMissingSpawn++; break;
                case 0x0003: _diffDamageMismatch++; break;
                case 0x0004: _diffOwnerDivergence++; break;
                case 0x0005: _diffSceneMismatchOrStall++; break;
                case 0x0006: _diffClockDivergence++; break;
                case 0x0007: _diffMalformedOrStale++; break;
                default: _diffOther++; break;
            }
        }

        private static void WriteRoomKey(byte[] b, int o, ulong sessionId, uint runId, ushort floorIndex, short roomX, short roomY)
        {
            WriteU64(b, o, sessionId);
            WriteU32(b, o + 8, runId);
            WriteU16(b, o + 12, floorIndex);
            WriteU16(b, o + 14, unchecked((ushort)roomX));
            WriteU16(b, o + 16, unchecked((ushort)roomY));
        }

        private static void WriteU16(byte[] b, int o, ushort v)
        {
            b[o] = (byte)(v & 0xFF);
            b[o + 1] = (byte)((v >> 8) & 0xFF);
        }

        private static void WriteU32(byte[] b, int o, uint v)
        {
            b[o] = (byte)(v & 0xFF);
            b[o + 1] = (byte)((v >> 8) & 0xFF);
            b[o + 2] = (byte)((v >> 16) & 0xFF);
            b[o + 3] = (byte)((v >> 24) & 0xFF);
        }

        private static void WriteU64(byte[] b, int o, ulong v)
        {
            WriteU32(b, o, (uint)(v & 0xFFFFFFFFul));
            WriteU32(b, o + 4, (uint)(v >> 32));
        }

        private static unsafe void WriteF32(byte[] b, int o, float v)
        {
            uint bits = *(uint*)&v;
            WriteU32(b, o, bits);
        }

        private static ushort ReadU16(byte[] b, int o) => (ushort)(b[o] | (b[o + 1] << 8));

        private static ulong ReadU64(byte[] b, int o)
        {
            uint lo = (uint)(b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24));
            uint hi = (uint)(b[o + 4] | (b[o + 5] << 8) | (b[o + 6] << 16) | (b[o + 7] << 24));
            return ((ulong)hi << 32) | lo;
        }
    }
}
