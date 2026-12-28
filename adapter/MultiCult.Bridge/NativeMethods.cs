// MultiCult — Independent online co-op fork for Cult of the Lamb (MIT License)
// Raw P/Invoke declarations for multicult_ffi (CallingConvention.Cdecl).

using System.Runtime.InteropServices;

namespace MultiCult.Bridge
{
    internal static unsafe class NativeMethods
    {
        internal const string DllName = "multicult_ffi";

        [DllImport(DllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
        internal static extern uint mc_abi_version();

        [DllImport(DllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
        internal static extern McStatus mc_session_create(McConfig* cfg, ulong* outHandle);

        [DllImport(DllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
        internal static extern McStatus mc_session_destroy(ulong handle);

        [DllImport(DllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
        internal static extern McStatus mc_session_step(
            ulong handle,
            ulong nowMs,
            byte* inBuf,
            uint inLen,
            byte* outBuf,
            uint outCap,
            uint* outLen,
            McStepStats* outStats);

        [DllImport(DllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
        internal static extern McStatus mc_session_drain_output(
            ulong handle,
            byte* outBuf,
            uint outCap,
            uint* outLen);

        [DllImport(DllName, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
        internal static extern McStatus mc_last_error_utf8(
            byte* outBuf,
            uint outCap,
            uint* outLen);
    }
}
