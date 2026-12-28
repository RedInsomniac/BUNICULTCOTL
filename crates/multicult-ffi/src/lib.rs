//! Narrow C ABI bridge (`extern "C"`) for MultiCult C# P/Invoke (`MC-005`).
//!
//! Safety and contract guarantees (per `docs/rust-bridge.md` Rev 1.1 / COLLAB.md Section 12):
//! - Generation-tagged opaque 64-bit handle tokens (`McHandle = u64`), never raw heap pointers.
//! - Stale or double-destroyed handles return `MC_ERR_INVALID_HANDLE` with zero UB.
//! - Per-session `Arc<Mutex<SessionEntry>>` isolation: a panic inside one session poisons ONLY
//!   that session (`MC_ERR_POISONED`), never the global handle table or other sessions.
//! - Every `extern "C"` entry point is wrapped in `catch_unwind` (`panic = "unwind"`).
//! - `mc_session_step` and `mc_session_drain_output` enforce creating-thread affinity (`MC_ERR_WRONG_THREAD`).
//! - `MC_ERR_BUFFER_TOO_SMALL` retains pending outbound bytes and rejects re-stepping until drained.
//! - Hard byte and record-count ceilings are checked before allocation.
//! - Per-step duration (`step_duration_us`) is measured here, outside deterministic `multicult-core`.

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::slice;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::Instant;

use multicult_core::{
    CoreConfig, CoreInput, CoreOutput, GameMutation, OwnershipPolicy, Role, RoomKey, SessionMode,
    SessionState, ShadowObservation,
};

pub const MC_ABI_MAJOR: u32 = 0;
pub const MC_ABI_MINOR: u32 = 1;
pub const MC_ABI_VERSION: u32 = (MC_ABI_MAJOR << 16) | MC_ABI_MINOR;
pub const MC_HANDLE_INVALID: u64 = 0;

pub const DEFAULT_MAX_FRAME_BYTES: u32 = multicult_protocol::MAX_FRAME_BYTES as u32;
pub const HARD_MAX_FRAME_BYTES: u32 = multicult_protocol::MAX_FRAME_BYTES as u32;
pub const DEFAULT_MAX_SNAPSHOT_BYTES: u32 = multicult_protocol::MAX_SNAPSHOT_BATCH_BYTES as u32;
pub const HARD_MAX_SNAPSHOT_BYTES: u32 = multicult_protocol::MAX_SNAPSHOT_BATCH_BYTES as u32;
pub const DEFAULT_MAX_BATCH_BYTES: u32 = 131_072;
pub const HARD_MAX_BATCH_BYTES: u32 = multicult_protocol::MAX_FFI_BATCH_BYTES as u32;
pub const DEFAULT_MAX_BATCH_RECORDS: u32 = 256;
pub const HARD_MAX_BATCH_RECORDS: u32 = multicult_protocol::MAX_FFI_BATCH_RECORDS as u32;
pub const HARD_MAX_CONTROL_QUEUE_MSGS: u32 = multicult_protocol::MAX_CTRL_QUEUE_MSGS as u32;
pub const HARD_MAX_CONTROL_QUEUE_BYTES: u32 = multicult_protocol::MAX_CTRL_QUEUE_BYTES as u32;
pub const DEFAULT_MAX_RELIABLE_QUEUE_MSGS: u32 = multicult_protocol::MAX_RELIABLE_QUEUE_MSGS as u32;
pub const HARD_MAX_RELIABLE_QUEUE_MSGS: u32 = multicult_protocol::MAX_RELIABLE_QUEUE_MSGS as u32;
pub const DEFAULT_MAX_RELIABLE_QUEUE_BYTES: u32 = 262_144;
pub const HARD_MAX_RELIABLE_QUEUE_BYTES: u32 = multicult_protocol::MAX_RELIABLE_QUEUE_BYTES as u32;
pub const DEFAULT_MAX_SNAPSHOT_QUEUE_MSGS: u32 = multicult_protocol::MAX_SNAPSHOT_QUEUE_MSGS as u32;
pub const HARD_MAX_SNAPSHOT_QUEUE_MSGS: u32 = multicult_protocol::MAX_SNAPSHOT_QUEUE_MSGS as u32;
pub const DEFAULT_MAX_SNAPSHOT_QUEUE_BYTES: u32 = multicult_protocol::MAX_SNAPSHOT_QUEUE_BYTES as u32;
pub const HARD_MAX_SNAPSHOT_QUEUE_BYTES: u32 = multicult_protocol::MAX_SNAPSHOT_QUEUE_BYTES as u32;

const MAX_HANDLES: usize = 16;
const MAX_LAST_ERROR_BYTES: usize = 1_024;
const RECORD_KIND_INBOUND_TRANSPORT: u16 = 0x0001;
const RECORD_KIND_LOCAL_GAME_EVENT: u16 = 0x0002;
const RECORD_KIND_TRANSPORT_LIFECYCLE: u16 = 0x0003;
const RECORD_KIND_OUTBOUND_TRANSPORT: u16 = 0x1001;
const RECORD_KIND_GAME_MUTATION: u16 = 0x1002;
const RECORD_KIND_TELEMETRY_SHADOW_DIFF: u16 = 0x1003;

pub type McHandle = u64;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McStatus {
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
    ErrInternal = 12,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McRole {
    Host = 1,
    Guest = 2,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McSessionMode {
    Active = 1,
    Shadow = 2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct McConfig {
    pub abi_major: u32,
    pub abi_minor: u32,
    pub role: u32,
    pub mode: u32,
    pub session_id: u64,
    pub local_peer_id: u32,
    pub connection_incarnation: u32,
    pub max_frame_bytes: u32,
    pub max_snapshot_bytes: u32,
    pub max_batch_bytes: u32,
    pub max_batch_records: u32,
    pub max_reliable_queue_msgs: u32,
    pub max_reliable_queue_bytes: u32,
    pub max_snapshot_queue_msgs: u32,
    pub max_snapshot_queue_bytes: u32,
    pub scene_prepare_timeout_ms: u32,
    pub scene_ready_timeout_ms: u32,
    pub scene_active_timeout_ms: u32,
    pub scene_ending_timeout_ms: u32,
    pub flags: u32,
}

impl Default for McConfig {
    fn default() -> Self {
        Self {
            abi_major: MC_ABI_MAJOR,
            abi_minor: MC_ABI_MINOR,
            role: McRole::Host as u32,
            mode: McSessionMode::Shadow as u32,
            session_id: 1,
            local_peer_id: 1,
            connection_incarnation: 1,
            max_frame_bytes: 0,
            max_snapshot_bytes: 0,
            max_batch_bytes: 0,
            max_batch_records: 0,
            max_reliable_queue_msgs: 0,
            max_reliable_queue_bytes: 0,
            max_snapshot_queue_msgs: 0,
            max_snapshot_queue_bytes: 0,
            scene_prepare_timeout_ms: 10_000,
            scene_ready_timeout_ms: 8_000,
            scene_active_timeout_ms: 30_000,
            scene_ending_timeout_ms: 45_000,
            flags: 0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McStepStats {
    pub inputs_processed: u32,
    pub outputs_emitted: u32,
    pub drops_stale_epoch: u32,
    pub drops_future_epoch: u32,
    pub drops_decode: u32,
    pub drops_queue_full: u32,
    pub drops_duplicate: u32,
    pub drops_version: u32,
    pub drops_auth: u32,
    pub reliable_queue_msgs: u32,
    pub reliable_queue_bytes: u32,
    pub reliable_queue_peak_bytes: u32,
    pub snapshot_queue_msgs: u32,
    pub snapshot_queue_bytes: u32,
    pub snapshot_queue_peak_bytes: u32,
    pub pending_output_bytes: u32,
    pub step_duration_us: u32,
    pub last_resync_latency_us: u32,
    pub last_causality_id: u64,
}

#[derive(Debug, Clone, Copy)]
struct ValidatedConfig {
    _role: McRole,
    _mode: McSessionMode,
    max_frame_bytes: u32,
    _max_snapshot_bytes: u32,
    max_batch_bytes: u32,
    max_batch_records: u32,
    _max_reliable_queue_msgs: u32,
    _max_reliable_queue_bytes: u32,
    _max_snapshot_queue_msgs: u32,
    _max_snapshot_queue_bytes: u32,
}

struct SessionEntry {
    owner_thread: ThreadId,
    poisoned: bool,
    config: ValidatedConfig,
    core: SessionState,
    pending_output: Vec<u8>,
    reliable_queue_peak_bytes: u32,
    snapshot_queue_peak_bytes: u32,
    last_causality_id: u64,
    step_count: u64,
}

struct HandleSlot {
    generation: u32,
    retired: bool,
    entry: Option<Arc<Mutex<SessionEntry>>>,
}

struct HandleTable {
    slots: Vec<HandleSlot>,
}

impl HandleTable {
    fn new() -> Self {
        let mut slots = Vec::with_capacity(MAX_HANDLES);
        for _ in 0..MAX_HANDLES {
            slots.push(HandleSlot {
                generation: 1,
                retired: false,
                entry: None,
            });
        }
        Self { slots }
    }

    fn insert(&mut self, entry: SessionEntry) -> Result<McHandle, McStatus> {
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if !slot.retired && slot.entry.is_none() {
                slot.entry = Some(Arc::new(Mutex::new(entry)));
                let handle = ((slot.generation as u64) << 32) | (idx as u64);
                return Ok(handle);
            }
        }
        Err(McStatus::ErrQueueFull)
    }

    fn get(&self, handle: McHandle) -> Option<Arc<Mutex<SessionEntry>>> {
        if handle == MC_HANDLE_INVALID {
            return None;
        }
        let gen = (handle >> 32) as u32;
        let idx = (handle & 0xFFFF_FFFF) as usize;
        let slot = self.slots.get(idx)?;
        if gen == 0 || slot.generation != gen {
            return None;
        }
        slot.entry.as_ref().map(Arc::clone)
    }

    fn remove(&mut self, handle: McHandle) -> bool {
        if handle == MC_HANDLE_INVALID {
            return false;
        }
        let gen = (handle >> 32) as u32;
        let idx = (handle & 0xFFFF_FFFF) as usize;
        let Some(slot) = self.slots.get_mut(idx) else {
            return false;
        };
        if gen == 0 || slot.generation != gen || slot.entry.is_none() {
            return false;
        }
        slot.entry = None;
        match slot.generation.checked_add(1) {
            Some(next_gen) => slot.generation = next_gen,
            None => slot.retired = true,
        }
        true
    }
}

fn handle_table() -> &'static Mutex<HandleTable> {
    static TABLE: OnceLock<Mutex<HandleTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HandleTable::new()))
}

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_last_error(msg: impl AsRef<str>) {
    let s = msg.as_ref();
    let mut end = s.len().min(MAX_LAST_ERROR_BYTES);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    LAST_ERROR.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.push_str(&s[..end]);
    });
}

