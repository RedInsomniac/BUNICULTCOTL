// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// Generation-tagged opaque handle wrapper + single-frame main-thread step/drain driver.

using System;
using System.Runtime.ConstrainedExecution;
using System.Text;
using System.Threading;

namespace MultiCult.Bridge
{
    public sealed unsafe class MultiCultSessionHandle : CriticalFinalizerObject, IDisposable
    {
        private long _token; // Stores uint64_t McHandle bit-for-bit; 0 == invalid.
        private readonly int _ownerThreadId;
        private readonly uint _maxBatchBytes;
        private readonly uint _maxBatchRecords;
        private byte[] _outBuf;

        private MultiCultSessionHandle(ulong token, int ownerThreadId, uint maxBatchBytes, uint maxBatchRecords)
        {
            _token = unchecked((long)token);
            _ownerThreadId = ownerThreadId;
            _maxBatchBytes = Math.Min(maxBatchBytes == 0 ? McAbi.DefaultBatchBytes : maxBatchBytes, McAbi.MaxBatchBytes);
            _maxBatchRecords = Math.Min(maxBatchRecords == 0 ? McAbi.DefaultBatchRecords : maxBatchRecords, McAbi.MaxBatchRecords);
            _outBuf = new byte[_maxBatchBytes];
        }

        public bool IsClosed => unchecked((ulong)Interlocked.Read(ref _token)) == McAbi.HandleInvalid;
        public byte[] OutputBuffer => _outBuf;
        public uint MaxBatchRecords => _maxBatchRecords;

        public static McStatus Create(in McConfig config, out MultiCultSessionHandle session)
        {
            session = null;
            uint packed = NativeMethods.mc_abi_version();
            uint major = packed >> 16;
            uint minor = packed & 0xFFFFu;
            if (major != McAbi.Major || minor < McAbi.Minor)
                return McStatus.ErrAbiMismatch;

            McConfig cfgCopy = config;
            ulong handle = McAbi.HandleInvalid;
            McStatus status = NativeMethods.mc_session_create(&cfgCopy, &handle);
            if (status != McStatus.Ok || handle == McAbi.HandleInvalid)
                return status == McStatus.Ok ? McStatus.ErrInternal : status;

            session = new MultiCultSessionHandle(
                handle,
                Thread.CurrentThread.ManagedThreadId,
                cfgCopy.MaxBatchBytes,
                cfgCopy.MaxBatchRecords);
            return McStatus.Ok;
        }

        /// <summary>
        /// Single per-frame main-thread crossing. If Rust returns MC_ERR_BUFFER_TOO_SMALL,
        /// retries mc_session_drain_output WITHOUT re-applying the input batch.
        /// </summary>
        public McStatus Step(
            ulong nowMs,
            byte[] inBuf,
            int inLen,
            out int outLen,
            out McStepStats stats)
        {
            outLen = 0;
            stats = default;

            if (Thread.CurrentThread.ManagedThreadId != _ownerThreadId)
                return McStatus.ErrWrongThread;

            ulong handle = unchecked((ulong)Interlocked.Read(ref _token));
            if (handle == McAbi.HandleInvalid)
                return McStatus.ErrInvalidHandle;

            if (inBuf == null || inLen < 4 || inLen > inBuf.Length || (uint)inLen > _maxBatchBytes)
                return McStatus.ErrInvalidArg;

            uint written = 0;
            McStepStats localStats = default;
            McStatus status;

            fixed (byte* inPtr = inBuf)
            fixed (byte* outPtr = _outBuf)
            {
                status = NativeMethods.mc_session_step(
                    handle,
                    nowMs,
                    inPtr,
                    (uint)inLen,
                    outPtr,
                    (uint)_outBuf.Length,
                    &written,
                    &localStats);
            }

            stats = localStats;

            if (status == McStatus.ErrBufferTooSmall)
            {
                uint needed = localStats.PendingOutputBytes;
                if (needed == 0 || needed > McAbi.MaxBatchBytes)
                    return McStatus.ErrBatchLimit;

                if (_outBuf.Length < (int)needed)
                    _outBuf = new byte[needed];

                fixed (byte* outPtr = _outBuf)
                {
                    status = NativeMethods.mc_session_drain_output(
                        handle,
                        outPtr,
                        (uint)_outBuf.Length,
                        &written);
                }
            }

            if (status == McStatus.Ok)
                outLen = (int)written;

            return status;
        }

        public static string TryGetLastError()
        {
            byte[] buf = new byte[512];
            uint len = 0;
            fixed (byte* ptr = buf)
            {
                if (NativeMethods.mc_last_error_utf8(ptr, (uint)buf.Length, &len) != McStatus.Ok || len == 0)
                    return string.Empty;
            }
            return Encoding.UTF8.GetString(buf, 0, (int)Math.Min(len, (uint)buf.Length));
        }

        public void Dispose()
        {
            ReleaseHandle();
            GC.SuppressFinalize(this);
        }

        ~MultiCultSessionHandle()
        {
            ReleaseHandle();
        }

        private void ReleaseHandle()
        {
            ulong handle = unchecked((ulong)Interlocked.Exchange(ref _token, 0L));
            if (handle == McAbi.HandleInvalid)
                return;

            try
            {
                NativeMethods.mc_session_destroy(handle);
            }
            catch
            {
                // Finalizer must never throw across teardown.
            }
        }
    }
}
