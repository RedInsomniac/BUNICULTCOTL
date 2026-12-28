// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// Thin net472 P/Invoke ABI types matching docs/rust-bridge.md Rev 1.1 (MC-005).

using System.Runtime.InteropServices;

namespace MultiCult.Bridge
{
    public static class McAbi
    {
        public const uint Major = 0u;
        public const uint Minor = 1u;
        public const ulong HandleInvalid = 0ul;

        public const uint DefaultFrameBytes = 60000u;
        public const uint MaxFrameBytes = 60000u;
        public const uint DefaultSnapshotBytes = 1000u;
        public const uint MaxSnapshotBytes = 1000u;

        public const uint DefaultBatchBytes = 131072u;
        public const uint MaxBatchBytes = 262144u;
        public const uint DefaultBatchRecords = 256u;
        public const uint MaxBatchRecords = 512u;

        public const uint DefaultReliableQueueMsgs = 512u;
        public const uint DefaultReliableQueueBytes = 262144u;
        public const uint DefaultSnapshotQueueMsgs = 64u;
        public const uint DefaultSnapshotQueueBytes = 65536u;

        public static uint PackVersion(uint major, uint minor) => (major << 16) | (minor & 0xFFFFu);
    }

    public enum McStatus : int
    {
        Ok = 0,
        ErrNullPtr = 1,
        ErrInvalidArg = 2,
        ErrInvalidHandle = 3,
        ErrAbiMismatch = 4,
        ErrBufferTooSmall = 5,
        ErrBatchLimit = 6,
        ErrQueueFull = 7,
        ErrDecode = 8,
        ErrWrongThread = 9,
        ErrPoisoned = 10,
        ErrPanic = 11,
        ErrInternal = 12
    }

    public enum McRole : uint
    {
        Host = 1u,
        Guest = 2u
    }

    public enum McSessionMode : uint
    {
        Active = 1u,
        Shadow = 2u
    }

    public enum McRecordKind : ushort
    {
        // Inbound local adapter records (C# -> Rust)
        InboundTransport = 0x0001,
        LocalAdapterEvent = 0x0002,
        TransportLifecycle = 0x0003,

        // Outbound local adapter records (Rust -> C#)
        OutboundTransport = 0x1001,
        GameMutation = 0x1002,
        TelemetryShadowDiff = 0x1003
    }

    // Must remain binary-identical to #[repr(C)] McConfig in crates/multicult-ffi (88 bytes).
    [StructLayout(LayoutKind.Sequential)]
    public struct McConfig
    {
        public uint AbiMajor;
        public uint AbiMinor;
        public uint Role;
        public uint Mode;
        public ulong SessionId;
        public uint LocalPeerId;
        public uint ConnectionIncarnation;
        public uint MaxFrameBytes;
        public uint MaxSnapshotBytes;
        public uint MaxBatchBytes;
        public uint MaxBatchRecords;
        public uint MaxReliableQueueMsgs;
        public uint MaxReliableQueueBytes;
        public uint MaxSnapshotQueueMsgs;
        public uint MaxSnapshotQueueBytes;
        public uint ScenePrepareTimeoutMs;
        public uint SceneReadyTimeoutMs;
        public uint SceneActiveTimeoutMs;
        public uint SceneEndingTimeoutMs;
        public uint Flags;

        public static McConfig CreateDefault(
            McRole role,
            McSessionMode mode,
            ulong sessionId,
            uint localPeerId,
            uint connectionIncarnation)
        {
            return new McConfig
            {
                AbiMajor = McAbi.Major,
                AbiMinor = McAbi.Minor,
                Role = (uint)role,
                Mode = (uint)mode,
                SessionId = sessionId,
                LocalPeerId = localPeerId,
                ConnectionIncarnation = connectionIncarnation,
                MaxFrameBytes = McAbi.DefaultFrameBytes,
                MaxSnapshotBytes = McAbi.DefaultSnapshotBytes,
                MaxBatchBytes = McAbi.DefaultBatchBytes,
                MaxBatchRecords = McAbi.DefaultBatchRecords,
                MaxReliableQueueMsgs = McAbi.DefaultReliableQueueMsgs,
                MaxReliableQueueBytes = McAbi.DefaultReliableQueueBytes,
                MaxSnapshotQueueMsgs = McAbi.DefaultSnapshotQueueMsgs,
                MaxSnapshotQueueBytes = McAbi.DefaultSnapshotQueueBytes,
                ScenePrepareTimeoutMs = 10000u,
                SceneReadyTimeoutMs = 8000u,
                SceneActiveTimeoutMs = 30000u,
                SceneEndingTimeoutMs = 45000u,
                Flags = 0u
            };
        }
    }

    // Must remain binary-identical to #[repr(C)] McStepStats in crates/multicult-ffi (80 bytes, 8-byte aligned).
    [StructLayout(LayoutKind.Sequential)]
    public struct McStepStats
    {
        public uint InputsProcessed;
        public uint OutputsEmitted;
        public uint DropsStaleEpoch;
        public uint DropsFutureEpoch;
        public uint DropsDecode;
        public uint DropsQueueFull;
        public uint DropsDuplicate;
        public uint DropsVersion;
        public uint DropsAuth;
        public uint ReliableQueueMsgs;
        public uint ReliableQueueBytes;
        public uint ReliableQueuePeakBytes;
        public uint SnapshotQueueMsgs;
        public uint SnapshotQueueBytes;
        public uint SnapshotQueuePeakBytes;
        public uint PendingOutputBytes;
        public uint StepDurationUs;
        public uint LastResyncLatencyUs;
        public ulong LastCausalityId;
    }
}