fn clear_last_error() {
    LAST_ERROR.with(|cell| cell.borrow_mut().clear());
}

fn resolve_bounded(val: u32, default: u32, hard_max: u32, name: &str) -> Result<u32, String> {
    let v = if val == 0 { default } else { val };
    if v > hard_max {
        return Err(format!("{name} ({v}) exceeds hard ceiling ({hard_max})"));
    }
    Ok(v)
}

fn validate_config(cfg: &McConfig) -> Result<ValidatedConfig, (McStatus, String)> {
    if cfg.abi_major != MC_ABI_MAJOR || cfg.abi_minor > MC_ABI_MINOR {
        return Err((
            McStatus::ErrAbiMismatch,
            format!(
                "ABI mismatch: caller {}.{}, native {}.{}",
                cfg.abi_major, cfg.abi_minor, MC_ABI_MAJOR, MC_ABI_MINOR
            ),
        ));
    }
    if cfg.flags != 0 {
        return Err((
            McStatus::ErrInvalidArg,
            format!("reserved config flags must be 0, got {}", cfg.flags),
        ));
    }
    let role = match cfg.role {
        1 => McRole::Host,
        2 => McRole::Guest,
        other => {
            return Err((
                McStatus::ErrInvalidArg,
                format!("invalid role value: {other}"),
            ))
        }
    };
    let mode = match cfg.mode {
        1 => McSessionMode::Active,
        2 => McSessionMode::Shadow,
        other => {
            return Err((
                McStatus::ErrInvalidArg,
                format!("invalid session mode value: {other}"),
            ))
        }
    };

    let map_bound = |r: Result<u32, String>| r.map_err(|e| (McStatus::ErrInvalidArg, e));
    Ok(ValidatedConfig {
        _role: role,
        _mode: mode,
        max_frame_bytes: map_bound(resolve_bounded(
            cfg.max_frame_bytes,
            DEFAULT_MAX_FRAME_BYTES,
            HARD_MAX_FRAME_BYTES,
            "max_frame_bytes",
        ))?,
        _max_snapshot_bytes: map_bound(resolve_bounded(
            cfg.max_snapshot_bytes,
            DEFAULT_MAX_SNAPSHOT_BYTES,
            HARD_MAX_SNAPSHOT_BYTES,
            "max_snapshot_bytes",
        ))?,
        max_batch_bytes: map_bound(resolve_bounded(
            cfg.max_batch_bytes,
            DEFAULT_MAX_BATCH_BYTES,
            HARD_MAX_BATCH_BYTES,
            "max_batch_bytes",
        ))?,
        max_batch_records: map_bound(resolve_bounded(
            cfg.max_batch_records,
            DEFAULT_MAX_BATCH_RECORDS,
            HARD_MAX_BATCH_RECORDS,
            "max_batch_records",
        ))?,
        _max_reliable_queue_msgs: map_bound(resolve_bounded(
            cfg.max_reliable_queue_msgs,
            DEFAULT_MAX_RELIABLE_QUEUE_MSGS,
            HARD_MAX_RELIABLE_QUEUE_MSGS,
            "max_reliable_queue_msgs",
        ))?,
        _max_reliable_queue_bytes: map_bound(resolve_bounded(
            cfg.max_reliable_queue_bytes,
            DEFAULT_MAX_RELIABLE_QUEUE_BYTES,
            HARD_MAX_RELIABLE_QUEUE_BYTES,
            "max_reliable_queue_bytes",
        ))?,
        _max_snapshot_queue_msgs: map_bound(resolve_bounded(
            cfg.max_snapshot_queue_msgs,
            DEFAULT_MAX_SNAPSHOT_QUEUE_MSGS,
            HARD_MAX_SNAPSHOT_QUEUE_MSGS,
            "max_snapshot_queue_msgs",
        ))?,
        _max_snapshot_queue_bytes: map_bound(resolve_bounded(
            cfg.max_snapshot_queue_bytes,
            DEFAULT_MAX_SNAPSHOT_QUEUE_BYTES,
            HARD_MAX_SNAPSHOT_QUEUE_BYTES,
            "max_snapshot_queue_bytes",
        ))?,
    })
}

fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        format!("panic at FFI boundary: {s}")
    } else if let Some(s) = payload.downcast_ref::<String>() {
        format!("panic at FFI boundary: {s}")
    } else {
        "panic at FFI boundary (non-string payload)".to_string()
    }
}

fn lookup_session(handle: McHandle) -> Result<Arc<Mutex<SessionEntry>>, McStatus> {
    let table = handle_table().lock().map_err(|_| {
        set_last_error("internal handle table lock poisoned");
        McStatus::ErrInternal
    })?;
    table.get(handle).ok_or_else(|| {
        set_last_error("invalid, stale, or destroyed handle");
        McStatus::ErrInvalidHandle
    })
}

/// Returns packed native ABI version: `(MC_ABI_MAJOR << 16) | MC_ABI_MINOR`.
#[no_mangle]
pub extern "C" fn mc_abi_version() -> u32 {
    MC_ABI_VERSION
}

