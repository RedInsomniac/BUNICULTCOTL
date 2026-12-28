//! L0 Offline-Pure QA integration tests for REG-13 (x64 ABI layout parity,
//! thread-safe/finalizer destroy, double-destroy, wrong-thread).
//! Owned by MultiCult QA (MC-006).

use std::mem::{offset_of, size_of};
use std::ptr;
use std::thread;

use multicult_ffi::{
    mc_abi_version, mc_session_create, mc_session_destroy, mc_session_drain_output,
    mc_session_step, McConfig, McHandle, McRole, McSessionMode, McStatus, McStepStats,
    MC_ABI_VERSION, MC_HANDLE_INVALID,
};

#[test]
fn reg13_x64_struct_layout_matches_csharp_native_types() {
    assert_eq!(size_of::<McConfig>(), 88);
    assert_eq!(offset_of!(McConfig, abi_major), 0);
    assert_eq!(offset_of!(McConfig, session_id), 16);
    assert_eq!(offset_of!(McConfig, local_peer_id), 24);
    assert_eq!(offset_of!(McConfig, connection_incarnation), 28);
    assert_eq!(offset_of!(McConfig, flags), 80);

    assert_eq!(size_of::<McStepStats>(), 80);
    assert_eq!(offset_of!(McStepStats, inputs_processed), 0);
    assert_eq!(offset_of!(McStepStats, outputs_emitted), 4);
    assert_eq!(offset_of!(McStepStats, drops_stale_epoch), 8);
    assert_eq!(offset_of!(McStepStats, drops_future_epoch), 12);
    assert_eq!(offset_of!(McStepStats, drops_decode), 16);
    assert_eq!(offset_of!(McStepStats, drops_queue_full), 20);
    assert_eq!(offset_of!(McStepStats, drops_duplicate), 24);
    assert_eq!(offset_of!(McStepStats, drops_version), 28);
    assert_eq!(offset_of!(McStepStats, drops_auth), 32);
    assert_eq!(offset_of!(McStepStats, last_causality_id), 72);
}

#[test]
fn reg13_finalizer_thread_destroy_and_double_destroy_safe() {
    assert_eq!(mc_abi_version(), MC_ABI_VERSION);

    let cfg = McConfig {
        role: McRole::Host as u32,
        mode: McSessionMode::Active as u32,
        ..McConfig::default()
    };
    let mut handle: McHandle = MC_HANDLE_INVALID;
    assert_eq!(
        unsafe { mc_session_create(&cfg, &mut handle) },
        McStatus::Ok as i32
    );
    assert_ne!(handle, MC_HANDLE_INVALID);

    // Step from wrong thread must be rejected with ErrWrongThread.
    let h_copy = handle;
    let wrong_thread_status = thread::spawn(move || {
        let mut out = [0u8; 64];
        let mut out_len = 0u32;
        let mut stats = McStepStats::default();
        unsafe {
            mc_session_step(
                h_copy,
                10,
                ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                &mut stats,
            )
        }
    })
    .join()
    .expect("join wrong-thread test");
    assert_eq!(wrong_thread_status, McStatus::ErrWrongThread as i32);

    // Destroy from another OS thread (simulating C# GC finalizer) must succeed safely.
    let destroy_status = thread::spawn(move || mc_session_destroy(h_copy))
        .join()
        .expect("join finalizer-thread destroy");
    assert_eq!(destroy_status, McStatus::Ok as i32);

    // Second destroy on same stale token must return ErrInvalidHandle with zero UB.
    assert_eq!(
        mc_session_destroy(handle),
        McStatus::ErrInvalidHandle as i32
    );

    // Subsequent step or drain on stale token must return ErrInvalidHandle.
    let mut out = [0u8; 64];
    let mut out_len = 0u32;
    let mut stats = McStepStats::default();
    assert_eq!(
        unsafe {
            mc_session_drain_output(handle, out.as_mut_ptr(), out.len() as u32, &mut out_len)
        },
        McStatus::ErrInvalidHandle as i32
    );
    assert_eq!(
        unsafe {
            mc_session_step(
                handle,
                20,
                ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                &mut stats,
            )
        },
        McStatus::ErrInvalidHandle as i32
    );
}