/// Creates a new session handle in the validated opaque handle table.
///
/// # Safety
/// - `cfg` must point to a valid, readable `McConfig`.
/// - `out_handle` must point to a valid, writable `McHandle`.
#[no_mangle]
pub unsafe extern "C" fn mc_session_create(
    cfg: *const McConfig,
    out_handle: *mut McHandle,
) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        clear_last_error();
        if out_handle.is_null() {
            set_last_error("out_handle pointer is null");
            return McStatus::ErrNullPtr;
        }
        *out_handle = MC_HANDLE_INVALID;
        if cfg.is_null() {
            set_last_error("cfg pointer is null");
            return McStatus::ErrNullPtr;
        }

        let cfg_ref = &*cfg;
        let validated = match validate_config(cfg_ref) {
            Ok(v) => v,
            Err((status, msg)) => {
                set_last_error(msg);
                return status;
            }
        };

        let core_cfg = CoreConfig {
            role: match validated._role {
                McRole::Host => Role::Host,
                McRole::Guest => Role::Guest,
            },
            mode: match validated._mode {
                McSessionMode::Active => SessionMode::Active,
                McSessionMode::Shadow => SessionMode::Shadow,
            },
            policy: OwnershipPolicy::FirstOccupant,
            session_id: cfg_ref.session_id,
            local_peer_id: (cfg_ref.local_peer_id & 0xFF).max(1) as u8,
            connection_incarnation: cfg_ref.connection_incarnation.max(1),
            max_reliable_queue_msgs: validated._max_reliable_queue_msgs,
            max_reliable_queue_bytes: validated._max_reliable_queue_bytes,
            max_snapshot_queue_msgs: validated._max_snapshot_queue_msgs,
            max_snapshot_queue_bytes: validated._max_snapshot_queue_bytes,
            scene_prepare_timeout_ms: if cfg_ref.scene_prepare_timeout_ms > 0 {
                cfg_ref.scene_prepare_timeout_ms
            } else {
                10_000
            },
            scene_ready_timeout_ms: if cfg_ref.scene_ready_timeout_ms > 0 {
                cfg_ref.scene_ready_timeout_ms
            } else {
                8_000
            },
            scene_active_timeout_ms: if cfg_ref.scene_active_timeout_ms > 0 {
                cfg_ref.scene_active_timeout_ms
            } else {
                30_000
            },
            scene_ending_timeout_ms: if cfg_ref.scene_ending_timeout_ms > 0 {
                cfg_ref.scene_ending_timeout_ms
            } else {
                45_000
            },
        };

        let entry = SessionEntry {
            owner_thread: thread::current().id(),
            poisoned: false,
            config: validated,
            core: SessionState::new(core_cfg),
            pending_output: Vec::new(),
            reliable_queue_peak_bytes: 0,
            snapshot_queue_peak_bytes: 0,
            last_causality_id: 0,
            step_count: 0,
        };

        let mut table = match handle_table().lock() {
            Ok(t) => t,
            Err(_) => {
                set_last_error("internal handle table lock poisoned");
                return McStatus::ErrInternal;
            }
        };

        match table.insert(entry) {
            Ok(handle) => {
                *out_handle = handle;
                McStatus::Ok
            }
            Err(status) => {
                set_last_error("maximum concurrent session handles reached");
                status
            }
        }
    }));

    match result {
        Ok(status) => status as i32,
        Err(payload) => {
            set_last_error(panic_payload_to_string(payload));
            McStatus::ErrPanic as i32
        }
    }
}

/// Destroys a session handle. Stale or double-destroyed tokens return `MC_ERR_INVALID_HANDLE`.
#[no_mangle]
pub extern "C" fn mc_session_destroy(handle: McHandle) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        clear_last_error();
        let mut table = match handle_table().lock() {
            Ok(t) => t,
            Err(_) => {
                set_last_error("internal handle table lock poisoned");
                return McStatus::ErrInternal;
            }
        };
        if table.remove(handle) {
            McStatus::Ok
        } else {
            set_last_error("invalid, stale, or already-destroyed handle");
            McStatus::ErrInvalidHandle
        }
    }));

    match result {
        Ok(status) => status as i32,
        Err(payload) => {
            set_last_error(panic_payload_to_string(payload));
            McStatus::ErrPanic as i32
        }
    }
}

/// Single per-frame batched crossing on the creating (Unity main) thread.
///
/// # Safety
/// - `out_len` must be a valid writable pointer.
/// - If `in_len > 0`, `in_buf` must be valid for `in_len` readable bytes.
/// - If `out_cap > 0`, `out_buf` must be valid for `out_cap` writable bytes.
/// - `in_buf` and `out_buf` must not overlap.
/// - `out_stats`, if non-null, must be a valid writable pointer.
#[no_mangle]
pub unsafe extern "C" fn mc_session_step(
    handle: McHandle,
    now_ms: u64,
    in_buf: *const u8,
    in_len: u32,
    out_buf: *mut u8,
    out_cap: u32,
    out_len: *mut u32,
    out_stats: *mut McStepStats,
) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        clear_last_error();
        let t0 = Instant::now();

        if out_len.is_null() {
            set_last_error("out_len pointer is null");
            return McStatus::ErrNullPtr;
        }
        *out_len = 0;

        if in_len > 0 && in_buf.is_null() {
            set_last_error("in_buf pointer is null with non-zero in_len");
            return McStatus::ErrNullPtr;
        }
        if out_cap > 0 && out_buf.is_null() {
            set_last_error("out_buf pointer is null with non-zero out_cap");
            return McStatus::ErrNullPtr;
        }

        // Release global HandleTable lock immediately after cloning Arc.
        let session_arc = match lookup_session(handle) {
            Ok(arc) => arc,
            Err(status) => return status,
        };

        let mut entry = match session_arc.lock() {
            Ok(guard) => guard,
            Err(_) => {
                set_last_error("session handle is poisoned from a prior panic");
                return McStatus::ErrPoisoned;
            }
        };

        if entry.poisoned {
            set_last_error("session handle is poisoned from a prior panic");
            return McStatus::ErrPoisoned;
        }

        if entry.owner_thread != thread::current().id() {
            set_last_error("mc_session_step called from wrong OS thread");
            return McStatus::ErrWrongThread;
        }

        // If prior step overflowed out_cap, refuse to re-apply in_buf until drained.
        if !entry.pending_output.is_empty() {
            let needed = entry.pending_output.len() as u32;
            *out_len = needed;
            if !out_stats.is_null() {
                *out_stats = McStepStats {
                    reliable_queue_peak_bytes: entry.reliable_queue_peak_bytes,
                    snapshot_queue_peak_bytes: entry.snapshot_queue_peak_bytes,
                    pending_output_bytes: needed,
                    step_duration_us: t0.elapsed().as_micros().min(u32::MAX as u128) as u32,
                    last_causality_id: entry.last_causality_id,
                    ..McStepStats::default()
                };
            }
            set_last_error("pending outbound batch must be drained via mc_session_drain_output");
            return McStatus::ErrBufferTooSmall;
        }

        if in_len > entry.config.max_batch_bytes {
            set_last_error(format!(
                "in_len ({in_len}) exceeds max_batch_bytes ({})",
                entry.config.max_batch_bytes
            ));
            return McStatus::ErrBatchLimit;
        }

        let input_slice: &[u8] = if in_len == 0 {
            &[]
        } else {
            slice::from_raw_parts(in_buf, in_len as usize)
        };

        let mut stats = McStepStats {
            reliable_queue_peak_bytes: entry.reliable_queue_peak_bytes,
            snapshot_queue_peak_bytes: entry.snapshot_queue_peak_bytes,
            last_causality_id: entry.last_causality_id,
            ..McStepStats::default()
        };

        let write_stats = |s: &mut McStepStats| {
            s.step_duration_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
            if !out_stats.is_null() {
                *out_stats = *s;
            }
        };

        // Parse & validate inbound local batch records before allocation.
        let mut core_inputs: Vec<CoreInput> = Vec::new();
        let mut outbound_records: Vec<(u16, u16, Vec<u8>)> = Vec::new();
        if !input_slice.is_empty() {
            if input_slice.len() < 4 {
                stats.drops_decode += 1;
                write_stats(&mut stats);
                set_last_error("truncated inbound batch header (< 4 bytes)");
                return McStatus::ErrDecode;
            }
            let record_count = u32::from_le_bytes([
                input_slice[0],
                input_slice[1],
                input_slice[2],
                input_slice[3],
            ]);
            if record_count > entry.config.max_batch_records {
                write_stats(&mut stats);
                set_last_error(format!(
                    "record_count ({record_count}) exceeds max_batch_records ({})",
                    entry.config.max_batch_records
                ));
                return McStatus::ErrBatchLimit;
            }

            let mut cursor = 4usize;
            for _ in 0..record_count {
                if cursor + 8 > input_slice.len() {
                    stats.drops_decode += 1;
                    write_stats(&mut stats);
                    set_last_error("truncated inbound record header");
                    return McStatus::ErrDecode;
                }
                let kind = u16::from_le_bytes([input_slice[cursor], input_slice[cursor + 1]]);
                let flags = u16::from_le_bytes([input_slice[cursor + 2], input_slice[cursor + 3]]);
                let payload_len = u32::from_le_bytes([
                    input_slice[cursor + 4],
                    input_slice[cursor + 5],
                    input_slice[cursor + 6],
                    input_slice[cursor + 7],
                ]) as usize;
                cursor += 8;

                if cursor
                    .checked_add(payload_len)
                    .map_or(true, |end| end > input_slice.len())
                {
                    stats.drops_decode += 1;
                    write_stats(&mut stats);
                    set_last_error("inbound record payload extends past batch end");
                    return McStatus::ErrDecode;
                }

                let payload = &input_slice[cursor..cursor + payload_len];
                cursor += payload_len;

                if kind == RECORD_KIND_INBOUND_TRANSPORT {
                    if payload_len > entry.config.max_frame_bytes as usize + 4 {
                        stats.drops_decode += 1;
                        write_stats(&mut stats);
                        set_last_error(format!(
                            "raw frame length ({payload_len}) exceeds max_frame_bytes ({})",
                            entry.config.max_frame_bytes
                        ));
                        return McStatus::ErrDecode;
                    }
                    if payload_len < 4 {
                        stats.drops_decode += 1;
                        write_stats(&mut stats);
                        set_last_error("inbound transport record missing 4-byte sender_peer_id");
                        return McStatus::ErrDecode;
                    }
                    let sender_peer_id = u32::from_le_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]) as u8;
                    core_inputs.push(CoreInput::TransportFrame {
                        sender_peer_id,
                        bytes: payload[4..].to_vec(),
                    });
                } else if kind == RECORD_KIND_LOCAL_GAME_EVENT {
                    if payload.is_empty() {
                        stats.drops_decode += 1;
                    } else {
                        let tag = payload[0];
                        let body = &payload[1..];
                        let parse_room_key = |b: &[u8]| -> RoomKey {
                            RoomKey {
                                session_id: u64::from_le_bytes(b[0..8].try_into().unwrap()),
                                run_id: u32::from_le_bytes(b[8..12].try_into().unwrap()),
                                floor_index: u16::from_le_bytes(b[12..14].try_into().unwrap()),
                                room_x: i16::from_le_bytes(b[14..16].try_into().unwrap()),
                                room_y: i16::from_le_bytes(b[16..18].try_into().unwrap()),
                            }
                        };
                        match tag {
                            1 if body.len() == 32 => {
                                let room_key = parse_room_key(&body[0..18]);
                                let observed_owner_peer_id = body[18];
                                let has_gen = body[19] != 0;
                                let gen_val = u32::from_le_bytes(body[20..24].try_into().unwrap());
                                let causality_id = u64::from_le_bytes(body[24..32].try_into().unwrap());
                                core_inputs.push(CoreInput::ShadowObservation(
                                    ShadowObservation::RoomObserved {
                                        room_key,
                                        observed_owner_peer_id,
                                        room_gen_known: if has_gen { Some(gen_val) } else { None },
                                        causality_id,
                                    },
                                ));
                            }
                            2 if body.len() == 40 => {
                                let room_key = parse_room_key(&body[0..18]);
                                let entity_id = u64::from_le_bytes(body[18..26].try_into().unwrap());
                                let observed_hp = f32::from_le_bytes(body[26..30].try_into().unwrap());
                                let observed_alive = body[30] != 0;
                                let identity_known = body[31] != 0;
                                let causality_id = u64::from_le_bytes(body[32..40].try_into().unwrap());
                                core_inputs.push(CoreInput::ShadowObservation(
                                    ShadowObservation::ActorObserved {
                                        room_key,
                                        entity_id,
                                        observed_hp,
                                        observed_alive,
                                        identity_known,
                                        causality_id,
                                    },
                                ));
                            }
                            3 if body.len() == 44 => {
                                let room_key = parse_room_key(&body[0..18]);
                                let entity_id = u64::from_le_bytes(body[18..26].try_into().unwrap());
                                let delta_hp = f32::from_le_bytes(body[26..30].try_into().unwrap());
                                let post_hp = f32::from_le_bytes(body[30..34].try_into().unwrap());
                                let source_peer_id = body[34];
                                let causality_id = u64::from_le_bytes(body[36..44].try_into().unwrap());
                                core_inputs.push(CoreInput::ShadowObservation(
                                    ShadowObservation::DamageObserved {
                                        room_key,
                                        entity_id,
                                        delta_hp,
                                        post_hp,
                                        source_peer_id,
                                        causality_id,
                                    },
                                ));
                            }
                            4 if body.len() == 22 => {
                                let scene_id = u64::from_le_bytes(body[0..8].try_into().unwrap());
                                let observed_active = body[8] != 0;
                                let elapsed_ms = u32::from_le_bytes(body[10..14].try_into().unwrap());
                                let causality_id = u64::from_le_bytes(body[14..22].try_into().unwrap());
                                core_inputs.push(CoreInput::ShadowObservation(
                                    ShadowObservation::SceneObserved {
                                        scene_id,
                                        observed_active,
                                        elapsed_ms,
                                        causality_id,
                                    },
                                ));
                            }
                            5 if body.len() == 18 => {
                                let day_number = u32::from_le_bytes(body[0..4].try_into().unwrap());
                                let day_time_ms = u32::from_le_bytes(body[4..8].try_into().unwrap());
                                let source_peer_id = body[8];
                                let causality_id = u64::from_le_bytes(body[10..18].try_into().unwrap());
                                core_inputs.push(CoreInput::ShadowObservation(
                                    ShadowObservation::ClockObserved {
                                        day_number,
                                        day_time_ms,
                                        source_peer_id,
                                        causality_id,
                                    },
                                ));
                            }
                            6 if body.len() == 10 => {
                                let legacy_kind = u16::from_le_bytes(body[0..2].try_into().unwrap());
                                let causality_id = u64::from_le_bytes(body[2..10].try_into().unwrap());
                                core_inputs.push(CoreInput::ShadowObservation(
                                    ShadowObservation::UnknownLegacyEvent {
                                        legacy_kind,
                                        causality_id,
                                    },
                                ));
                            }
                            _ => {
                                stats.drops_decode += 1;
                            }
                        }
                    }
                } else if kind == RECORD_KIND_TRANSPORT_LIFECYCLE {
                    if payload_len < 8 {
                        stats.drops_decode += 1;
                        write_stats(&mut stats);
                        set_last_error("transport lifecycle record < 8 bytes");
                        return McStatus::ErrDecode;
                    }
                    let ev_kind = payload[0];
                    let peer_id = payload[1];
                    let inc = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                    match ev_kind {
                        1 => core_inputs.push(CoreInput::PeerConnected {
                            peer_id,
                            incarnation: inc,
                        }),
                        2 => core_inputs.push(CoreInput::PeerDisconnected { peer_id }),
                        _ => {
                            stats.drops_decode += 1;
                        }
                    }
                }

                #[cfg(test)]
                if kind == 0xFFFF {
                    entry.poisoned = true;
                    panic!("deliberate ffi test panic");
                }
                #[cfg(test)]
                if kind == 0xFFFE {
                    outbound_records.push((RECORD_KIND_TELEMETRY_SHADOW_DIFF, flags, payload.to_vec()));
                }

                let _ = (flags, payload);
                stats.inputs_processed += 1;
            }

            if cursor != input_slice.len() {
                stats.drops_decode += 1;
                write_stats(&mut stats);
                set_last_error("trailing bytes after inbound batch records");
                return McStatus::ErrDecode;
            }
        }

        let (core_outputs, core_stats) = entry.core.step(now_ms, &core_inputs);
        stats.drops_stale_epoch = stats.drops_stale_epoch.saturating_add(core_stats.drops_stale_epoch);
        stats.drops_future_epoch = stats.drops_future_epoch.saturating_add(core_stats.drops_future_epoch);
        stats.drops_decode = stats.drops_decode.saturating_add(core_stats.drops_decode);
        stats.drops_queue_full = stats.drops_queue_full.saturating_add(core_stats.drops_queue_full);
        stats.drops_duplicate = stats.drops_duplicate.saturating_add(core_stats.drops_duplicate);
        stats.drops_version = stats.drops_version.saturating_add(core_stats.drops_version);
        stats.drops_auth = stats.drops_auth.saturating_add(core_stats.drops_auth);
        stats.reliable_queue_msgs = core_stats.reliable_queue_msgs;
        stats.reliable_queue_bytes = core_stats.reliable_queue_bytes;
        stats.reliable_queue_peak_bytes = core_stats.reliable_queue_peak_bytes;
        stats.snapshot_queue_msgs = core_stats.snapshot_queue_msgs;
        stats.snapshot_queue_bytes = core_stats.snapshot_queue_bytes;
        stats.snapshot_queue_peak_bytes = core_stats.snapshot_queue_peak_bytes;
        stats.last_resync_latency_us = core_stats.last_resync_latency_us;
        entry.reliable_queue_peak_bytes = entry
            .reliable_queue_peak_bytes
            .max(core_stats.reliable_queue_peak_bytes);
        entry.snapshot_queue_peak_bytes = entry
            .snapshot_queue_peak_bytes
            .max(core_stats.snapshot_queue_peak_bytes);

        for out in core_outputs {
            if entry.config._mode == McSessionMode::Shadow && !matches!(out, CoreOutput::ShadowDiff { .. }) {
                continue;
            }
            match out {
                CoreOutput::SendFrame {
                    target_peer_id,
                    channel,
                    bytes,
                } => {
                    let mut rec = Vec::with_capacity(8 + bytes.len());
                    rec.extend_from_slice(&u32::from(target_peer_id).to_le_bytes());
                    rec.push(channel as u8);
                    rec.extend_from_slice(&[0u8; 3]);
                    rec.extend_from_slice(&bytes);
                    outbound_records.push((RECORD_KIND_OUTBOUND_TRANSPORT, 0, rec));
                }
                CoreOutput::Mutation(m) => {
                    let tag: u16 = match m {
                        GameMutation::HandshakeAccepted { .. } => 0x0002,
                        GameMutation::RoomOwnerChanged { .. } => 0x0102,
                        GameMutation::RoomTakeoverApplied { .. } => 0x0103,
                        GameMutation::CombatOutcomeApplied { .. } => 0x0302,
                        GameMutation::PlayerHitNoticeReceived { .. } => 0x0303,
                        GameMutation::PlayerHitConfirmed { .. } => 0x0304,
                        GameMutation::RoomCleared { .. } => 0x0305,
                        GameMutation::SceneSafeAborted { .. } => 0x0507,
                        GameMutation::SceneCommitted { .. } => 0x0506,
                        GameMutation::CultClockUpdated(_) => 0x0601,
                    };
                    outbound_records.push((RECORD_KIND_GAME_MUTATION, tag, Vec::new()));
                }
                CoreOutput::ShadowDiff { kind, causality_id } => {
                    let mut rec = Vec::with_capacity(12);
                    rec.extend_from_slice(&kind.to_le_bytes());
                    rec.extend_from_slice(&0u16.to_le_bytes());
                    rec.extend_from_slice(&causality_id.to_le_bytes());
                    outbound_records.push((RECORD_KIND_TELEMETRY_SHADOW_DIFF, kind, rec));
                }
            }
        }

        entry.step_count += 1;
        entry.last_causality_id = if core_stats.last_causality_id != 0 {
            core_stats.last_causality_id
        } else {
            entry.step_count
        };
        stats.last_causality_id = entry.last_causality_id;

        // Serialize outbound local batch: [record_count: u32 LE] + records.
        let mut total_out_bytes: usize = 4;
        for (_, _, p) in &outbound_records {
            total_out_bytes = total_out_bytes.saturating_add(8).saturating_add(p.len());
        }

        let mut serialized = Vec::with_capacity(total_out_bytes);
        serialized.extend_from_slice(&(outbound_records.len() as u32).to_le_bytes());
        for (kind, flags, p) in outbound_records {
            serialized.extend_from_slice(&kind.to_le_bytes());
            serialized.extend_from_slice(&flags.to_le_bytes());
            serialized.extend_from_slice(&(p.len() as u32).to_le_bytes());
            serialized.extend_from_slice(&p);
            stats.outputs_emitted += 1;
        }

        if serialized.len() > out_cap as usize {
            let needed = serialized.len() as u32;
            entry.pending_output = serialized;
            *out_len = needed;
            stats.pending_output_bytes = needed;
            write_stats(&mut stats);
            set_last_error(format!(
                "out_cap ({out_cap}) too small for outbound batch ({needed} bytes)"
            ));
            return McStatus::ErrBufferTooSmall;
        }

        if !serialized.is_empty() {
            let dst = slice::from_raw_parts_mut(out_buf, serialized.len());
            dst.copy_from_slice(&serialized);
        }
        *out_len = serialized.len() as u32;
        write_stats(&mut stats);
        McStatus::Ok
    }));

    match result {
        Ok(status) => status as i32,
        Err(payload) => {
            set_last_error(panic_payload_to_string(payload));
            McStatus::ErrPanic as i32
        }
    }
}

/// Drains queued outbound bytes after `mc_session_step` returned `MC_ERR_BUFFER_TOO_SMALL`,
/// without re-applying the input batch.
///
/// # Safety
/// - `out_len` must be a valid writable pointer.
/// - If `out_cap > 0`, `out_buf` must be valid for `out_cap` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn mc_session_drain_output(
    handle: McHandle,
    out_buf: *mut u8,
    out_cap: u32,
    out_len: *mut u32,
) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        clear_last_error();
        if out_len.is_null() {
            set_last_error("out_len pointer is null");
            return McStatus::ErrNullPtr;
        }
        *out_len = 0;

        if out_cap > 0 && out_buf.is_null() {
            set_last_error("out_buf pointer is null with non-zero out_cap");
            return McStatus::ErrNullPtr;
        }

        let session_arc = match lookup_session(handle) {
            Ok(arc) => arc,
            Err(status) => return status,
        };

        let mut entry = match session_arc.lock() {
            Ok(guard) => guard,
            Err(_) => {
                set_last_error("session handle is poisoned from a prior panic");
                return McStatus::ErrPoisoned;
            }
        };

        if entry.poisoned {
            set_last_error("session handle is poisoned from a prior panic");
            return McStatus::ErrPoisoned;
        }

        if entry.owner_thread != thread::current().id() {
            set_last_error("mc_session_drain_output called from wrong OS thread");
            return McStatus::ErrWrongThread;
        }

        if entry.pending_output.is_empty() {
            return McStatus::Ok;
        }

        let needed = entry.pending_output.len();
        if needed > out_cap as usize {
            *out_len = needed as u32;
            set_last_error(format!(
                "out_cap ({out_cap}) still too small for pending output ({needed} bytes)"
            ));
            return McStatus::ErrBufferTooSmall;
        }

        let dst = slice::from_raw_parts_mut(out_buf, needed);
        dst.copy_from_slice(&entry.pending_output);
        entry.pending_output.clear();
        *out_len = needed as u32;
        McStatus::Ok
    }));

    match result {
        Ok(status) => status as i32,
        Err(payload) => {
            set_last_error(panic_payload_to_string(payload));
            McStatus::ErrPanic as i32
        }
    }
}

/// Copies the thread-local UTF-8 diagnostic for the last non-OK status into `out_buf`.
///
/// # Safety
/// - `out_len` must be a valid writable pointer.
/// - If `out_cap > 0`, `out_buf` must be valid for `out_cap` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn mc_last_error_utf8(
    out_buf: *mut u8,
    out_cap: u32,
    out_len: *mut u32,
) -> i32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        if out_len.is_null() {
            return McStatus::ErrNullPtr;
        }
        *out_len = 0;

        if out_cap > 0 && out_buf.is_null() {
            return McStatus::ErrNullPtr;
        }

        LAST_ERROR.with(|cell| {
            let msg = cell.borrow();
            let bytes = msg.as_bytes();
            let mut copy_len = bytes.len().min(out_cap as usize);
            while copy_len > 0 && !msg.is_char_boundary(copy_len) {
                copy_len -= 1;
            }
            if copy_len > 0 {
                let dst = slice::from_raw_parts_mut(out_buf, copy_len);
                dst.copy_from_slice(&bytes[..copy_len]);
            }
            *out_len = copy_len as u32;
        });

        McStatus::Ok
    }));

    match result {
        Ok(status) => status as i32,
        Err(_) => McStatus::ErrPanic as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    fn pack_batch(records: &[(u16, u16, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(records.len() as u32).to_le_bytes());
        for (kind, flags, payload) in records {
            buf.extend_from_slice(&kind.to_le_bytes());
            buf.extend_from_slice(&flags.to_le_bytes());
            buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            buf.extend_from_slice(payload);
        }
        buf
    }

    fn read_last_error() -> String {
        let mut buf = [0u8; 512];
        let mut len = 0u32;
        let rc = unsafe { mc_last_error_utf8(buf.as_mut_ptr(), buf.len() as u32, &mut len) };
        assert_eq!(rc, McStatus::Ok as i32);
        String::from_utf8_lossy(&buf[..len as usize]).into_owned()
    }

    #[test]
    fn tv_ffi_01_abi_mismatch_rejected() {
        let mut cfg = McConfig::default();
        cfg.abi_major = MC_ABI_MAJOR + 1;
        let mut handle = 999u64;
        let rc = unsafe { mc_session_create(&cfg, &mut handle) };
        assert_eq!(rc, McStatus::ErrAbiMismatch as i32);
        assert_eq!(handle, MC_HANDLE_INVALID);
        assert!(read_last_error().contains("ABI mismatch"));
    }

    #[test]
    fn tv_ffi_02_null_pointers_rejected() {
        let mut handle = MC_HANDLE_INVALID;
        assert_eq!(
            unsafe { mc_session_create(ptr::null(), &mut handle) },
            McStatus::ErrNullPtr as i32
        );
        let cfg = McConfig::default();
        assert_eq!(
            unsafe { mc_session_create(&cfg, ptr::null_mut()) },
            McStatus::ErrNullPtr as i32
        );
        let mut out_len = 0u32;
        assert_eq!(
            unsafe {
                mc_session_step(
                    MC_HANDLE_INVALID,
                    0,
                    ptr::null(),
                    4,
                    ptr::null_mut(),
                    0,
                    &mut out_len,
                    ptr::null_mut(),
                )
            },
            McStatus::ErrNullPtr as i32
        );
    }

    #[test]
    fn tv_ffi_03_stale_and_double_destroy_safe() {
        let cfg = McConfig::default();
        let mut handle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);
        assert_ne!(handle, MC_HANDLE_INVALID);

        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
        assert_eq!(mc_session_destroy(handle), McStatus::ErrInvalidHandle as i32);

        let mut out = [0u8; 64];
        let mut out_len = 0u32;
        let rc = unsafe {
            mc_session_step(
                handle,
                100,
                ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                ptr::null_mut(),
            )
        };
        assert_eq!(rc, McStatus::ErrInvalidHandle as i32);
    }

    #[test]
    fn tv_ffi_04_overflow_drain_does_not_reapply_input() {
        let cfg = McConfig::default();
        let mut handle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);

        let payload = [0xABu8; 32];
        let in_buf = pack_batch(&[(0xFFFE, 7, &payload)]);
        let mut tiny_out = [0u8; 8];
        let mut out_len = 0u32;
        let mut stats = McStepStats::default();

        let rc = unsafe {
            mc_session_step(
                handle,
                10,
                in_buf.as_ptr(),
                in_buf.len() as u32,
                tiny_out.as_mut_ptr(),
                tiny_out.len() as u32,
                &mut out_len,
                &mut stats,
            )
        };
        assert_eq!(rc, McStatus::ErrBufferTooSmall as i32);
        assert_eq!(out_len, 44);
        assert_eq!(stats.pending_output_bytes, 44);
        assert_eq!(stats.last_causality_id, 1);

        let mut retry_stats = McStepStats::default();
        let rc2 = unsafe {
            mc_session_step(
                handle,
                20,
                in_buf.as_ptr(),
                in_buf.len() as u32,
                tiny_out.as_mut_ptr(),
                tiny_out.len() as u32,
                &mut out_len,
                &mut retry_stats,
            )
        };
        assert_eq!(rc2, McStatus::ErrBufferTooSmall as i32);
        assert_eq!(retry_stats.last_causality_id, 1);

        let mut full_out = [0u8; 64];
        let rc3 = unsafe {
            mc_session_drain_output(handle, full_out.as_mut_ptr(), full_out.len() as u32, &mut out_len)
        };
        assert_eq!(rc3, McStatus::Ok as i32);
        assert_eq!(out_len, 44);
        assert_eq!(&full_out[12..44], &payload);

        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_05_panic_contained_and_handle_poisoned() {
        let cfg = McConfig::default();
        let mut handle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);

        let panic_in = pack_batch(&[(0xFFFF, 0, &[])]);
        let mut out = [0u8; 64];
        let mut out_len = 0u32;

        let rc = unsafe {
            mc_session_step(
                handle,
                1,
                panic_in.as_ptr(),
                panic_in.len() as u32,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                ptr::null_mut(),
            )
        };
        assert_eq!(rc, McStatus::ErrPanic as i32);
        assert!(read_last_error().contains("deliberate ffi test panic"));

        let rc2 = unsafe {
            mc_session_step(
                handle,
                2,
                ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                ptr::null_mut(),
            )
        };
        assert_eq!(rc2, McStatus::ErrPoisoned as i32);

        // Destroy reclaims the poisoned handle cleanly and other handles remain unaffected.
        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_06_wrong_thread_rejected() {
        let cfg = McConfig::default();
        let mut handle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);

        let rc = thread::spawn(move || {
            let mut out = [0u8; 64];
            let mut out_len = 0u32;
            unsafe {
                mc_session_step(
                    handle,
                    1,
                    ptr::null(),
                    0,
                    out.as_mut_ptr(),
                    out.len() as u32,
                    &mut out_len,
                    ptr::null_mut(),
                )
            }
        })
        .join()
        .unwrap();

        assert_eq!(rc, McStatus::ErrWrongThread as i32);
        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_07_batch_and_frame_bounds_enforced() {
        let mut cfg = McConfig::default();
        cfg.max_batch_records = 2;
        cfg.max_frame_bytes = 16;
        let mut handle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);

        let mut out = [0u8; 64];
        let mut out_len = 0u32;

        let too_many = pack_batch(&[(0x0002, 0, &[]), (0x0002, 0, &[]), (0x0002, 0, &[])]);
        let rc = unsafe {
            mc_session_step(
                handle,
                1,
                too_many.as_ptr(),
                too_many.len() as u32,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                ptr::null_mut(),
            )
        };
        assert_eq!(rc, McStatus::ErrBatchLimit as i32);

        let big_frame = pack_batch(&[(RECORD_KIND_INBOUND_TRANSPORT, 0, &[0u8; 21])]);
        let mut stats = McStepStats::default();
        let rc2 = unsafe {
            mc_session_step(
                handle,
                2,
                big_frame.as_ptr(),
                big_frame.len() as u32,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                &mut stats,
            )
        };
        assert_eq!(rc2, McStatus::ErrDecode as i32);
        assert_eq!(stats.drops_decode, 1);

        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_08_struct_layout_and_core_hello_welcome_roundtrip() {
        assert_eq!(std::mem::size_of::<McConfig>(), 88);
        assert_eq!(std::mem::size_of::<McStepStats>(), 80);

        let mut cfg = McConfig::default();
        cfg.role = McRole::Host as u32;
        cfg.mode = McSessionMode::Active as u32;
        cfg.session_id = 777;
        cfg.local_peer_id = 1;
        cfg.connection_incarnation = 1;

        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);

        let mut hello_wire = Vec::new();
        multicult_protocol::encode_frame(
            &multicult_protocol::Message::Hello(multicult_protocol::Hello {
                protocol_minor: 0,
                feature_caps: 1,
                mod_build_hash: 0xABCD,
                game_version: "1.5.15".to_string(),
            }),
            1,
            &mut hello_wire,
        )
        .unwrap();

        let mut rec_payload = Vec::with_capacity(4 + hello_wire.len());
        rec_payload.extend_from_slice(&2u32.to_le_bytes());
        rec_payload.extend_from_slice(&hello_wire);
        let in_batch = pack_batch(&[(RECORD_KIND_INBOUND_TRANSPORT, 0, &rec_payload)]);

        let mut out_buf = vec![0u8; 4096];
        let mut out_len = 0u32;
        let mut stats = McStepStats::default();
        let rc = unsafe {
            mc_session_step(
                handle,
                100,
                in_batch.as_ptr(),
                in_batch.len() as u32,
                out_buf.as_mut_ptr(),
                out_buf.len() as u32,
                &mut out_len,
                &mut stats,
            )
        };
        assert_eq!(rc, McStatus::Ok as i32);
        assert_eq!(stats.inputs_processed, 1);
        assert_eq!(stats.outputs_emitted, 1);
        assert_eq!(stats.drops_decode, 0);
        assert_eq!(stats.drops_version, 0);
        assert_eq!(stats.drops_auth, 0);
        assert!(out_len as usize > 20);
        let rec_count = u32::from_le_bytes([out_buf[0], out_buf[1], out_buf[2], out_buf[3]]);
        assert_eq!(rec_count, 1);
        let out_kind = u16::from_le_bytes([out_buf[4], out_buf[5]]);
        assert_eq!(out_kind, RECORD_KIND_OUTBOUND_TRANSPORT);
        let out_plen = u32::from_le_bytes([out_buf[8], out_buf[9], out_buf[10], out_buf[11]]) as usize;
        let frame_bytes = &out_buf[12 + 8..12 + out_plen];
        let (_hdr, msg) = multicult_protocol::decode_frame(frame_bytes).unwrap();
        assert!(matches!(
            msg,
            multicult_protocol::Message::Welcome(multicult_protocol::Welcome {
                accepted: true,
                assigned_peer_id: 2,
                assigned_incarnation: 1,
                session_id: 777,
                ..
            })
        ));

        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_09_cross_thread_destroy_and_slot_retirement() {
        let cfg = McConfig::default();
        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(unsafe { mc_session_create(&cfg, &mut handle) }, McStatus::Ok as i32);

        // Thread-safe destroy from another OS thread (simulating C# GC finalizer thread)
        let destroy_rc = thread::spawn(move || mc_session_destroy(handle))
            .join()
            .unwrap();
        assert_eq!(destroy_rc, McStatus::Ok as i32);
        assert_eq!(mc_session_destroy(handle), McStatus::ErrInvalidHandle as i32);

        // Generation exhaustion retires the slot instead of wrapping/reusing generation 1
        let mut table = HandleTable::new();
        table.slots[0].generation = u32::MAX;
        let entry = SessionEntry {
            owner_thread: thread::current().id(),
            poisoned: false,
            config: validate_config(&cfg).unwrap(),
            core: SessionState::new(CoreConfig::default()),
            pending_output: Vec::new(),
            reliable_queue_peak_bytes: 0,
            snapshot_queue_peak_bytes: 0,
            last_causality_id: 0,
            step_count: 0,
        };
        let h_max = table.insert(entry).unwrap();
        assert_eq!((h_max & 0xFFFF_FFFF) as usize, 0);
        assert!(table.remove(h_max));
        assert!(table.slots[0].retired, "exhausted slot must be permanently retired");

        let entry2 = SessionEntry {
            owner_thread: thread::current().id(),
            poisoned: false,
            config: validate_config(&cfg).unwrap(),
            core: SessionState::new(CoreConfig::default()),
            pending_output: Vec::new(),
            reliable_queue_peak_bytes: 0,
            snapshot_queue_peak_bytes: 0,
            last_causality_id: 0,
            step_count: 0,
        };
        let h_next = table.insert(entry2).unwrap();
        assert_ne!((h_next & 0xFFFF_FFFF) as usize, 0, "retired slot 0 must never be reused");
    }
    #[test]
    fn tv_ffi_10_active_mode_non_empty_outbound_overflow_and_drain() {
        let mut cfg = McConfig::default();
        cfg.role = McRole::Host as u32;
        cfg.mode = McSessionMode::Active as u32;
        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(
            unsafe { mc_session_create(&cfg, &mut handle) },
            McStatus::Ok as i32
        );

        let mut hello_wire = Vec::new();
        multicult_protocol::encode_frame(
            &multicult_protocol::Message::Hello(multicult_protocol::Hello {
                protocol_minor: 0,
                feature_caps: 0,
                mod_build_hash: 0xBEEF,
                game_version: "1.5.15".to_string(),
            }),
            1,
            &mut hello_wire,
        )
        .unwrap();
        let mut in_payload = Vec::with_capacity(4 + hello_wire.len());
        in_payload.extend_from_slice(&2u32.to_le_bytes());
        in_payload.extend_from_slice(&hello_wire);
        let in_batch = pack_batch(&[(RECORD_KIND_INBOUND_TRANSPORT, 0, &in_payload)]);

        let mut tiny_out = [0u8; 16];
        let mut out_len: u32 = 999;
        let mut stats = McStepStats::default();
        let st = unsafe {
            mc_session_step(
                handle,
                1000,
                in_batch.as_ptr(),
                in_batch.len() as u32,
                tiny_out.as_mut_ptr(),
                tiny_out.len() as u32,
                &mut out_len,
                &mut stats,
            )
        };
        assert_eq!(st, McStatus::ErrBufferTooSmall as i32);
        assert!(out_len > tiny_out.len() as u32, "ErrBufferTooSmall reports required byte count");

        let mut full_out = [0u8; 4096];
        let mut drained_len: u32 = 0;
        assert_eq!(
            unsafe {
                mc_session_drain_output(
                    handle,
                    full_out.as_mut_ptr(),
                    full_out.len() as u32,
                    &mut drained_len,
                )
            },
            McStatus::Ok as i32
        );
        assert_eq!(drained_len, out_len);
        let rec_count = u32::from_le_bytes(full_out[0..4].try_into().unwrap());
        assert!(rec_count >= 1);
        let mut cursor = 4usize;
        let mut saw_welcome = false;
        for _ in 0..rec_count {
            let kind = u16::from_le_bytes(full_out[cursor..cursor + 2].try_into().unwrap());
            let len =
                u32::from_le_bytes(full_out[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
            let body = &full_out[cursor + 8..cursor + 8 + len];
            cursor += 8 + len;
            if kind == RECORD_KIND_OUTBOUND_TRANSPORT {
                let (_hdr, msg) = multicult_protocol::decode_frame(&body[8..]).unwrap();
                if matches!(msg, multicult_protocol::Message::Welcome(_)) {
                    saw_welcome = true;
                }
            }
        }
        assert!(
            saw_welcome,
            "drained active-mode overflow batch must contain Welcome frame"
        );

        let mut second_len: u32 = 999;
        assert_eq!(
            unsafe {
                mc_session_drain_output(
                    handle,
                    full_out.as_mut_ptr(),
                    full_out.len() as u32,
                    &mut second_len,
                )
            },
            McStatus::Ok as i32
        );
        assert_eq!(second_len, 0);
        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_11_shadow_mode_ffi_replay_diffs_and_zero_side_effects() {
        let mut cfg = McConfig::default();
        cfg.role = McRole::Host as u32;
        cfg.mode = McSessionMode::Shadow as u32;
        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(
            unsafe { mc_session_create(&cfg, &mut handle) },
            McStatus::Ok as i32
        );

        let mut obs_unknown = vec![6u8];
        obs_unknown.extend_from_slice(&0x0077u16.to_le_bytes());
        obs_unknown.extend_from_slice(&9001u64.to_le_bytes());

        let mut obs_scene = vec![4u8];
        obs_scene.extend_from_slice(&77u64.to_le_bytes());
        obs_scene.push(1);
        obs_scene.push(0);
        obs_scene.extend_from_slice(&90_000u32.to_le_bytes());
        obs_scene.extend_from_slice(&9002u64.to_le_bytes());

        let mut bad_transport = Vec::new();
        bad_transport.extend_from_slice(&2u32.to_le_bytes());
        bad_transport.extend_from_slice(&[0u8; 4]);
        bad_transport.extend_from_slice(&[0xBA, 0xAD, 0xF0, 0x0D]);

        let in_batch = pack_batch(&[
            (RECORD_KIND_LOCAL_GAME_EVENT, 0, &obs_unknown),
            (RECORD_KIND_LOCAL_GAME_EVENT, 0, &obs_scene),
            (RECORD_KIND_INBOUND_TRANSPORT, 0, &bad_transport),
        ]);
        let mut out_buf = [0u8; 4096];
        let mut out_len: u32 = 0;
        let mut stats = McStepStats::default();
        assert_eq!(
            unsafe {
                mc_session_step(
                    handle,
                    2000,
                    in_batch.as_ptr(),
                    in_batch.len() as u32,
                    out_buf.as_mut_ptr(),
                    out_buf.len() as u32,
                    &mut out_len,
                    &mut stats,
                )
            },
            McStatus::Ok as i32
        );
        assert!(stats.drops_decode >= 1);
        let rec_count = u32::from_le_bytes(out_buf[0..4].try_into().unwrap());
        assert_eq!(rec_count, 2);
        let mut cursor = 4usize;
        for _ in 0..rec_count {
            let kind = u16::from_le_bytes(out_buf[cursor..cursor + 2].try_into().unwrap());
            let len =
                u32::from_le_bytes(out_buf[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
            assert_eq!(
                kind, RECORD_KIND_TELEMETRY_SHADOW_DIFF,
                "Shadow mode must ONLY emit TelemetryShadowDiff (0x1003), never outbound frames or mutations"
            );
            cursor += 8 + len;
        }
        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_12_shadow_mode_ingests_raw_legacy_relay_payload_via_inbound_transport() {
        let mut cfg = McConfig::default();
        cfg.role = McRole::Host as u32;
        cfg.mode = McSessionMode::Shadow as u32;
        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(
            unsafe { mc_session_create(&cfg, &mut handle) },
            McStatus::Ok as i32
        );

        // Matches ShadowSessionRunner.cs InboundTransport (0x0001): [fromPeerId:u32 LE][raw CoopSync payload]
        let place_str = b"Dungeon1#1.1.0@2,3";
        let mut payload = Vec::new();
        payload.extend_from_slice(&2u32.to_le_bytes());
        payload.push(3u8); // CoopSync.Kind::Place
        payload.push(place_str.len() as u8);
        payload.extend_from_slice(place_str);
        payload.push(1u8);

        let in_batch = pack_batch(&[(RECORD_KIND_INBOUND_TRANSPORT, 0, &payload)]);
        let mut out_buf = [0u8; 4096];
        let mut out_len: u32 = 0;
        let mut stats = McStepStats::default();
        assert_eq!(
            unsafe {
                mc_session_step(
                    handle,
                    3000,
                    in_batch.as_ptr(),
                    in_batch.len() as u32,
                    out_buf.as_mut_ptr(),
                    out_buf.len() as u32,
                    &mut out_len,
                    &mut stats,
                )
            },
            McStatus::Ok as i32
        );
        assert_eq!(stats.drops_decode, 0);
        let rec_count = u32::from_le_bytes(out_buf[0..4].try_into().unwrap());
        assert_eq!(rec_count, 1);
        let kind = u16::from_le_bytes(out_buf[4..6].try_into().unwrap());
        assert_eq!(kind, RECORD_KIND_TELEMETRY_SHADOW_DIFF);
        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }

    #[test]
    fn tv_ffi_13_ffi_boundary_noop_vs_shadow_10k_step_latency_and_zero_side_effects() {
        const N: usize = 10_000;
        let mut cfg = McConfig::default();
        cfg.role = McRole::Host as u32;
        cfg.mode = McSessionMode::Shadow as u32;
        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(
            unsafe { mc_session_create(&cfg, &mut handle) },
            McStatus::Ok as i32
        );

        let empty_batch = pack_batch(&[]);
        let place_str = b"Dungeon1#1.1.0@2,3";
        let mut legacy_place = Vec::new();
        legacy_place.extend_from_slice(&2u32.to_le_bytes());
        legacy_place.push(3u8);
        legacy_place.push(place_str.len() as u8);
        legacy_place.extend_from_slice(place_str);
        legacy_place.push(1u8);

        let mut obs_scene = vec![4u8];
        obs_scene.extend_from_slice(&77u64.to_le_bytes());
        obs_scene.push(1);
        obs_scene.push(0);
        obs_scene.extend_from_slice(&1_500u32.to_le_bytes());
        obs_scene.extend_from_slice(&42u64.to_le_bytes());

        let shadow_batch = pack_batch(&[
            (RECORD_KIND_INBOUND_TRANSPORT, 0, &legacy_place),
            (RECORD_KIND_LOCAL_GAME_EVENT, 0, &obs_scene),
        ]);

        let mut out_buf = [0u8; 4096];
        let mut out_len: u32 = 0;
        let mut stats = McStepStats::default();

        let mut noop_ns = Vec::with_capacity(N);
        for i in 0..N {
            let t0 = Instant::now();
            let rc = unsafe {
                mc_session_step(
                    handle,
                    1_000 + i as u64,
                    empty_batch.as_ptr(),
                    empty_batch.len() as u32,
                    out_buf.as_mut_ptr(),
                    out_buf.len() as u32,
                    &mut out_len,
                    &mut stats,
                )
            };
            let dt = t0.elapsed().as_nanos() as u64;
            assert_eq!(rc, McStatus::Ok as i32);
            assert_eq!(u32::from_le_bytes(out_buf[0..4].try_into().unwrap()), 0);
            noop_ns.push(dt);
        }

        let mut shadow_ns = Vec::with_capacity(N);
        let mut total_diffs: u64 = 0;
        let mut max_rel_q: u32 = 0;
        let mut max_snap_q: u32 = 0;
        for i in 0..N {
            let t0 = Instant::now();
            let rc = unsafe {
                mc_session_step(
                    handle,
                    20_000 + i as u64,
                    shadow_batch.as_ptr(),
                    shadow_batch.len() as u32,
                    out_buf.as_mut_ptr(),
                    out_buf.len() as u32,
                    &mut out_len,
                    &mut stats,
                )
            };
            let dt = t0.elapsed().as_nanos() as u64;
            assert_eq!(rc, McStatus::Ok as i32);
            assert_eq!(stats.drops_decode, 0);
            max_rel_q = max_rel_q.max(stats.reliable_queue_bytes);
            max_snap_q = max_snap_q.max(stats.snapshot_queue_bytes);
            let rec_count = u32::from_le_bytes(out_buf[0..4].try_into().unwrap());
            assert!(rec_count >= 1);
            let mut cursor = 4usize;
            for _ in 0..rec_count {
                let kind = u16::from_le_bytes(out_buf[cursor..cursor + 2].try_into().unwrap());
                let len = u32::from_le_bytes(out_buf[cursor + 4..cursor + 8].try_into().unwrap())
                    as usize;
                assert_eq!(kind, RECORD_KIND_TELEMETRY_SHADOW_DIFF);
                total_diffs += 1;
                cursor += 8 + len;
            }
            shadow_ns.push(dt);
        }

        noop_ns.sort_unstable();
        shadow_ns.sort_unstable();
        let pct = |v: &[u64], p: usize| -> f64 { v[(v.len() * p / 100).min(v.len() - 1)] as f64 / 1000.0 };
        println!(
            "FFI_BENCH_L0 N={} noop_us(p50={:.3},p95={:.3},p99={:.3},max={:.3}) shadow_2rec_us(p50={:.3},p95={:.3},p99={:.3},max={:.3}) diffs={} q_hwm_B(rel={},snap={})",
            N,
            pct(&noop_ns, 50), pct(&noop_ns, 95), pct(&noop_ns, 99), *noop_ns.last().unwrap() as f64 / 1000.0,
            pct(&shadow_ns, 50), pct(&shadow_ns, 95), pct(&shadow_ns, 99), *shadow_ns.last().unwrap() as f64 / 1000.0,
            total_diffs, max_rel_q, max_snap_q
        );
        assert_eq!(max_rel_q, 0);
        assert_eq!(max_snap_q, 0);
        assert_eq!(total_diffs, (N as u64) * 2);
        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }


    #[test]
    fn tv_ffi_14_shadow_legacy_slice2_scenes_clock_recruit_over_abi() {
        let mut cfg = McConfig::default();
        cfg.role = McRole::Host as u32;
        cfg.mode = McSessionMode::Shadow as u32;
        cfg.session_id = 0x511C_E2FF;
        let mut handle: McHandle = MC_HANDLE_INVALID;
        assert_eq!(
            unsafe { mc_session_create(&cfg, &mut handle) },
            McStatus::Ok as i32
        );

        let mut cult_time = Vec::new();
        cult_time.extend_from_slice(&2u32.to_le_bytes());
        cult_time.push(28u8);
        cult_time.extend_from_slice(&7i32.to_le_bytes());
        cult_time.extend_from_slice(&2i32.to_le_bytes());
        cult_time.extend_from_slice(&30.0f32.to_le_bytes());

        let mut recruit = Vec::new();
        recruit.extend_from_slice(&2u32.to_le_bytes());
        recruit.push(43u8);
        recruit.push(1u8);
        recruit.extend_from_slice(&99i32.to_le_bytes());

        let mut scene_hold = Vec::new();
        scene_hold.extend_from_slice(&2u32.to_le_bytes());
        scene_hold.push(51u8);
        scene_hold.push(4u8);
        scene_hold.extend_from_slice(b"Base");
        scene_hold.push(1u8);

        let in_buf = pack_batch(&[
            (RECORD_KIND_INBOUND_TRANSPORT, 0, &cult_time),
            (RECORD_KIND_INBOUND_TRANSPORT, 0, &recruit),
            (RECORD_KIND_INBOUND_TRANSPORT, 0, &scene_hold),
        ]);

        let mut out_buf = [0u8; 4096];
        let mut out_len: u32 = 0;
        let mut stats = McStepStats::default();
        assert_eq!(
            unsafe {
                mc_session_step(
                    handle,
                    4000,
                    in_buf.as_ptr(),
                    in_buf.len() as u32,
                    out_buf.as_mut_ptr(),
                    out_buf.len() as u32,
                    &mut out_len,
                    &mut stats,
                )
            },
            McStatus::Ok as i32
        );

        let count = u32::from_le_bytes([out_buf[0], out_buf[1], out_buf[2], out_buf[3]]);
        assert_eq!(count, 4, "expected 4 shadow diff records");
        let mut off = 4usize;
        let mut kinds = Vec::new();
        while off < out_len as usize {
            let rec_kind = u16::from_le_bytes([out_buf[off], out_buf[off + 1]]);
            let rec_len = u32::from_le_bytes([
                out_buf[off + 4],
                out_buf[off + 5],
                out_buf[off + 6],
                out_buf[off + 7],
            ]) as usize;
            assert_eq!(
                rec_kind, RECORD_KIND_TELEMETRY_SHADOW_DIFF,
                "Shadow FFI must only emit 0x1003 diffs"
            );
            assert_eq!(rec_len, 12);
            let diff_kind = u16::from_le_bytes([out_buf[off + 8], out_buf[off + 9]]);
            kinds.push(diff_kind);
            off += 8 + rec_len;
        }
        assert!(kinds.contains(&0x0006), "expected CLOCK_DIVERGENCE (0x0006), got {kinds:?}");
        assert!(kinds.contains(&0x0001), "expected UNKNOWN_IDENTITY (0x0001), got {kinds:?}");
        assert!(kinds.contains(&0x0004), "expected OWNER_DIVERGENCE (0x0004), got {kinds:?}");
        assert!(kinds.contains(&0x0005), "expected SCENE_MISMATCH_OR_STALL (0x0005), got {kinds:?}");

        assert_eq!(mc_session_destroy(handle), McStatus::Ok as i32);
    }
}
