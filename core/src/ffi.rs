//! S3a C ABI (docs/spec/c-abi.md §1) over `engine::Engine`; declarations in `core/include/shanjie.h`.
//! R2: every export runs under `catch_unwind` with a silent panic hook; errors are codes only, never text.
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(panic = "abort")]
compile_error!("C ABI requires panic=unwind");

use crate::engine::{Engine, EngineError, Key, KeyKind, Layout, Output, PredJob, PredResult, RerankJob, RerankResult, ResetMode, Shared, PACK_ALL};
use crate::lm::Profile;
use crate::tinylm::RerankLevel;
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;
use std::sync::{Mutex, Once, PoisonError};

pub const SHANJIE_OK: i32 = 0;
pub const SHANJIE_ERR_NULL: i32 = 1;
pub const SHANJIE_ERR_INVALID: i32 = 2;
pub const SHANJIE_ERR_LOAD: i32 = 3;
pub const SHANJIE_ERR_INTERNAL: i32 = 4;
/// docs/spec/semantic-rerank.md §7: `shanjie_engine_rerank_apply` changed nothing (stale, not run, already applied, every stretch kept its first);
/// docs/spec/prediction.md §12.3: so does `shanjie_engine_pred_apply` (stale, not run, already applied, the row not owed any more).
pub const SHANJIE_NO_CHANGE: i32 = 5;

/// Holds a typed character, so no `Debug` (R2).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShanjieKey {
    pub kind: u32,
    pub ch: u32,
    pub modifiers: u32,
}

#[repr(C)]
pub struct ShanjieOutput {
    pub handled: i32,
    pub commit: *const c_char,
    pub preedit: *const c_char,
    pub cursor_utf16: u32,
    pub candidate_count: u32,
    pub candidates: *const *const c_char,
    pub candidate_selected: i32,
    pub candidate_columns: u32,
    pub candidate_first: u32,
    pub candidate_total: u32,
    /// Appended last (docs/spec/macos-shell.md §8.6.2): 0 horizontal or none, 1 vertical candidate window, 2 vertical prediction row.
    pub candidate_vertical: u32,
    /// Appended last (docs/spec/english-mixed.md §4.6): the open English run in `preedit`, UTF-16 start and length; both 0 without a run.
    pub english_run_utf16_start: u32,
    pub english_run_utf16_len: u32,
    /// Appended last (docs/spec/windows-tip.md §3.10, §4.4): the active word/span in `preedit`, UTF-16 start and length; both 0 when empty.
    pub active_span_utf16_start: u32,
    pub active_span_utf16_len: u32,
}

/// Opaque to C.
pub struct ShanjieEngine(Engine);

/// Opaque to C (docs/spec/semantic-rerank.md §7): a rerank job and the result `shanjie_rerank_run` leaves in it, taken by the first apply.
/// The job and the result are owned data only (no engine borrow), so the job outlives the engine. Holds candidate text: no
/// `Debug`. Only shared references are ever made to it, and the result sits behind the mutex, so even a shell that broke the
/// one-thread-at-a-time rule could not race on the result.
pub struct ShanjieRerankJob {
    job: RerankJob,
    result: Mutex<Option<RerankResult>>,
}

// Send and Sync from the field types, never from an `unsafe impl`.
const _: () = {
    fn send_sync<T: Send + Sync>() {}
    #[allow(dead_code)]
    fn assertion() {
        send_sync::<ShanjieRerankJob>();
        send_sync::<ShanjiePredJob>();
    }
};

/// Opaque to C (docs/spec/prediction.md §12.6): a prediction row's job and the result `shanjie_pred_run` leaves in it, taken by the first apply. Owned data
/// only, like `ShanjieRerankJob`, so the job outlives the engine; holds typed text: no `Debug`.
pub struct ShanjiePredJob {
    job: PredJob,
    result: Mutex<Option<PredResult>>,
}

/// Opaque to C (docs/spec/c-abi.md §5.4): the parts of an engine a new engine can reuse (`shanjie_engine_share`, `shanjie_engine_new_shared`).
/// Owned data only (no engine borrow, no user input), never changed after it is made, so it outlives the engine and several `new_shared`
/// calls may read it. No `Debug`: it holds the data folder's path, which no log may carry.
pub struct ShanjieShared(Shared);

// Send and Sync from the field types (an `Arc` of the model and tables, a path), never from a new `unsafe impl`: the only one beneath them is
// `mmap::Mapped`'s (read-only maps of the n-gram model and its side files, the colloquial table and the .sjtl,
// docs/spec/c-abi.md §5.4); the small model's purgeable slabs (Apple)
// are Send and Sync from their `Mutex` of plain integers.
const _: () = {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    #[allow(dead_code)]
    fn assertion() {
        send_sync::<ShanjieShared>();
        send::<Engine>();
    }
};

/// What a `*mut ShanjieOutput` really points to: the C struct first (repr(C) => offset 0), then the
/// buffers it points into. Moving a CString / Vec does not move its heap buffer.
#[repr(C)]
struct OwnedOutput {
    out: ShanjieOutput,
    _strings: Vec<CString>,
    _ptrs: Vec<*const c_char>,
}

fn quiet_panics() {
    static ONCE: Once = Once::new();
    #[cfg(test)]
    if std::env::var_os(tests::DEFAULT_HOOK_ENV).is_some() {
        return; // positive control only (docs/spec/c-abi.md §9)
    }
    ONCE.call_once(|| std::panic::set_hook(Box::new(|_| {})));
}

/// Silent hook + catch_unwind; a panic becomes code 4.
fn guard(f: impl FnOnce() -> i32) -> i32 {
    quiet_panics();
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(SHANJIE_ERR_INTERNAL)
}

/// Sets `*out = NULL` when `out` is non-NULL; false when `out` is NULL.
///
/// # Safety
/// `out` is NULL or valid for one pointer write.
unsafe fn clear_out<T>(out: *mut *mut T) -> bool {
    if out.is_null() {
        return false;
    }
    // SAFETY: non-NULL and writable per the caller contract (docs/spec/c-abi.md §1).
    unsafe { *out = ptr::null_mut() };
    true
}

fn to_key(k: ShanjieKey) -> Option<Key> {
    let kind = KeyKind::from_code(k.kind)?;
    let ch = if kind == KeyKind::Char { char::from_u32(k.ch)? } else { '\0' };
    Some(Key { kind, ch, modifiers: k.modifiers })
}

/// Copies an engine output into C-owned memory; `None` when a string holds an interior NUL.
fn to_c(o: Output) -> Option<*mut ShanjieOutput> {
    let mut strings = Vec::with_capacity(2 + o.candidates.len());
    strings.push(CString::new(o.commit).ok()?);
    strings.push(CString::new(o.preedit).ok()?);
    for c in o.candidates {
        strings.push(CString::new(c).ok()?);
    }
    let ptrs: Vec<*const c_char> = strings[2..].iter().map(|s| s.as_ptr()).collect();
    let out = ShanjieOutput {
        handled: o.handled as i32,
        commit: strings[0].as_ptr(),
        preedit: strings[1].as_ptr(),
        cursor_utf16: o.cursor_utf16,
        candidate_count: u32::try_from(ptrs.len()).ok()?,
        candidates: if ptrs.is_empty() { ptr::null() } else { ptrs.as_ptr() },
        candidate_selected: match o.selected {
            Some(s) => i32::try_from(s).ok()?,
            None => -1,
        },
        candidate_columns: o.columns,
        candidate_first: o.first,
        candidate_total: o.total,
        candidate_vertical: o.vertical,
        english_run_utf16_start: o.english_run_utf16_start,
        english_run_utf16_len: o.english_run_utf16_len,
        active_span_utf16_start: o.active_span_utf16_start,
        active_span_utf16_len: o.active_span_utf16_len,
    };
    Some(Box::into_raw(Box::new(OwnedOutput { out, _strings: strings, _ptrs: ptrs })).cast())
}

/// # Safety
/// `out` is NULL or valid for one pointer write; `o` came from the engine.
unsafe fn emit(o: Output, out: *mut *mut ShanjieOutput) -> i32 {
    match to_c(o) {
        Some(p) => {
            // SAFETY: `out` was checked non-NULL by `clear_out` in the caller.
            unsafe { *out = p };
            SHANJIE_OK
        }
        None => SHANJIE_ERR_INTERNAL,
    }
}

/// docs/spec/c-abi.md §1: after code 4 the engine is reset (discard). A panic inside the reset itself is swallowed.
///
/// # Safety
/// `engine` is NULL or a live handle from `shanjie_engine_new`.
unsafe fn discard(engine: *mut ShanjieEngine) {
    if engine.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        e.reset(ResetMode::Discard);
    }));
}

/// # Safety
/// `data_dir` is NULL or a NUL-terminated string; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_new(
    data_dir: *const c_char,
    layout: u32,
    out: *mut *mut ShanjieEngine,
) -> i32 {
    // SAFETY: forwarded caller contract; mask 0 ignores the NULL packs_dir.
    unsafe { shanjie_engine_new_packs(data_dir, layout, std::ptr::null(), 0, out) }
}

/// Like `shanjie_engine_new`, with word packs (docs/spec/lexicon-and-packs.md §4.1, §4.2): `packs_dir` holds the pack
/// files and `packs` is the bit mask of the packs to enable (bit 0 ACG, bit 2 IT). Mask 0 ignores `packs_dir` (may be
/// NULL) and is exactly `shanjie_engine_new`. A pack whose file is missing contributes nothing. A bit outside
/// the known ones returns 2.
///
/// # Safety
/// `data_dir` is NULL or a NUL-terminated string; `packs_dir` is NULL (mask 0 only) or a NUL-terminated
/// string; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_new_packs(
    data_dir: *const c_char,
    layout: u32,
    packs_dir: *const c_char,
    packs: u32,
    out: *mut *mut ShanjieEngine,
) -> i32 {
    guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || data_dir.is_null() || (packs != 0 && packs_dir.is_null()) {
            return SHANJIE_ERR_NULL;
        }
        let layout = match layout {
            0 => Layout::Standard,
            1 => Layout::Eten,
            _ => return SHANJIE_ERR_INVALID,
        };
        if packs & !PACK_ALL != 0 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: non-NULL, NUL-terminated per the caller contract.
        let Ok(dir) = unsafe { CStr::from_ptr(data_dir) }.to_str() else {
            return SHANJIE_ERR_INVALID;
        };
        let pdir = if packs == 0 {
            None
        } else {
            // SAFETY: non-NULL (checked above), NUL-terminated per the caller contract.
            let Ok(p) = unsafe { CStr::from_ptr(packs_dir) }.to_str() else {
                return SHANJIE_ERR_INVALID;
            };
            Some((Path::new(p), packs))
        };
        match Engine::new_with_packs(Path::new(dir), layout, pdir) {
            Ok(e) => {
                // SAFETY: `out` checked non-NULL above.
                unsafe { *out = Box::into_raw(Box::new(ShanjieEngine(e))) };
                SHANJIE_OK
            }
            Err(EngineError::LoadFailed) => SHANJIE_ERR_LOAD,
            Err(EngineError::Internal) => SHANJIE_ERR_INTERNAL,
        }
    })
}

/// docs/spec/c-abi.md §5.4: takes the reusable parts of `engine` (only `Arc`s are copied, no file is read). Call it on the engine's own thread.
/// 1 for NULL; 3 when the engine has no n-gram model loaded (nothing to share); `*out` is NULL on any non-zero code. The caller frees the handle
/// with `shanjie_shared_free` exactly once.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_share(engine: *mut ShanjieEngine, out: *mut *mut ShanjieShared) -> i32 {
    guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, on its own thread (docs/spec/c-abi.md §5.2).
        let Some(s) = unsafe { &(*engine).0 }.share() else {
            return SHANJIE_ERR_LOAD;
        };
        // SAFETY: `out` checked non-NULL above.
        unsafe { *out = Box::into_raw(Box::new(ShanjieShared(s))) };
        SHANJIE_OK
    })
}

/// docs/spec/c-abi.md §5.4: `shanjie_engine_new_packs` (the data folder is the source engine's) followed by `load_lm`, `load_tinylm` and
/// `load_colloquial`, with the parts of `shared` in place of what those read. Any thread. Every step must succeed: any failure returns
/// non-zero with `*out` NULL and no engine. Codes as `shanjie_engine_new_packs` (1, 2, 3, 4).
///
/// # Safety
/// `shared` is NULL or a handle from `shanjie_engine_share` not yet freed and not freed while this call runs; `packs_dir` is NULL (mask 0 only) or
/// a NUL-terminated string; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_new_shared(
    shared: *const ShanjieShared,
    layout: u32,
    packs_dir: *const c_char,
    packs: u32,
    out: *mut *mut ShanjieEngine,
) -> i32 {
    guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || shared.is_null() || (packs != 0 && packs_dir.is_null()) {
            return SHANJIE_ERR_NULL;
        }
        let layout = match layout {
            0 => Layout::Standard,
            1 => Layout::Eten,
            _ => return SHANJIE_ERR_INVALID,
        };
        if packs & !PACK_ALL != 0 {
            return SHANJIE_ERR_INVALID;
        }
        let pdir = if packs == 0 {
            None
        } else {
            // SAFETY: non-NULL (checked above), NUL-terminated per the caller contract.
            let Ok(p) = unsafe { CStr::from_ptr(packs_dir) }.to_str() else {
                return SHANJIE_ERR_INVALID;
            };
            Some((Path::new(p), packs))
        };
        // SAFETY: live handle per the caller contract; a shared reference only.
        match Engine::new_shared(unsafe { &(*shared).0 }, layout, pdir) {
            Ok(e) => {
                // SAFETY: `out` checked non-NULL above.
                unsafe { *out = Box::into_raw(Box::new(ShanjieEngine(e))) };
                SHANJIE_OK
            }
            Err(EngineError::LoadFailed) => SHANJIE_ERR_LOAD,
            Err(EngineError::Internal) => SHANJIE_ERR_INTERNAL,
        }
    })
}

/// Any thread; NULL does nothing. Only after every `shanjie_engine_new_shared` that uses it has returned.
///
/// # Safety
/// `shared` is NULL or a handle from `shanjie_engine_share` not yet freed, not in use by another call.
#[no_mangle]
pub unsafe extern "C" fn shanjie_shared_free(shared: *mut ShanjieShared) {
    guard(|| {
        if !shared.is_null() {
            // SAFETY: allocated by `Box::into_raw` in `shanjie_engine_share`, freed once (header).
            drop(unsafe { Box::from_raw(shared) });
        }
        SHANJIE_OK
    });
}

/// # Safety
/// `engine` is NULL or a handle from `shanjie_engine_new` not yet freed.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_free(engine: *mut ShanjieEngine) {
    guard(|| {
        if !engine.is_null() {
            // SAFETY: allocated by `Box::into_raw` in `shanjie_engine_new`, freed once (docs/spec/c-abi.md §1).
            drop(unsafe { Box::from_raw(engine) });
        }
        SHANJIE_OK
    });
}

/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_key(
    engine: *mut ShanjieEngine,
    key: ShanjieKey,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        let Some(k) = to_key(key) else { return SHANJIE_ERR_INVALID };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.key(k) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/keys-and-composition.md §4.3 mouse pick: chooses `candidate_first + index` of the last output through the same
/// `choose()` as Enter; with the candidate window closed it selects from the V3 prediction row instead. 2 when
/// there is neither a window nor a row, or `index` is outside that output (state
/// unchanged).
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_pick(
    engine: *mut ShanjieEngine,
    index: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.pick(index as usize) {
            Ok(Some(o)) => {
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Ok(None) => SHANJIE_ERR_INVALID,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_reset(
    engine: *mut ShanjieEngine,
    mode: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        let mode = match mode {
            0 => ResetMode::Commit,
            1 => ResetMode::Discard,
            2 => ResetMode::CommitFinished,
            _ => return SHANJIE_ERR_INVALID,
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let o = unsafe { &mut (*engine).0 }.reset(mode);
        // SAFETY: `out` checked non-NULL above.
        unsafe { emit(o, out) }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// S2c. Loads the bigram model at `path` (with `classes.sjc` beside it, and a `kn.sjkn` Kneser-Ney side file if one
/// exists there: a broken or mismatching one fails the load with code 3, a valid one changes the scoring; the app
/// ships one since model-v6; likewise the two optional trigram tables beside it, `trigram.sjt3` (the formal profile's) and `trigram-chat.sjt3` (the chat
/// profile's), each a failure with code 3 when broken, both shipped by the app), reading `data_dir/overlay-add.tsv`, `names-add.tsv`, `demote.tsv`, `variant-order.tsv` and `std-exempt.tsv` (the reading term, docs/spec/decoder.md §5) again; any of them missing is code 3 (`rerank-protect.tsv` and the optional `word-boost.tsv`, docs/spec/decoder.md §4.8, are read at engine creation only, docs/spec/lexicon-and-packs.md §2.12). Does not
/// recompute the composition display. Any failure leaves the previous LM state (none or the old model).
/// The `.sjlm` model, `classes.sjc`, `kn.sjkn` and the trigram tables are all mapped read-only (no in-place truncation or rewrite while loaded; replace by rename).
///
/// # Safety
/// `engine` is NULL or a live handle; `path` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_load_lm(engine: *mut ShanjieEngine, path: *const c_char) -> i32 {
    let rc = guard(|| {
        if engine.is_null() || path.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: non-NULL, NUL-terminated per the caller contract.
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return SHANJIE_ERR_INVALID;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.load_lm(Path::new(path)) {
            Ok(()) => SHANJIE_OK,
            Err(EngineError::LoadFailed) => SHANJIE_ERR_LOAD,
            Err(EngineError::Internal) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// S2c. Profile 0 chat, 1 formal; recomputes the composition and returns its snapshot (`handled = 1`,
/// empty commit). Out-of-range profile changes nothing.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_profile(
    engine: *mut ShanjieEngine,
    profile: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        let Some(profile) = Profile::from_code(profile) else { return SHANJIE_ERR_INVALID };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_profile(profile) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// s3e. Replace the punctuation alternatives with `table`: UTF-8 lines `mark\talt\talt…`, blank
/// lines ignored, a repeated mark overrides the earlier line, at most 64 KB and 1,000 lines. Any
/// invalid input returns 2 and keeps the previous table. Does not change the current display.
///
/// # Safety
/// `engine` is NULL or a live handle; `table` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_punctuation(engine: *mut ShanjieEngine, table: *const c_char) -> i32 {
    guard(|| {
        if engine.is_null() || table.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: non-NULL, NUL-terminated per the caller contract.
        let Ok(table) = unsafe { CStr::from_ptr(table) }.to_str() else {
            return SHANJIE_ERR_INVALID;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        if e.set_punctuation(table) { SHANJIE_OK } else { SHANJIE_ERR_INVALID }
    })
}

// S4 (docs/spec/learning.md §2, §10): see core/include/shanjie.h for the semantics.

/// # Safety
/// `engine` is NULL or a live handle; `utf8` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_left_context(engine: *mut ShanjieEngine, utf8: *const c_char) -> i32 {
    guard(|| {
        if engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        if utf8.is_null() {
            e.set_left_context("");
            return SHANJIE_OK;
        }
        // SAFETY: NUL-terminated per the caller contract.
        match unsafe { CStr::from_ptr(utf8) }.to_str() {
            Ok(s) => {
                e.set_left_context(s);
                SHANJIE_OK
            }
            Err(_) => {
                e.set_left_context("");
                SHANJIE_ERR_INVALID
            }
        }
    })
}

/// # Safety
/// `engine` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_learning(engine: *mut ShanjieEngine, enabled: u32) -> i32 {
    guard(|| {
        if engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        unsafe { &mut (*engine).0 }.set_learning(enabled == 1);
        SHANJIE_OK
    })
}

/// # Safety
/// `engine` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_learning_read(engine: *mut ShanjieEngine, enabled: u32) -> i32 {
    guard(|| {
        if engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        unsafe { &mut (*engine).0 }.set_learning_read(enabled == 1);
        SHANJIE_OK
    })
}

/// sw. `enabled` 0 or 1 (default 1): whether demote.tsv applies. Recomputes the composition and returns
/// its snapshot like `set_profile`; any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_demote(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_demote(enabled == 1) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/prediction.md §7. `enabled` 0 or 1 (default 1): whether the prediction row is computed. Returns the
/// snapshot like `set_demote`; any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_prediction(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_prediction(enabled == 1) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/macos-shell.md §8.6.2. `enabled` 0 or 1 (default 0): the orientation of the candidate windows that
/// open from now on. Returns the snapshot like `set_prediction`: an open candidate window keeps its orientation, a
/// prediction row on screen is re-rendered in the new one (`candidate_vertical` 2 or 0); any other value changes nothing
/// and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_candidate_vertical(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_candidate_vertical(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/c-abi.md, docs/spec/keys-and-composition.md §4.1. `scheme` 0 (default) or 1: the key rules the engine follows; 1 adds the `m` rows (Microsoft Zhuyin habits, for the
/// Windows text service). Returns the snapshot like `set_candidate_vertical`: an open candidate window keeps the scheme it opened with; any other value changes
/// nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_key_scheme(
    engine: *mut ShanjieEngine,
    scheme: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_key_scheme(scheme) {
            // SAFETY: `out` checked non-NULL above.
            Ok(Some(o)) => unsafe { emit(o, out) },
            Ok(None) => SHANJIE_ERR_INVALID,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/c-abi.md, docs/spec/keys-and-composition.md §4.1.1. `on` 0 (default) or 1: whether a vertical candidate window opened under
/// `key_scheme == 1` expands into 3×9 columns on `Tab` / `Shift+Tab` / `Right` when `total > 9`. Latched at window open (`Cands::win_expand`);
/// any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_vertical_expand(
    engine: *mut ShanjieEngine,
    on: i32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if on != 0 && on != 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_vertical_expand(on == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/c-abi.md, docs/spec/keys-and-composition.md §4.3. Cross-orientation page turn for an open candidate window (`delta` is `-1` for
/// previous page or `1` for next page; any other value returns 2). When no candidate window is open, state is unchanged and `handled` is `0`.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_page(
    engine: *mut ShanjieEngine,
    delta: i32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.page(delta) {
            // SAFETY: `out` checked non-NULL above.
            Ok(Some(o)) => unsafe { emit(o, out) },
            Ok(None) => SHANJIE_ERR_INVALID,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/c-abi.md, docs/spec/keys-and-composition.md §8.1. `layout` 0 (default, Apple Zhuyin's punctuation keys) or 1 (McBopomofo's: ten cells differ). The next key reads
/// it. Returns the snapshot like `set_candidate_vertical` (nothing shown changes); any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_punct_layout(
    engine: *mut ShanjieEngine,
    layout: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_punct_layout(layout) {
            // SAFETY: `out` checked non-NULL above.
            Ok(Some(o)) => unsafe { emit(o, out) },
            Ok(None) => SHANJIE_ERR_INVALID,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/c-abi.md, docs/spec/keys-and-composition.md §8.1. `mask` is a 27-bit mask of non-Zhuyin symbol keys
/// that insert their half-width ASCII character into the composition (bits 0..=26; default 0). The next key reads it.
/// Returns 0 and the snapshot like `shanjie_engine_set_punct_layout` (handled 1, commit "", nothing shown changes);
/// any bit outside `HALF_PUNCT_ALL_MASK` leaves state unchanged and returns 2; NULL `engine` or `out` returns 1.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_half_punct(
    engine: *mut ShanjieEngine,
    mask: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_half_punct(mask) {
            // SAFETY: `out` checked non-NULL above.
            Ok(Some(o)) => unsafe { emit(o, out) },
            Ok(None) => SHANJIE_ERR_INVALID,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/prediction.md §6. `enabled` 0 or 1 (default 0): whether a non-advancing symbol opens a new
/// unfinished unit. Returns the snapshot like `set_prediction`; any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_abbreviation(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_abbreviation(enabled == 1) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/prediction.md §3.3, §7. `on` 0 or 1 (default 0): whether each prediction query skips candidates
/// whose character count exceeds the queried unit count. Returns 0 and the snapshot (recomputing the prediction row
/// when the composition is non-empty and prediction is on; otherwise only remembers `on`); `on` outside 0..=1 leaves
/// state unchanged and returns 2; NULL `engine` or `out` returns 1.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_candidate_length_cap(
    engine: *mut ShanjieEngine,
    on: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if on > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_candidate_length_cap(on == 1) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/english-mixed.md §12, as zhen-revert changes it. `enabled` 0 or 1 (default 0): English mixing. On, keys that cannot be a Zhuyin
/// syllable revert to the raw keys as an English run in the composition (docs/spec/keys-and-composition.md §4.1 rules 9 and 10; switches `set_english_overwrite` and
/// `set_english_key_order`); only with the standard layout and the abbreviation composer off.
/// Returns the snapshot like `set_abbreviation`; any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_english(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_english(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/english-mixed.md §11. `enabled` 0 or 1 (default 1): whether a Zhuyin key over a symbol already in its column reverts the
/// unfinished syllable to its raw keys as English (`o k` is `ok`). Returns the snapshot like `set_english`; any other value changes
/// nothing and returns 2. Only matters with `set_english(1)`.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_english_overwrite(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_english_overwrite(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// Fuzzy input (docs/spec/decoder.md §6.2): `flags` bits 0-3 are the sound pairs, bit 4 the adjacent-key slips; any
/// other bit is 2 with the state unchanged. Codes and snapshot as `shanjie_engine_set_english`.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_fuzzy(
    engine: *mut ShanjieEngine,
    flags: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if flags & !crate::fuzzy::FUZZY_ALL != 0 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_fuzzy(flags) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// Third-tone and colloquial sandhi, one switch (docs/spec/decoder.md §6.6, §8.7, docs/spec/keys-and-composition.md §3.2): `on` 0 or 1 (default 1); any other
/// value is 2 with the state unchanged. Codes and snapshot as `shanjie_engine_set_fuzzy`; turning it off stores every unaccepted syllable of the composition
/// as its third tone, and every neutral syllable K accepted as the best-scoring of its alternatives.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_tone3(
    engine: *mut ShanjieEngine,
    on: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if on > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_tone3(on == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/english-mixed.md §11 as zhen-revert changes it. `enabled` 0 or 1 (default 1): whether a Zhuyin key out of column order, and a
/// tone key that completes a syllable the lexicon lacks, revert to the raw keys as English (`ls` is `ls` only with the reversal guard off,
/// `s 7` is `s7`). Returns the
/// snapshot like `set_english_overwrite`; any other value changes nothing and returns 2. Only matters with `set_english(1)`.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_english_key_order(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_english_key_order(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/english-mixed.md §1.1, §3.2. `enabled` 0 or 1 (default 1): while 1, a Zhuyin key out of column order goes into its column (Apple
/// Zhuyin) and is never English, whatever `set_english_key_order` says; 0 leaves trigger (b) to that switch. Returns the snapshot like
/// `set_english_key_order`; any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_english_reversal_guard(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_english_reversal_guard(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/english-mixed.md §16.7. `enabled` 0 or 1 (default 1): while 1, and with the table `english.tsv` and a model loaded, the closing
/// key of a syllable typed with a replaced key or a key out of column order is English when the comparison of §16 says so; 0 is the engine
/// without that comparison. Returns the snapshot like `set_english_reversal_guard`; any other value changes nothing and returns 2.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_english_auto(
    engine: *mut ShanjieEngine,
    enabled: u32,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_english_auto(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// docs/spec/keys-and-composition.md §9.3: the ASCII state of the shell's per-app Shift toggle. `on` 0 or 1 (2 otherwise, state unchanged). With 1 the
/// open window or row closes, the digit run flushes and the unfinished syllable's keys open the English run; every printable ASCII
/// character after it goes on the run as typed. With 0 the run ends as a token. Returns the snapshot like `set_english` (`commit` may
/// be non-empty); 1 when `engine` or `out` is NULL.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_ascii(engine: *mut ShanjieEngine, on: u32, out: *mut *mut ShanjieOutput) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if on > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_ascii(on == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// # Safety
/// `engine` is NULL or a live handle; `dir` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_learning_open(engine: *mut ShanjieEngine, dir: *const c_char) -> i32 {
    guard(|| {
        if engine.is_null() || dir.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: non-NULL, NUL-terminated per the caller contract.
        let Ok(dir) = unsafe { CStr::from_ptr(dir) }.to_str() else {
            return SHANJIE_ERR_INVALID;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        match unsafe { &mut (*engine).0 }.learning_open(Path::new(dir)) {
            Ok(_) => SHANJIE_OK,
            Err(_) => SHANJIE_ERR_LOAD,
        }
    })
}

/// # Safety
/// `engine` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_learning_clear(engine: *mut ShanjieEngine) -> i32 {
    guard(|| {
        if engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        match unsafe { &mut (*engine).0 }.learning_clear() {
            Ok(()) => SHANJIE_OK,
            Err(_) => SHANJIE_ERR_LOAD,
        }
    })
}

/// # Safety
/// `engine` is NULL or a live handle; `flags` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_learning_status(engine: *mut ShanjieEngine, flags: *mut u32) -> i32 {
    guard(|| {
        if engine.is_null() || flags.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle; `flags` non-NULL and writable per the caller contract.
        unsafe { *flags = (*engine).0.learning_status() };
        SHANJIE_OK
    })
}

// S7c-2a (docs/spec/semantic-rerank.md §7): the small character model and the two-phase rerank. See
// core/include/shanjie.h for the semantics, ownership and threading rules.

/// # Safety
/// `engine` is NULL or a live handle; `path` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_load_tinylm(engine: *mut ShanjieEngine, path: *const c_char) -> i32 {
    let rc = guard(|| {
        if engine.is_null() || path.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: non-NULL, NUL-terminated per the caller contract.
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return SHANJIE_ERR_INVALID;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.load_tinylm(Path::new(path)) {
            Ok(()) => SHANJIE_OK,
            Err(EngineError::LoadFailed) => SHANJIE_ERR_LOAD,
            Err(EngineError::Internal) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// Loads the colloquial table (`colloquial.sjlm`) as a read-only memory map (no in-place truncation or rewrite while loaded; replace by rename).
///
/// # Safety
/// `engine` is NULL or a live handle; `path` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_load_colloquial(engine: *mut ShanjieEngine, path: *const c_char) -> i32 {
    let rc = guard(|| {
        if engine.is_null() || path.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: non-NULL, NUL-terminated per the caller contract.
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return SHANJIE_ERR_INVALID;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.load_colloquial(Path::new(path)) {
            Ok(()) => SHANJIE_OK,
            Err(EngineError::LoadFailed) => SHANJIE_ERR_LOAD,
            Err(EngineError::Internal) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_rerank(engine: *mut ShanjieEngine, enabled: u32, out: *mut *mut ShanjieOutput) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if enabled > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_rerank(enabled == 1) {
            // SAFETY: `out` checked non-NULL above.
            Ok(o) => unsafe { emit(o, out) },
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// Rerank strength (docs/spec/semantic-rerank.md §7): level 0 conservative, 1 standard (default), 2 aggressive; codes
/// and snapshot like `set_profile`. The out pointer is cleared and the range checked before the engine is touched, so 1 and 2
/// leave the level and the generation as they were.
///
/// # Safety
/// `engine` is NULL or a live handle; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_rerank_level(engine: *mut ShanjieEngine, level: u32, out: *mut *mut ShanjieOutput) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        let Some(level) = RerankLevel::from_code(level) else { return SHANJIE_ERR_INVALID };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.set_rerank_level(level) {
            Ok(o) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// Rerank strength (docs/spec/semantic-rerank.md §7) (an out parameter, so NULL, a panic's 4 and "no model" stay apart): `*levels` is the mask
/// of `Engine::rerank_levels`. Like `learning_status`, it changes nothing, so a 4 resets nothing.
///
/// # Safety
/// `engine` is NULL or a live handle; `levels` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_rerank_levels(engine: *mut ShanjieEngine, levels: *mut u32) -> i32 {
    guard(|| {
        if engine.is_null() || levels.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle; `levels` non-NULL and writable per the caller contract.
        unsafe { *levels = (*engine).0.rerank_levels() };
        SHANJIE_OK
    })
}

/// # Safety
/// `engine` is NULL or a live handle; `job` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_rerank_take(engine: *mut ShanjieEngine, job: *mut *mut ShanjieRerankJob) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(job) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        if let Some(j) = unsafe { &mut (*engine).0 }.take_rerank_job() {
            // SAFETY: `job` checked non-NULL above.
            unsafe { *job = Box::into_raw(Box::new(ShanjieRerankJob { job: j, result: Mutex::new(None) })) };
        }
        SHANJIE_OK
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// No engine is touched: a 4 here resets nothing and leaves no result (an earlier run's result is cleared first).
///
/// # Safety
/// `job` is NULL or a job from `shanjie_engine_rerank_take` not yet freed, not in use by another call.
#[no_mangle]
pub unsafe extern "C" fn shanjie_rerank_run(job: *mut ShanjieRerankJob) -> i32 {
    guard(|| {
        if job.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live job per the caller contract; shared reference only.
        let j = unsafe { &*job };
        // A run that panics leaves no result, not even one of an earlier run of this job.
        *j.result.lock().unwrap_or_else(PoisonError::into_inner) = None;
        #[cfg(test)]
        tests::inject_run(&j.job);
        let r = j.job.run();
        *j.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
        SHANJIE_OK
    })
}

/// # Safety
/// `engine` is NULL or a live handle; `job` is NULL or a job from `shanjie_engine_rerank_take` not yet freed, not in use by
/// another call; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_rerank_apply(
    engine: *mut ShanjieEngine,
    job: *mut ShanjieRerankJob,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() || job.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live job per the caller contract; shared reference only. Taking the result makes a second apply a no-op.
        let Some(r) = unsafe { &*job }.result.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return SHANJIE_NO_CHANGE;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.apply_rerank(r) {
            Ok(Some(o)) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Ok(None) => SHANJIE_NO_CHANGE,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// # Safety
/// `job` is NULL or a job from `shanjie_engine_rerank_take` not yet freed, not in use by another call.
#[no_mangle]
pub unsafe extern "C" fn shanjie_rerank_free(job: *mut ShanjieRerankJob) {
    guard(|| {
        if !job.is_null() {
            // SAFETY: allocated by `Box::into_raw` in `shanjie_engine_rerank_take`, freed once (header).
            drop(unsafe { Box::from_raw(job) });
        }
        SHANJIE_OK
    });
}

// docs/spec/prediction.md §12.6: the prediction row off the key path, in the shape of the rerank group above (take, run on any thread, apply, free).

/// docs/spec/prediction.md §12.2: with `on` 1 `shanjie_engine_key`, `shanjie_engine_pick` and `shanjie_engine_rerank_apply` leave the row to a job (the output
/// carries an empty row until it is applied); 0 (the default) computes it inside the call. 2 for any other value, state unchanged. Changes nothing the row
/// has now, so there is no output.
///
/// # Safety
/// `engine` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_set_pred_async(engine: *mut ShanjieEngine, on: u32) -> i32 {
    let rc = guard(|| {
        if engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        if on > 1 {
            return SHANJIE_ERR_INVALID;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        unsafe { &mut (*engine).0 }.set_pred_async(on == 1);
        SHANJIE_OK
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// # Safety
/// `engine` is NULL or a live handle; `job` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_pred_take(engine: *mut ShanjieEngine, job: *mut *mut ShanjiePredJob) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(job) } || engine.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        if let Some(j) = unsafe { &mut (*engine).0 }.take_pred_job() {
            // SAFETY: `job` checked non-NULL above.
            unsafe { *job = Box::into_raw(Box::new(ShanjiePredJob { job: j, result: Mutex::new(None) })) };
        }
        SHANJIE_OK
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// No engine is touched: a 4 here resets nothing and leaves no result (an earlier run's result is cleared first).
///
/// # Safety
/// `job` is NULL or a job from `shanjie_engine_pred_take` not yet freed, not in use by another call.
#[no_mangle]
pub unsafe extern "C" fn shanjie_pred_run(job: *mut ShanjiePredJob) -> i32 {
    guard(|| {
        if job.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live job per the caller contract; shared reference only.
        let j = unsafe { &*job };
        // A run that panics leaves no result, not even one of an earlier run of this job.
        *j.result.lock().unwrap_or_else(PoisonError::into_inner) = None;
        #[cfg(test)]
        tests::inject_pred_run(&j.job);
        let r = j.job.run();
        *j.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
        SHANJIE_OK
    })
}

/// # Safety
/// `engine` is NULL or a live handle; `job` is NULL or a job from `shanjie_engine_pred_take` not yet freed, not in use by
/// another call; `out` is NULL or valid for one pointer write.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_pred_apply(
    engine: *mut ShanjieEngine,
    job: *mut ShanjiePredJob,
    out: *mut *mut ShanjieOutput,
) -> i32 {
    let rc = guard(|| {
        // SAFETY: forwarded caller contract.
        if !unsafe { clear_out(out) } || engine.is_null() || job.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live job per the caller contract; shared reference only. Taking the result makes a second apply a no-op.
        let Some(r) = unsafe { &*job }.result.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return SHANJIE_NO_CHANGE;
        };
        // SAFETY: live handle, single-threaded use (docs/spec/c-abi.md §1).
        let e = unsafe { &mut (*engine).0 };
        match e.apply_pred_job(r) {
            Ok(Some(o)) => {
                #[cfg(test)]
                tests::inject(&o);
                // SAFETY: `out` checked non-NULL above.
                unsafe { emit(o, out) }
            }
            Ok(None) => SHANJIE_NO_CHANGE,
            Err(_) => SHANJIE_ERR_INTERNAL,
        }
    });
    if rc == SHANJIE_ERR_INTERNAL {
        // SAFETY: forwarded caller contract.
        unsafe { discard(engine) };
    }
    rc
}

/// # Safety
/// `job` is NULL or a job from `shanjie_engine_pred_take` not yet freed, not in use by another call.
#[no_mangle]
pub unsafe extern "C" fn shanjie_pred_free(job: *mut ShanjiePredJob) {
    guard(|| {
        if !job.is_null() {
            // SAFETY: allocated by `Box::into_raw` in `shanjie_engine_pred_take`, freed once (header).
            drop(unsafe { Box::from_raw(job) });
        }
        SHANJIE_OK
    });
}

/// docs/spec/prediction.md §12.3: `*pending` is 1 while the prediction row is owed (planned, not applied, not computed by a key or setting that needed
/// it, not cleared), else 0. Like `learning_status` it changes nothing, so a 4 resets nothing.
///
/// # Safety
/// `engine` is NULL or a live handle; `pending` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_pred_pending(engine: *mut ShanjieEngine, pending: *mut u32) -> i32 {
    guard(|| {
        if engine.is_null() || pending.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle; `pending` non-NULL and writable per the caller contract.
        unsafe { *pending = u32::from((*engine).0.pred_pending()) };
        SHANJIE_OK
    })
}

/// docs/spec/prediction.md §12.4 (diagnostics): `*count` is how many times a key, a pick or a setting computed an owed row itself since the engine
/// was made. Changes nothing, so a 4 resets nothing.
///
/// # Safety
/// `engine` is NULL or a live handle; `count` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn shanjie_engine_pred_catch_ups(engine: *mut ShanjieEngine, count: *mut u64) -> i32 {
    guard(|| {
        if engine.is_null() || count.is_null() {
            return SHANJIE_ERR_NULL;
        }
        // SAFETY: live handle; `count` non-NULL and writable per the caller contract.
        unsafe { *count = (*engine).0.pred_catch_ups() };
        SHANJIE_OK
    })
}

/// # Safety
/// `output` is NULL or an output from this library not yet freed.
#[no_mangle]
pub unsafe extern "C" fn shanjie_output_free(output: *mut ShanjieOutput) {
    guard(|| {
        if !output.is_null() {
            // SAFETY: every output is a boxed `OwnedOutput` (see `to_c`), freed once (docs/spec/c-abi.md §1).
            drop(unsafe { Box::from_raw(output.cast::<OwnedOutput>()) });
        }
        SHANJIE_OK
    });
}

#[cfg(test)]
mod tests {
    //! docs/spec/c-abi.md §9. Every test that calls an export runs in a child process: the exports install a
    //! process-wide silent panic hook, which would otherwise hide panic messages of the other
    //! unit tests in this binary.
    use super::*;
    use crate::eval::{parse_rows, usable};
    use crate::{decode_beam, NoLearning, BEAM_S1};
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::process::Command;

    /// Selects which child test runs (value = the child test's name).
    const CHILD_ENV: &str = "SHANJIE_FFI_CHILD";
    /// Positive control: leave the default panic hook in place.
    pub(super) const DEFAULT_HOOK_ENV: &str = "SHANJIE_FFI_DEFAULT_HOOK";
    /// Decodes from the tiny lexicon below; typed as keys `v u p space 1 p space` (standard).
    const MARKER: &str = "鑫犇";

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
        static PAYLOAD: RefCell<String> = const { RefCell::new(String::new()) };
    }

    /// Injection point in `shanjie_engine_key`: when armed, panic once with the preedit in the payload.
    pub(super) fn inject(o: &Output) {
        if ARMED.with(|a| a.replace(false)) {
            let msg = format!("injected panic: {}", o.preedit);
            PAYLOAD.with(|p| *p.borrow_mut() = msg.clone());
            std::panic::panic_any(msg);
        }
    }

    /// Injection point in `shanjie_rerank_run`: when armed, panic once with the job's candidate text in the payload.
    pub(super) fn inject_run(j: &RerankJob) {
        if ARMED.with(|a| a.replace(false)) {
            let msg = format!("injected panic: {}", j.texts());
            PAYLOAD.with(|p| *p.borrow_mut() = msg.clone());
            std::panic::panic_any(msg);
        }
    }

    /// Injection point in `shanjie_pred_run`: when armed, panic once with the job's typed text in the payload.
    pub(super) fn inject_pred_run(j: &PredJob) {
        if ARMED.with(|a| a.replace(false)) {
            let msg = format!("injected panic: {}", j.texts());
            PAYLOAD.with(|p| *p.borrow_mut() = msg.clone());
            std::panic::panic_any(msg);
        }
    }

    fn is_child(name: &str) -> bool {
        std::env::var(CHILD_ENV).is_ok_and(|v| v == name)
    }

    fn run_child(name: &str, default_hook: bool) -> (bool, String, String) {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", &format!("ffi::tests::{name}"), "--nocapture"])
            .env(CHILD_ENV, name)
            .env_remove(DEFAULT_HOOK_ENV);
        if default_hook {
            c.env(DEFAULT_HOOK_ENV, "1");
        }
        let o = c.output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
    }

    fn key(kind: u32, ch: char) -> ShanjieKey {
        ShanjieKey { kind, ch: ch as u32, modifiers: 0 }
    }
    const CHAR: u32 = 1;
    const SPACE: u32 = 2;
    const ENTER: u32 = 3;
    const BACKSPACE: u32 = 4;
    const ESC: u32 = 6;
    /// Leaves a composition intact, so an empty preedit after it proves the reset.
    const LEFT: u32 = 7;

    /// A data dir with a tiny base lexicon and an empty overlay.
    fn tiny_dir(tag: &str, base: &[u8]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("shanjie-ffi-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("mcbpmf-data.txt"), base).unwrap();
        std::fs::write(d.join("overlay-add.tsv"), "").unwrap();
        std::fs::write(d.join("sandhi-add.tsv"), "").unwrap();
        std::fs::write(d.join("names-add.tsv"), "").unwrap();
        std::fs::write(d.join("demote.tsv"), "").unwrap();
        std::fs::write(d.join("variant-order.tsv"), "").unwrap();
        // load_lm reads the reading-decode exemptions too (docs/spec/decoder.md §5): none here.
        std::fs::write(d.join("std-exempt.tsv"), "").unwrap();
        // load_lexicon_split reads the rerank-protect words too (docs/spec/lexicon-and-packs.md §2.12): none here.
        std::fs::write(d.join("rerank-protect.tsv"), "").unwrap();
        d
    }

    fn new_engine(dir: &Path, layout: u32) -> *mut ShanjieEngine {
        let c = CString::new(dir.to_str().unwrap()).unwrap();
        let mut e = ptr::null_mut();
        assert!(unsafe { shanjie_engine_new(c.as_ptr(), layout, &mut e) } == 0, "engine_new");
        e
    }

    /// Sends one key; returns (code, preedit, commit) and frees the output.
    fn send(e: *mut ShanjieEngine, k: ShanjieKey) -> (i32, String, String) {
        let mut o = ptr::null_mut();
        let rc = unsafe { shanjie_engine_key(e, k, &mut o) };
        if o.is_null() {
            return (rc, String::new(), String::new());
        }
        // SAFETY: test-only read of a live output.
        let r = unsafe {
            let s = |p| CStr::from_ptr(p).to_str().unwrap().to_string();
            (rc, s((*o).preedit), s((*o).commit))
        };
        unsafe { shanjie_output_free(o) };
        r
    }

    // ---- R2 panic + positive control ----

    #[test]
    fn child_panic() {
        if !is_child("child_panic") {
            return;
        }
        let dir = tiny_dir("panic", "ㄒㄧㄣ 鑫 -1.0\nㄅㄣ 犇 -1.0\n".as_bytes());
        let e = new_engine(&dir, 0);
        // docs/spec/semantic-rerank.md §5.2: the English word of the left text is held until the reset after code 4, and so is the context recurrence
        // set (docs/spec/decoder.md §4.6): one pair here.
        let held = |e: *mut ShanjieEngine| {
            // SAFETY: test-only read of a live handle.
            let x = unsafe { &(*e).0 };
            (x.left_full_chars(), x.recur_pairs())
        };
        assert!(set_left(e, "前文 Joe") == 0 && held(e) == (3, 1), "left text held");
        for c in ['v', 'u', 'p'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        assert!(send(e, key(SPACE, '\0')).0 == 0, "typing");
        for c in ['1', 'p'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        ARMED.with(|a| a.set(true));
        let mut o: *mut ShanjieOutput = ptr::NonNull::dangling().as_ptr();
        let rc = unsafe { shanjie_engine_key(e, key(SPACE, '\0'), &mut o) };
        assert!(rc == 4, "panic maps to code 4");
        assert!(o.is_null(), "out is NULL after a panic");
        assert!(PAYLOAD.with(|p| p.borrow().contains(MARKER)), "payload carries the marker");
        assert!(held(e) == (0, 0), "the left text went with the reset after code 4");
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit.is_empty(), "engine was reset after code 4");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The context recurrence set (docs/spec/decoder.md §4.6) over the C ABI: NULL, "" and text that is not UTF-8 (code 2)
    /// each empty it, with `left_full`, and ㄈㄢˇ ㄧㄥˋ then shows what it shows with no left text (反應); right after a left text holding 反映 it
    /// shows 反映. The real lexicon and n-gram model.
    #[test]
    fn null_empty_and_non_utf8_left_texts_clear_the_recurrence_set() {
        let e = new_engine(&root().join("data/lexicon"), 0);
        let lm = CString::new(root().join("data/lm/bigram.sjlm").to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0, "load_lm");
        let held = || {
            // SAFETY: test-only read of a live handle.
            let x = unsafe { &(*e).0 };
            (x.left_full_chars(), x.recur_pairs())
        };
        let shown = || {
            let mut p = String::new();
            for k in ["ㄈㄢˇ", "ㄧㄥˋ"].iter().flat_map(|s| keys_of(Layout::Standard, s)) {
                let (rc, preedit, _) = send(e, k);
                assert!(rc == 0, "typing");
                p = preedit;
            }
            assert!(send(e, key(ESC, '\0')).0 == 0);
            p
        };
        let with_a = "昨天看到的反映讓人在意，我說Joe";
        assert!(set_left(e, with_a) == 0 && shown() == "反映", "premise: the left text decides");
        let bad_utf8 = CString::new(vec![0xffu8, 0xfe]).unwrap();
        for what in ["NULL", "empty", "not UTF-8"] {
            assert!(set_left(e, with_a) == 0 && held() == (3, crate::lm::RecurGrams::from_text(with_a).len()) && held().1 > 0, "{what}: premise, held");
            let rc = match what {
                "NULL" => unsafe { shanjie_engine_set_left_context(e, ptr::null()) },
                "empty" => set_left(e, ""),
                _ => unsafe { shanjie_engine_set_left_context(e, bad_utf8.as_ptr()) },
            };
            assert!(rc == if what == "not UTF-8" { SHANJIE_ERR_INVALID } else { SHANJIE_OK }, "{what}: code");
            assert!(held() == (0, 0), "{what}: cleared");
            assert!(shown() == "反應", "{what}: as with no left text");
        }
        unsafe { shanjie_engine_free(e) };
    }

    /// docs/spec/semantic-rerank.md §3.1.1 over the C ABI: the real lexicon, n-gram model, small model and colloquial table, rerank on. The fixture
    /// core/tests/engine_pool_recur.rs had until 會意 SJ-SR-10-31M: after its 44-character left text the jobs of ㄩˇ ㄧˋ ㄧㄝˇ ㄘㄨㄛˋ ㄗˋ carry a pool weight and
    /// 語義也錯字 stays; with no left text they carry none (the comparison here is with no left text, so the fixture still serves).
    const POOL_LEFT: &str = "我們今天下午在會議室討論了很多事情最後大家都同意先這樣做。錯字，這是不是語義模型太爛啊（";
    const POOL_READING: [&str; 5] = ["ㄩˇ", "ㄧˋ", "ㄧㄝˇ", "ㄘㄨㄛˋ", "ㄗˋ"];

    fn pool_engine() -> *mut ShanjieEngine {
        let e = new_engine(&root().join("data/lexicon"), 0);
        let path = |f: &str| CString::new(root().join("data/lm").join(f).to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, path("bigram.sjlm").as_ptr()) } == 0, "load_lm");
        assert!(unsafe { shanjie_engine_load_tinylm(e, path("tinylm.sjtl").as_ptr()) } == 0, "load_tinylm");
        assert!(unsafe { shanjie_engine_load_colloquial(e, path("colloquial.sjlm").as_ptr()) } == 0, "load_colloquial");
        assert!(set_rerank(e, 1).0 == 0, "rerank on");
        e
    }

    /// Types `syls` through the C ABI, running and applying every job; (the preedit, whether any job carried a pool weight).
    fn pool_type(e: *mut ShanjieEngine, syls: &[&str]) -> (String, bool) {
        let (mut shown, mut weighted) = (String::new(), false);
        for k in syls.iter().flat_map(|s| keys_of(Layout::Standard, s)) {
            let (rc, preedit, _) = send(e, k);
            assert!(rc == 0, "typing");
            shown = preedit;
            let (rc, j) = take(e);
            assert!(rc == 0, "take");
            if !j.is_null() {
                // SAFETY: test-only read of a live job.
                weighted |= unsafe { &(*j).job }.pool_bonus().iter().flatten().any(|&b| b != 0.0);
                assert!(unsafe { shanjie_rerank_run(j) } == 0, "run");
                let (rc, p) = apply(e, j);
                if rc == 0 {
                    shown = p;
                }
                unsafe { shanjie_rerank_free(j) };
            }
        }
        (shown, weighted)
    }

    /// NULL, "" and text that is not UTF-8 each leave the next composition without the pool weight (its jobs carry none, and it shows what it shows with
    /// no left text); right after the long left text the weight acts.
    #[test]
    fn null_empty_and_non_utf8_left_texts_turn_the_pool_weight_off() {
        let e = pool_engine();
        let none = pool_type(e, &POOL_READING);
        assert!(send(e, key(ESC, '\0')).0 == 0);
        assert!(!none.1, "no left text, no weight");
        let bad_utf8 = CString::new(vec![0xffu8, 0xfe]).unwrap();
        for what in ["NULL", "empty", "not UTF-8"] {
            assert!(set_left(e, POOL_LEFT) == 0);
            let on = pool_type(e, &POOL_READING);
            assert!(send(e, key(ESC, '\0')).0 == 0);
            assert!(on.1 && on.0 == "語義也錯字" && on.0 != none.0, "{what}: premise, the weight acts");
            assert!(set_left(e, POOL_LEFT) == 0);
            let rc = match what {
                "NULL" => unsafe { shanjie_engine_set_left_context(e, ptr::null()) },
                "empty" => set_left(e, ""),
                _ => unsafe { shanjie_engine_set_left_context(e, bad_utf8.as_ptr()) },
            };
            assert!(rc == if what == "not UTF-8" { SHANJIE_ERR_INVALID } else { SHANJIE_OK }, "{what}: code");
            assert!(pool_type(e, &POOL_READING) == none, "{what}: as with no left text");
            assert!(send(e, key(ESC, '\0')).0 == 0);
        }
        unsafe { shanjie_engine_free(e) };
    }

    /// Code 4 (an injected panic in a key) resets the engine: the composition after it carries no pool weight and shows what it shows with no left
    /// text; the same engine with the left text set again weighs the pool.
    #[test]
    fn child_panic_pool_weight() {
        if !is_child("child_panic_pool_weight") {
            return;
        }
        let e = pool_engine();
        let none = pool_type(e, &POOL_READING);
        assert!(send(e, key(ESC, '\0')).0 == 0);
        assert!(set_left(e, POOL_LEFT) == 0);
        pool_type(e, &POOL_READING[..2]);
        ARMED.with(|a| a.set(true));
        let mut o: *mut ShanjieOutput = ptr::NonNull::dangling().as_ptr();
        let k = keys_of(Layout::Standard, POOL_READING[2])[0];
        assert!(unsafe { shanjie_engine_key(e, k, &mut o) } == 4 && o.is_null(), "panic maps to code 4");
        let after = pool_type(e, &POOL_READING);
        assert!(after == none && !after.1, "no weight after code 4");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        assert!(set_left(e, POOL_LEFT) == 0);
        let again = pool_type(e, &POOL_READING);
        assert!(again.1 && again.0 == "語義也錯字", "premise: the left text set again acts");
        unsafe { shanjie_engine_free(e) };
    }

    #[test]
    fn pool_weight_after_code_4() {
        let (ok, out, err) = run_child("child_panic_pool_weight", false);
        assert!(ok, "pool weight child failed: {err}");
        assert!(out.contains("1 passed"), "child test actually ran");
    }

    #[test]
    fn r2_panic_marker_never_reaches_stdout_or_stderr() {
        let (ok, out, err) = run_child("child_panic", false);
        assert!(ok, "quiet child failed");
        assert!(!out.contains(MARKER) && !err.contains(MARKER), "marker leaked with the silent hook");
        assert!(out.contains("1 passed"), "child test actually ran");
        // Positive control: the same child with the default hook must show the marker.
        let (ok, out, err) = run_child("child_panic", true);
        assert!(ok, "default-hook child failed");
        assert!(out.contains("1 passed"), "default-hook child actually ran");
        assert!(err.contains(MARKER), "positive control: default hook did not print the marker");
    }

    // ---- C-ABI replay of the first 20 rows of docs/spec/c-abi.md §9 ----

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
    }

    fn dev_texts() -> Vec<String> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("eval/dev"))
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "txt"))
            .collect();
        files.sort();
        files.iter().map(|f| std::fs::read_to_string(f).unwrap()).collect()
    }

    fn keys_of(layout: Layout, syl: &str) -> Vec<ShanjieKey> {
        let mut v = Vec::new();
        let mut toned = false;
        for c in syl.chars() {
            match layout.key_of_tone(c) {
                Some(tk) => {
                    v.push(key(CHAR, tk));
                    toned = true;
                }
                None => v.push(key(CHAR, layout.key_of_symbol(c).expect("symbol has a key"))),
            }
        }
        if !toned {
            v.push(key(SPACE, '\0'));
        }
        v
    }

    #[test]
    fn child_replay() {
        if !is_child("child_replay") {
            return;
        }
        let data = root().join("data/lexicon");
        let lex = crate::engine::load_lexicon(&data).unwrap();
        let mut rows = Vec::new();
        for t in dev_texts() {
            rows.extend(parse_rows(&t).unwrap());
        }
        let mut rows = usable(&lex, rows);
        rows.truncate(20);
        assert!(rows.len() == 20, "20 usable rows");
        for (code, layout) in [(0, Layout::Standard), (1, Layout::Eten)] {
            let e = new_engine(&data, code);
            for (i, r) in rows.iter().enumerate() {
                let syls = match &r.reading {
                    Some(s) => s.clone(),
                    None => lex.to_syllables(&r.sent).expect("usable row"),
                };
                let want = decode_beam(&lex, &syls, &mut NoLearning, BEAM_S1).unwrap()[0].1.concat();
                let mut keys: Vec<ShanjieKey> = syls.iter().flat_map(|s| keys_of(layout, s)).collect();
                keys.push(key(ENTER, '\0'));
                let mut got = String::new();
                for k in keys {
                    let (rc, _, commit) = send(e, k);
                    assert!(rc == 0, "key code at row {}", i + 1);
                    got.push_str(&commit);
                }
                assert!(got == want, "replay mismatch at row {}", i + 1);
            }
            unsafe { shanjie_engine_free(e) };
        }
    }

    #[test]
    fn c_abi_replay_20_rows_prints_only_harness_lines() {
        let (ok, out, err) = run_child("child_replay", false);
        assert!(ok, "replay child failed");
        let all = format!("{out}{err}");
        for line in all.lines() {
            let harness = line.is_empty()
                || line == "running 1 test"
                || line == "test ffi::tests::child_replay ... ok"
                || line.starts_with("test result: ok. 1 passed; 0 failed;");
            assert!(harness, "child printed a non-harness line");
        }
        assert!(all.contains("test ffi::tests::child_replay ... ok"), "child test actually ran");
        assert!(all.is_ascii(), "child printed non-ASCII text");
        // Superset of the 20 rows: every dev sentence and confirmed reading.
        for t in dev_texts() {
            for r in parse_rows(&t).unwrap() {
                assert!(!all.contains(&r.sent), "sentence leaked");
                if let Some(s) = &r.reading {
                    assert!(!all.contains(&s.join(" ")) && !all.contains(&s.concat()), "reading leaked");
                }
            }
        }
    }

    // ---- NULL frees, error codes, ownership ----

    /// Non-NULL garbage to prove the export overwrites `*out`.
    fn sentinel<T>() -> *mut T {
        ptr::NonNull::dangling().as_ptr()
    }

    #[test]
    fn child_errors() {
        if !is_child("child_errors") {
            return;
        }
        unsafe {
            shanjie_engine_free(ptr::null_mut());
            shanjie_output_free(ptr::null_mut());
        }
        // ㄋㄧˇ decodes to a NUL character: CString creation fails -> code 4.
        let dir = tiny_dir("errors", b"\xe3\x84\x8b\xe3\x84\xa7\xcb\x87 \x00 -1.0\n\xe3\x84\x8f\xe3\x84\xa0\xcb\x87 \xe5\xa5\xbd -1.0\n");
        let dir_c = CString::new(dir.to_str().unwrap()).unwrap();
        let missing = CString::new(dir.join("missing").to_str().unwrap()).unwrap();
        let bad_utf8 = CString::new(vec![0xffu8, 0xfe]).unwrap();

        // engine_new
        let mut e: *mut ShanjieEngine = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, ptr::null_mut()) } == 1, "new out NULL");
        assert!(unsafe { shanjie_engine_new(ptr::null(), 0, &mut e) } == 1 && e.is_null(), "new dir NULL");
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 2, &mut e) } == 2 && e.is_null(), "new layout");
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(bad_utf8.as_ptr(), 0, &mut e) } == 2 && e.is_null(), "new non-UTF-8");
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(missing.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new missing dir");
        std::fs::remove_file(dir.join("overlay-add.tsv")).unwrap();
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new missing overlay");
        std::fs::write(dir.join("overlay-add.tsv"), "").unwrap();
        std::fs::remove_file(dir.join("sandhi-add.tsv")).unwrap();
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new missing sandhi-add.tsv");
        std::fs::write(dir.join("sandhi-add.tsv"), "").unwrap();
        // docs/spec/models.md §3.5, §8.1: the names layer is required like overlay-add.tsv, never silently skipped.
        std::fs::remove_file(dir.join("names-add.tsv")).unwrap();
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new missing names-add.tsv");
        std::fs::write(dir.join("names-add.tsv"), "").unwrap();
        // demote.tsv is required like the other lexicon files, and a malformed one fails the same way.
        std::fs::remove_file(dir.join("demote.tsv")).unwrap();
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new missing demote.tsv");
        // Malformed rows, and a well-formed row that names no lexicon entry, fail the same way.
        for bad in [
            "a\tb\t2.0\treading\n",
            "ㄍ\t睪\t0\treading\tx\n",
            "ㄍ\t睪\tnan\treading\tx\n",
            "ㄍ\t睪\t1\treading\tx\nㄍ\t睪\t2\treading\tx\n",
            "ㄍ\t睪\t1\treading\tx\n",
        ] {
            std::fs::write(dir.join("demote.tsv"), bad).unwrap();
            e = sentinel();
            assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new bad demote.tsv");
        }
        std::fs::write(dir.join("demote.tsv"), "").unwrap();
        // docs/spec/decoder.md §2.3: variant-order.tsv is required like demote.tsv; a malformed row, or a row naming a spelling
        // the lexicon lacks under that reading, fails the same way (a row of the tiny lexicon's own words is the one good case).
        std::fs::remove_file(dir.join("variant-order.tsv")).unwrap();
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new missing variant-order.tsv");
        e = sentinel();
        assert!(
            unsafe { shanjie_engine_new_packs(dir_c.as_ptr(), 0, std::ptr::null(), 0, &mut e) } == 3 && e.is_null(),
            "new_packs missing variant-order.tsv"
        );
        for bad in ["a\tb\tc\n", "ㄅ\t甲\t乙\tx\n", "ㄅ\t甲\t甲\tx\n"] {
            std::fs::write(dir.join("variant-order.tsv"), bad).unwrap();
            e = sentinel();
            assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new bad variant-order.tsv");
        }
        std::fs::write(dir.join("variant-order.tsv"), "").unwrap();
        // docs/spec/decoder.md §4.8: word-boost.tsv is optional (the directory has had none so far), but one that is there must hold: a malformed
        // row, a layer that is neither name, the same key twice, a `base` row that is no row of the base or the overlay, and a `school-list` row
        // that is no school-list row of names-add.tsv each fail with 3; a table of right rows loads.
        for bad in [
            "\u{597d}\t\u{310f}\u{3120}\u{02c7}\tbase\n",
            "\u{597d}\t\u{310f}\u{3120}\u{02c7}\tnames\tn\n",
            "\u{597d}\t\u{310f}\u{3120}\u{02c7}\tbase\tn\n\u{597d}\t\u{310f}\u{3120}\u{02c7}\tbase\tn\n",
            "\u{58de}\t\u{310f}\u{3120}\u{02c7}\tbase\tn\n",
            "\u{597d}\t\u{310f}\u{3120}\u{02c7}\tschool-list\tn\n",
        ] {
            std::fs::write(dir.join("word-boost.tsv"), bad).unwrap();
            e = sentinel();
            assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 3 && e.is_null(), "new bad word-boost.tsv");
            e = sentinel();
            assert!(unsafe { shanjie_engine_new_packs(dir_c.as_ptr(), 0, std::ptr::null(), 0, &mut e) } == 3 && e.is_null(), "new_packs bad word-boost.tsv");
        }
        std::fs::write(dir.join("word-boost.tsv"), "# a comment\n\u{597d}\t\u{310f}\u{3120}\u{02c7}\tbase\tn\n").unwrap();
        e = sentinel();
        assert!(unsafe { shanjie_engine_new(dir_c.as_ptr(), 0, &mut e) } == 0 && !e.is_null(), "new with a word-boost.tsv of right rows");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_file(dir.join("word-boost.tsv")).unwrap();
        let e = new_engine(&dir, 0);

        // engine_set_demote (docs/spec/decoder.md §2.4): codes like set_profile.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_demote(e, 1, ptr::null_mut()) } == 1, "set_demote out NULL");
        assert!(unsafe { shanjie_engine_set_demote(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "set_demote engine NULL");
        for v in [2, u32::MAX] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_demote(e, v, &mut o) } == 2 && o.is_null(), "set_demote out of range");
        }
        for v in [0, 1] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_demote(e, v, &mut o) } == 0 && !o.is_null(), "set_demote 0/1");
            unsafe { shanjie_output_free(o) };
        }

        // engine_set_prediction (docs/spec/prediction.md §7): codes like set_demote.
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_prediction(e, 1, ptr::null_mut()) } == 1, "set_prediction out NULL");
        assert!(unsafe { shanjie_engine_set_prediction(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "set_prediction engine NULL");
        for v in [2, u32::MAX] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_prediction(e, v, &mut o) } == 2 && o.is_null(), "set_prediction out of range");
        }
        for v in [0, 1] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_prediction(e, v, &mut o) } == 0 && !o.is_null(), "set_prediction 0/1");
            unsafe { shanjie_output_free(o) };
        }

        // engine_set_abbreviation / engine_set_candidate_length_cap (docs/spec/prediction.md §6, §7): codes like set_prediction.
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_abbreviation(e, 1, ptr::null_mut()) } == 1, "set_abbreviation out NULL");
        assert!(unsafe { shanjie_engine_set_abbreviation(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "set_abbreviation engine NULL");
        for v in [2, u32::MAX] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_abbreviation(e, v, &mut o) } == 2 && o.is_null(), "set_abbreviation out of range");
        }
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, 1, ptr::null_mut()) } == 1, "set_candidate_length_cap out NULL");
        assert!(unsafe { shanjie_engine_set_candidate_length_cap(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "set_candidate_length_cap engine NULL");
        for v in [2, u32::MAX] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, v, &mut o) } == 2 && o.is_null(), "set_candidate_length_cap out of range");
        }
        for v in [1, 0] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, v, &mut o) } == 0 && !o.is_null(), "set_candidate_length_cap 0/1");
            unsafe { shanjie_output_free(o) };
        }
        for v in [0, 1] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_abbreviation(e, v, &mut o) } == 0 && !o.is_null(), "set_abbreviation 0/1");
            unsafe { shanjie_output_free(o) };
        }
        // On (the loop ended with 1), but this engine has no model and so no row to resolve units with: ㄋ then ㄔ replace.
        send(e, key(CHAR, 's'));
        assert!(send(e, key(CHAR, 't')).1.chars().count() == 1, "no model: one unit");
        assert!(send(e, key(ESC, '\0')).0 == 0, "esc");

        // engine_key
        o = sentinel();
        assert!(unsafe { shanjie_engine_key(e, key(ESC, '\0'), ptr::null_mut()) } == 1, "key out NULL");
        assert!(unsafe { shanjie_engine_key(ptr::null_mut(), key(ESC, '\0'), &mut o) } == 1 && o.is_null(), "key engine NULL");
        for (kind, ch) in [(0, 0x61), (16, 0x61), (CHAR, 0xD800), (CHAR, 0x110000)] {
            o = sentinel();
            let k = ShanjieKey { kind, ch, modifiers: 0 };
            assert!(unsafe { shanjie_engine_key(e, k, &mut o) } == 2 && o.is_null(), "key invalid");
        }
        // `ch` is ignored for non-CHAR kinds.
        assert!(send(e, ShanjieKey { kind: ESC, ch: 0xD800, modifiers: 0 }).0 == 0, "non-CHAR ch ignored");
        // Interior NUL -> 4, NULL out, engine discarded.
        for c in ['s', 'u'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        o = sentinel();
        assert!(unsafe { shanjie_engine_key(e, key(CHAR, '3'), &mut o) } == 4 && o.is_null(), "interior NUL");
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit.is_empty(), "reset after code 4");

        // engine_reset
        o = sentinel();
        assert!(unsafe { shanjie_engine_reset(e, 0, ptr::null_mut()) } == 1, "reset out NULL");
        assert!(unsafe { shanjie_engine_reset(ptr::null_mut(), 0, &mut o) } == 1 && o.is_null(), "reset engine NULL");
        o = sentinel();
        assert!(unsafe { shanjie_engine_reset(e, 3, &mut o) } == 2 && o.is_null(), "reset mode");

        // Ownership: an output outlives the engine; candidates NULL when closed.
        for c in ['c', 'l', '3'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        o = ptr::null_mut();
        assert!(unsafe { shanjie_engine_reset(e, 0, &mut o) } == 0, "reset commit");
        unsafe { shanjie_engine_free(e) };
        // SAFETY: test-only read of a live output after the engine is gone.
        unsafe {
            assert!(CStr::from_ptr((*o).commit).to_bytes() == "好".as_bytes(), "commit survives engine_free");
            assert!(CStr::from_ptr((*o).preedit).to_bytes().is_empty(), "preedit empty after reset");
            assert!((*o).candidate_count == 0 && (*o).candidates.is_null() && (*o).candidate_selected == -1, "closed");
            shanjie_output_free(o);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn error_codes_and_null_frees() {
        let (ok, out, _) = run_child("child_errors", false);
        assert!(ok, "error-code child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
    }

    // ---- s3b2 8.2: expand + pick ----

    /// Reads the candidates and the grid fields of a live output.
    fn read_out(o: *mut ShanjieOutput) -> (Vec<String>, i32, u32, u32, u32, String) {
        // SAFETY: test-only read of a live output.
        unsafe {
            let n = (*o).candidate_count as usize;
            let c = (0..n).map(|i| CStr::from_ptr(*(*o).candidates.add(i)).to_str().unwrap().to_string()).collect();
            let p = CStr::from_ptr((*o).preedit).to_str().unwrap().to_string();
            (c, (*o).candidate_selected, (*o).candidate_columns, (*o).candidate_first, (*o).candidate_total, p)
        }
    }

    #[test]
    fn child_pick() {
        if !is_child("child_pick") {
            return;
        }
        // 60 one-character candidates for ㄋㄧˇ: more than the 45 the grid shows.
        let base: String = (0..60).map(|i| format!("ㄋㄧˇ {} -1.0\n", char::from_u32(0x4E00 + i).unwrap())).collect();
        let dir = tiny_dir("pick", base.as_bytes());
        let e = new_engine(&dir, 0);
        let send_out = |k: ShanjieKey| {
            let mut o = ptr::null_mut();
            assert!(unsafe { shanjie_engine_key(e, k, &mut o) } == 0);
            let r = read_out(o);
            unsafe { shanjie_output_free(o) };
            r
        };
        let pick = |i: u32| {
            let mut o: *mut ShanjieOutput = sentinel();
            let rc = unsafe { shanjie_engine_pick(e, i, &mut o) };
            if rc != 0 {
                assert!(o.is_null(), "*out NULL on error");
                return (rc, None);
            }
            let r = read_out(o);
            unsafe { shanjie_output_free(o) };
            (rc, Some(r))
        };
        for c in ['s', 'u', '3'] {
            send(e, key(CHAR, c));
        }
        assert!(pick(0).0 == 2, "closed");
        let collapsed = send_out(key(SPACE, '\0'));
        assert!(collapsed.0.len() == 9 && collapsed.2 == 0 && collapsed.3 == 0 && collapsed.4 == 60);
        let grid = send_out(key(10, '\0'));
        assert!(grid.0.len() == 45 && grid.2 == 9 && grid.3 == 0 && grid.4 == 60 && grid.1 == 0);
        assert!(pick(45).0 == 2 && pick(u32::MAX).0 == 2, "outside the output, state unchanged");
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_pick(ptr::null_mut(), 0, &mut o) } == 1 && o.is_null(), "engine NULL");
        assert!(unsafe { shanjie_engine_pick(e, 0, ptr::null_mut()) } == 1, "out NULL");
        // five rows down: row 5, top row 1
        let mut last = grid;
        for _ in 0..5 {
            last = send_out(key(10, '\0'));
        }
        assert!(last.3 == 9 && last.1 == 36 && last.4 == 60 && last.0.len() == 45);
        let want = last.0[3].clone(); // candidate_first + 3 = list[12]
        let (rc, r) = pick(3);
        let r = r.unwrap();
        assert!(rc == 0 && r.5 == want && r.0.is_empty() && r.1 == -1 && r.2 == 0 && r.4 == 0);
        assert!(pick(0).0 == 2, "closed after a pick");
        unsafe { shanjie_engine_free(e) };
    }

    #[test]
    fn expand_and_pick_through_the_c_abi() {
        let (ok, out, _) = run_child("child_pick", false);
        assert!(ok, "pick child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
    }

    // ---- docs/spec/macos-shell.md §8.6.2 / 3.1: set_candidate_vertical, kinds 14 / 15, candidate_vertical ----

    const PAGE_UP: u32 = 14;
    const PAGE_DOWN: u32 = 15;
    const DOWN: u32 = 10;

    /// (code, handled, candidates, selected, columns, first, total, candidate_vertical) of one key; frees the output.
    fn vkey(e: *mut ShanjieEngine, k: ShanjieKey) -> (i32, i32, Vec<String>, i32, u32, u32, u32, u32) {
        let mut o = ptr::null_mut();
        let rc = unsafe { shanjie_engine_key(e, k, &mut o) };
        if rc != 0 {
            assert!(o.is_null(), "*out NULL on error");
            return (rc, 0, vec![], 0, 0, 0, 0, 0);
        }
        let (c, sel, cols, first, total, _) = read_out(o);
        // SAFETY: test-only read of a live output.
        let (handled, vert) = unsafe { ((*o).handled, (*o).candidate_vertical) };
        unsafe { shanjie_output_free(o) };
        (rc, handled, c, sel, cols, first, total, vert)
    }

    #[test]
    fn child_vertical() {
        if !is_child("child_vertical") {
            return;
        }
        let base: String = (0..30).map(|i| format!("ㄋㄧˇ {} -1.0\n", char::from_u32(0x4E00 + i).unwrap())).collect();
        let dir = tiny_dir("vertical", base.as_bytes());
        let e = new_engine(&dir, 0);

        // Codes, like set_prediction.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_vertical(e, 1, ptr::null_mut()) } == 1, "out NULL");
        assert!(unsafe { shanjie_engine_set_candidate_vertical(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "engine NULL");
        for v in [2, u32::MAX] {
            o = sentinel();
            assert!(unsafe { shanjie_engine_set_candidate_vertical(e, v, &mut o) } == 2 && o.is_null(), "out of range");
        }
        // The failed calls changed nothing: the window still opens horizontal.
        for c in ['s', 'u', '3'] {
            send(e, key(CHAR, c));
        }
        let h = vkey(e, key(SPACE, '\0'));
        assert!(h.1 == 1 && h.2.len() == 9 && h.4 == 0 && h.7 == 0, "default horizontal, candidate_vertical 0");
        send(e, key(ESC, '\0'));
        // 1 turns it on; the snapshot (no window open) is handled 1 with no candidates.
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_vertical(e, 1, &mut o) } == 0 && !o.is_null(), "set 1");
        let snap = read_out(o);
        assert!(unsafe { (*o).handled == 1 && (*o).candidate_vertical == 0 } && snap.0.is_empty() && snap.1 == -1);
        unsafe { shanjie_output_free(o) };

        // Kinds 14 / 15 are accepted (not code 2); 16 is not. With no vertical window they are not handled.
        for kind in [PAGE_UP, PAGE_DOWN] {
            let r = vkey(e, key(kind, '\0'));
            assert!(r.0 == 0 && r.1 == 0, "no window: accepted, not handled");
        }
        o = sentinel();
        assert!(unsafe { shanjie_engine_key(e, key(16, '\0'), &mut o) } == 2 && o.is_null(), "kind 16");

        // Vertical window: nine rows, columns 0, candidate_vertical 1; Down moves, Page Down turns by nine.
        let v = vkey(e, key(SPACE, '\0'));
        assert!(v.1 == 1 && v.2.len() == 9 && v.3 == 0 && v.4 == 0 && v.5 == 0 && v.6 == 30 && v.7 == 1, "vertical open");
        let d = vkey(e, key(DOWN, '\0'));
        assert!(d.2 == v.2 && d.3 == 1 && d.4 == 0 && d.7 == 1, "Down moves the selection, no grid");
        let p = vkey(e, key(PAGE_DOWN, '\0'));
        assert!(p.1 == 1 && p.3 == 0 && p.5 == 9 && p.2.len() == 9 && p.2 != v.2 && p.7 == 1, "Page Down by nine");
        let u = vkey(e, key(PAGE_UP, '\0'));
        assert!(u.2 == v.2 && u.5 == 0 && u.3 == 0 && u.7 == 1, "Page Up back");
        // Page Down with a modifier is not handled and the window stays.
        let m = vkey(e, ShanjieKey { kind: PAGE_DOWN, ch: 0, modifiers: 8 });
        assert!(m.1 == 0 && m.2 == v.2 && m.7 == 1, "COMMAND+Page Down passes through");
        // set_candidate_vertical(0) while the window is open: the snapshot is the open window, orientation kept.
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_vertical(e, 0, &mut o) } == 0);
        let snap = read_out(o);
        assert!(unsafe { (*o).candidate_vertical } == 1 && snap.0 == v.2 && snap.2 == 0 && snap.4 == 30, "open window unchanged");
        unsafe { shanjie_output_free(o) };
        let d = vkey(e, key(DOWN, '\0'));
        assert!(d.4 == 0 && d.7 == 1, "still vertical after the switch");
        send(e, key(ESC, '\0'));
        let h = vkey(e, key(SPACE, '\0'));
        assert!(h.2.len() == 9 && h.4 == 0 && h.7 == 0, "reopened horizontal");
        assert!(vkey(e, key(DOWN, '\0')).4 == 9, "horizontal Down expands the grid");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn candidate_vertical_through_the_c_abi() {
        let (ok, out, _) = run_child("child_vertical", false);
        assert!(ok, "vertical child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
    }

    // ---- S2c: load_lm / set_profile ----

    /// SJLM0001 (tools/build_lm.py): vocab `<s> </s> 心 鑫`, N 10, eos 4, D 0.75; one context `<s>`
    /// (total 4: 心 4). With the lexicon of `child_lm` (鑫 -1.0, 心 -4.0 for ㄒㄧㄣ) the single-syllable
    /// path picks 鑫 without LM and with chat (λ 0.5), 心 with formal (λ 0.7).
    fn tiny_lm() -> Vec<u8> {
        let mut b = b"SJLM0001".to_vec();
        b.extend(4u32.to_le_bytes());
        b.extend(10u64.to_le_bytes());
        b.extend(4u64.to_le_bytes());
        b.extend(0.75f64.to_le_bytes());
        for w in ["<s>", "</s>", "心", "鑫"] {
            b.extend((w.len() as u16).to_le_bytes());
            b.extend(w.as_bytes());
        }
        for u in [0u64, 0, 4, 1] {
            b.extend(u.to_le_bytes());
        }
        b.extend(1u32.to_le_bytes()); // contexts
        b.extend(0u32.to_le_bytes()); // ctx id <s>
        b.extend(4u64.to_le_bytes()); // ctx total
        for o in [0u32, 1] {
            b.extend(o.to_le_bytes());
        }
        b.extend(1u32.to_le_bytes()); // entries
        b.extend(2u32.to_le_bytes()); // next 心
        b.extend(4u32.to_le_bytes()); // count
        b
    }

    /// Types ㄒㄧㄣ (`v u p space`); returns the preedit.
    fn type_xin(e: *mut ShanjieEngine) -> String {
        for c in ['v', 'u', 'p'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        let (rc, preedit, _) = send(e, key(SPACE, '\0'));
        assert!(rc == 0, "typing");
        preedit
    }

    /// Calls set_profile; returns (code, out was NULL, handled, preedit, commit) and frees the output.
    fn profile(e: *mut ShanjieEngine, p: u32) -> (i32, bool, i32, String, String) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_profile(e, p, &mut o) };
        if o.is_null() {
            return (rc, true, 0, String::new(), String::new());
        }
        // SAFETY: test-only read of a live output.
        let r = unsafe {
            let s = |p| CStr::from_ptr(p).to_str().unwrap().to_string();
            (rc, false, (*o).handled, s((*o).preedit), s((*o).commit))
        };
        unsafe { shanjie_output_free(o) };
        r
    }

    #[test]
    fn child_lm() {
        if !is_child("child_lm") {
            return;
        }
        let dir = tiny_dir("lm", "ㄒㄧㄣ 鑫 -1.0\nㄒㄧㄣ 心 -4.0\nㄒㄧ 希 -2.0\nㄢ 安 -2.0\nㄒㄧ-ㄢ 西安 -1.5\nㄒㄧㄢ 先 -1.2\n".as_bytes());
        let lm_path = dir.join("tiny.sjlm");
        std::fs::write(&lm_path, tiny_lm()).unwrap();
        let classes_path = dir.join("classes.sjc");
        let garbage = dir.join("garbage.sjlm");
        std::fs::write(&garbage, b"SJLM0001 not a model").unwrap();
        let c = |p: &Path| CString::new(p.to_str().unwrap()).unwrap();
        let (lm_c, garbage_c, missing_c) = (c(&lm_path), c(&garbage), c(&dir.join("missing.sjlm")));
        let bad_utf8 = CString::new(vec![0xffu8, 0xfe]).unwrap();
        let e = new_engine(&dir, 0);
        let enter = |e| send(e, key(ENTER, '\0')).2;

        // No LM: unigram; set_profile is remembered but changes nothing yet.
        assert!(type_xin(e) == "鑫", "unigram without LM");
        let (rc, null, handled, preedit, commit) = profile(e, 1);
        assert!(rc == 0 && !null && handled == 1 && preedit == "鑫" && commit.is_empty(), "profile without LM");
        assert!(profile(e, 0).0 == 0, "back to chat");
        assert!(enter(e) == "鑫", "commit without LM");

        // load_lm codes 1, 2, 3; each leaves "no LM".
        assert!(unsafe { shanjie_engine_load_lm(ptr::null_mut(), lm_c.as_ptr()) } == 1, "load engine NULL");
        assert!(unsafe { shanjie_engine_load_lm(e, ptr::null()) } == 1, "load path NULL");
        assert!(unsafe { shanjie_engine_load_lm(e, bad_utf8.as_ptr()) } == 2, "load non-UTF-8");
        assert!(unsafe { shanjie_engine_load_lm(e, missing_c.as_ptr()) } == 3, "load missing file");
        assert!(unsafe { shanjie_engine_load_lm(e, garbage_c.as_ptr()) } == 3, "load garbage file");
        // S2k: a directory with the model but no classes.sjc is a failed load, never a silent class-less model.
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load without classes.sjc");
        // K 0: classes 1 and 2 are <s> and </s>; the two words have none, so the tiny model's numbers stay as they are.
        let tiny = tiny_lm();
        let (cls, emit) = ([1u16, 2, 0xFFFF, 0xFFFF], [1.0, 1.0, 0.0, 0.0]);
        std::fs::write(&classes_path, crate::lm::test_classes(&tiny, 0, 0.8, &cls, &emit, &[0.1; 9])).unwrap();
        // An engine without data_dir is not reachable through the ABI (only `new` creates engines);
        // the closest cases are overlay-add.tsv, names-add.tsv or demote.tsv vanishing from data_dir after `new`:
        // load_lm reads them again (`stream_capping_word_bits` for the first two, demote.tsv and std-exempt.tsv), so any one fails with code 3.
        std::fs::rename(dir.join("overlay-add.tsv"), dir.join("overlay-add.bak")).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load without overlay-add.tsv");
        std::fs::rename(dir.join("overlay-add.bak"), dir.join("overlay-add.tsv")).unwrap();
        std::fs::rename(dir.join("names-add.tsv"), dir.join("names-add.bak")).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load without names-add.tsv");
        std::fs::rename(dir.join("names-add.bak"), dir.join("names-add.tsv")).unwrap();
        std::fs::rename(dir.join("demote.tsv"), dir.join("demote.bak")).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load without demote.tsv");
        std::fs::rename(dir.join("demote.bak"), dir.join("demote.tsv")).unwrap();
        // docs/spec/decoder.md §2.3: load_lm reads variant-order.tsv again, so a file gone or broken since `new` fails with code 3.
        std::fs::rename(dir.join("variant-order.tsv"), dir.join("variant-order.bak")).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load without variant-order.tsv");
        std::fs::write(dir.join("variant-order.tsv"), "ㄅ\t甲\n").unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load with a malformed variant-order.tsv");
        std::fs::remove_file(dir.join("variant-order.tsv")).unwrap();
        std::fs::rename(dir.join("variant-order.bak"), dir.join("variant-order.tsv")).unwrap();
        // docs/spec/decoder.md §5: std-exempt.tsv is required like the others, a malformed one fails the same way, never a silent table without it.
        std::fs::rename(dir.join("std-exempt.tsv"), dir.join("std-exempt.bak")).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load without std-exempt.tsv");
        std::fs::write(dir.join("std-exempt.tsv"), "ㄅㄛ 波 extra\n").unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 3, "load with a malformed std-exempt.tsv");
        std::fs::remove_file(dir.join("std-exempt.tsv")).unwrap();
        std::fs::rename(dir.join("std-exempt.bak"), dir.join("std-exempt.tsv")).unwrap();
        assert!(type_xin(e) == "鑫" && profile(e, 1).3 == "鑫", "failed loads left no LM");
        assert!(profile(e, 0).0 == 0 && enter(e) == "鑫", "still unigram");

        // Success: the display is not recomputed by the load itself; the next change uses the LM.
        assert!(send(e, key(CHAR, 'v')).0 == 0, "typing");
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 0, "load ok");
        for c in ['u', 'p'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        assert!(send(e, key(SPACE, '\0')).1 == "鑫", "chat with LM");
        let (rc, null, handled, preedit, commit) = profile(e, 1);
        assert!(rc == 0 && !null && handled == 1 && preedit == "心" && commit.is_empty(), "formal snapshot");
        assert!(enter(e) == "心", "formal commit");

        // set_abbreviation with a model: two initials are two units, turning it off drops them; set_candidate_length_cap recomputes the row (docs/spec/prediction.md §3.3, §6, §7).
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_abbreviation(e, 1, &mut o) } == 0 && !o.is_null(), "abbreviation on");
        unsafe { shanjie_output_free(o) };
        for c in ['v', 'u'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing xi");
        }
        let cands_of = |o: *mut ShanjieOutput| -> Vec<String> {
            unsafe {
                let n = (*o).candidate_count as usize;
                (0..n).map(|i| CStr::from_ptr(*(*o).candidates.add(i)).to_str().unwrap().to_string()).collect()
            }
        };
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, 0, &mut o) } == 0 && !o.is_null(), "cap off");
        let row_off = cands_of(o);
        unsafe { shanjie_output_free(o) };
        assert!(row_off.iter().any(|w| w == "西安"), "cap off holds 西安");
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, 1, &mut o) } == 0 && !o.is_null(), "cap on");
        let row_on = cands_of(o);
        unsafe { shanjie_output_free(o) };
        assert!(!row_on.iter().any(|w| w == "西安") && row_on.iter().any(|w| w == "希") && row_on != row_off, "cap on recomputes row without 西安");
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, 2, &mut o) } == 2 && o.is_null(), "cap 2 invalid");
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_candidate_length_cap(e, 0, &mut o) } == 0 && !o.is_null(), "cap off back");
        assert!(cands_of(o) == row_off, "cap off restores row");
        unsafe { shanjie_output_free(o) };
        assert!(send(e, key(ESC, '\0')).0 == 0, "esc xi");
        assert!(send(e, key(CHAR, 'v')).0 == 0, "typing");
        assert!(send(e, key(CHAR, 'q')).1.chars().count() == 2, "two units");
        o = sentinel();
        assert!(unsafe { shanjie_engine_set_abbreviation(e, 0, &mut o) } == 0 && !o.is_null(), "abbreviation off with two units");
        assert!(unsafe { CStr::from_ptr((*o).preedit) }.to_bytes().is_empty(), "off drops the units");
        unsafe { shanjie_output_free(o) };

        // A failed load keeps the loaded model.
        assert!(unsafe { shanjie_engine_load_lm(e, garbage_c.as_ptr()) } == 3, "garbage after success");
        assert!(type_xin(e) == "心", "previous LM kept");

        // set_profile codes 1, 2 (state unchanged).
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_profile(e, 0, ptr::null_mut()) } == 1, "profile out NULL");
        assert!(unsafe { shanjie_engine_set_profile(ptr::null_mut(), 0, &mut o) } == 1 && o.is_null(), "profile engine NULL");
        for p in [2, 7, u32::MAX] {
            let (rc, null, ..) = profile(e, p);
            assert!(rc == 2 && null, "profile out of range");
        }
        assert!(send(e, key(LEFT, '\0')).1 == "心", "invalid profile changed nothing");

        // set_profile code 4 (injected panic): NULL out, composition discarded, LM and profile kept.
        ARMED.with(|a| a.set(true));
        let (rc, null, ..) = profile(e, 1);
        assert!(rc == 4 && null, "panic maps to code 4 with NULL out");
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit.is_empty(), "composition discarded after code 4");
        assert!(type_xin(e) == "心", "LM and formal kept after code 4");

        // reset keeps LM and profile.
        for mode in [0, 1] {
            let mut o = ptr::null_mut();
            assert!(unsafe { shanjie_engine_reset(e, mode, &mut o) } == 0, "reset");
            unsafe { shanjie_output_free(o) };
            assert!(type_xin(e) == "心", "reset keeps LM and profile");
        }
        assert!(profile(e, 0).3 == "鑫", "chat again");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn load_lm_and_set_profile_codes() {
        let (ok, out, err) = run_child("child_lm", false);
        assert!(ok, "LM child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }

    /// docs/spec/decoder.md §1.2 through the C ABI: a trigram table beside the model that is corrupt (flipped magic,
    /// truncated) or a dangling symlink fails `shanjie_engine_load_lm` with 3, for either file (the engine reads both) and with the old
    /// model kept; the same file good loads with 0, and a missing one only turns that profile's table off (0). The model, classes and
    /// the other table are good in every case, so the 3 can only come from the file under test.
    #[test]
    fn load_lm_refuses_a_bad_trigram_table() {
        let (ok, out, err) = run_child("child_lm_tables", false);
        assert!(ok, "LM tables child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }

    #[test]
    fn child_lm_tables() {
        if !is_child("child_lm_tables") {
            return;
        }
        let dir = tiny_dir("lmtables", "ㄒㄧㄣ 鑫 -1.0\nㄒㄧㄣ 心 -4.0\n".as_bytes());
        let tiny = tiny_lm();
        std::fs::write(dir.join("tiny.sjlm"), &tiny).unwrap();
        let (cls, emit) = ([1u16, 2, 0xFFFF, 0xFFFF], [1.0, 1.0, 0.0, 0.0]);
        std::fs::write(dir.join("classes.sjc"), crate::lm::test_classes(&tiny, 0, 0.8, &cls, &emit, &[0.1; 9])).unwrap();
        let lm_c = CString::new(dir.join("tiny.sjlm").to_str().unwrap()).unwrap();
        let load = |e| unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) };
        // (<s>, <s>) -> 心 4 of 4: a valid table for the toy model.
        let good = crate::lm::test_tri(&tiny, 0.75, &[((0, 0), 4, &[(2, 4)])]);
        // Windows cannot rewrite or delete a file that is mapped, and a loaded engine maps both tables. So there the engine that must
        // "keep the old model" through a failed load is loaded from this untouched copy; the load that fails still reads `dir`.
        #[cfg(windows)]
        let (spare_dir, spare_c) = {
            let spare = dir.with_file_name(format!("shanjie-ffi-{}-lmtables-spare", std::process::id()));
            std::fs::create_dir_all(&spare).unwrap();
            for (f, bytes) in [("tiny.sjlm", &tiny), ("trigram.sjt3", &good), ("trigram-chat.sjt3", &good)] {
                std::fs::write(spare.join(f), bytes).unwrap();
            }
            std::fs::copy(dir.join("classes.sjc"), spare.join("classes.sjc")).unwrap();
            let c = CString::new(spare.join("tiny.sjlm").to_str().unwrap()).unwrap();
            (spare, c)
        };
        for (name, other) in [("trigram.sjt3", "trigram-chat.sjt3"), ("trigram-chat.sjt3", "trigram.sjt3")] {
            let (file, other_file) = (dir.join(name), dir.join(other));
            std::fs::write(&other_file, &good).unwrap();
            std::fs::write(&file, &good).unwrap();
            let e = new_engine(&dir, 0);
            assert!(load(e) == 0, "{name}: both tables good");
            assert!(type_xin(e) == "鑫", "{name}: model loaded");
            #[cfg(windows)]
            let e = {
                unsafe { shanjie_engine_free(e) };
                let e = new_engine(&dir, 0);
                assert!(unsafe { shanjie_engine_load_lm(e, spare_c.as_ptr()) } == 0, "{name}: the untouched copy loads");
                assert!(type_xin(e) == "鑫", "{name}: copy loaded");
                e
            };
            let mut flipped = good.clone();
            flipped[0] ^= 1;
            for (what, damage) in [("corrupt magic", 0), ("truncated", 1), #[cfg(unix)] ("dangling symlink", 2)] {
                std::fs::remove_file(&file).ok();
                match damage {
                    0 => std::fs::write(&file, &flipped).unwrap(),
                    1 => std::fs::write(&file, &good[..good.len() - 1]).unwrap(),
                    _ => {
                        #[cfg(unix)]
                        std::os::unix::fs::symlink(dir.join("missing.sjt3"), &file).unwrap();
                    }
                }
                assert!(load(e) == 3, "{name}: {what} must fail the load");
                assert!(profile(e, 1).3 == "心", "{name}: {what}: the loaded model is kept (formal reads 心, no model reads 鑫)");
                assert!(profile(e, 0).0 == 0);
                let fresh = new_engine(&dir, 0);
                assert!(load(fresh) == 3 && type_xin(fresh) == "鑫" && profile(fresh, 1).3 == "鑫", "{name}: {what}: a fresh engine ends with no LM");
                unsafe { shanjie_engine_free(fresh) };
            }
            std::fs::remove_file(&file).unwrap();
            assert!(load(e) == 0, "{name}: a missing table is only that profile off");
            unsafe { shanjie_engine_free(e) };
        }
        #[cfg(windows)]
        std::fs::remove_dir_all(spare_dir).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// docs/spec/windows-tip.md §2.5: Windows persists learning records in `learning.tsv` across
    /// `shanjie_engine_learning_open` and removes them on `shanjie_engine_learning_clear`.
    #[cfg(windows)]
    #[test]
    fn child_win_learn() {
        if !is_child("child_win_learn") {
            return;
        }
        let dir = tiny_dir("winlearn", "ㄒㄧㄣ 鑫 -1.0\nㄒㄧㄣ 心 -4.0\n".as_bytes());
        let lm_path = dir.join("tiny.sjlm");
        let tiny = tiny_lm();
        std::fs::write(&lm_path, &tiny).unwrap();
        let (cls, emit) = ([1u16, 2, 0xFFFF, 0xFFFF], [1.0, 1.0, 0.0, 0.0]);
        std::fs::write(dir.join("classes.sjc"), crate::lm::test_classes(&tiny, 0, 0.8, &cls, &emit, &[0.1; 9])).unwrap();
        let lm_c = CString::new(lm_path.to_str().unwrap()).unwrap();
        let learn_dir = dir.join("learning");
        let learn_c = CString::new(learn_dir.to_str().unwrap()).unwrap();
        let left_c = CString::new("你好").unwrap();

        let e = new_engine(&dir, 0);
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 0);
        assert!(unsafe { shanjie_engine_learning_open(e, ptr::null()) } == 1, "NULL dir is 1");
        assert!(unsafe { shanjie_engine_learning_clear(e) } == 3, "no store yet");
        assert!(unsafe { shanjie_engine_learning_open(e, learn_c.as_ptr()) } == 0, "learning_open succeeds on Windows");
        assert!(learn_dir.is_dir(), "learning directory created");
        assert!(unsafe { shanjie_engine_set_learning(e, 1) } == 0);
        assert!(unsafe { shanjie_engine_set_left_context(e, left_c.as_ptr()) } == 0);
        // Baseline top-1 under tiny_lm (chat profile) is 鑫; re-pick 心 and commit so it persists.
        assert!(type_xin(e) == "鑫", "baseline under tiny_lm chat profile is 鑫");
        let mut o = ptr::null_mut();
        assert!(unsafe { shanjie_engine_key(e, key(SPACE, '\0'), &mut o) } == 0 && !o.is_null());
        let cands = read_out(o).0;
        unsafe { shanjie_output_free(o) };
        let alt_idx = cands.iter().position(|w| w == "心").expect("心 in candidates") as u32;
        o = ptr::null_mut();
        assert!(unsafe { shanjie_engine_pick(e, alt_idx, &mut o) } == 0 && !o.is_null());
        unsafe { shanjie_output_free(o) };
        assert!(send(e, key(ENTER, '\0')).2 == "心");
        let mut flags = 99u32;
        assert!(unsafe { shanjie_engine_learning_status(e, &mut flags) } == 0 && flags == 0);
        assert!(learn_dir.join(crate::learn_store::FILE).is_file(), "learning.tsv written");
        unsafe { shanjie_engine_free(e) };

        // Fresh engine reloads the persisted record from disk, then clears it.
        let e2 = new_engine(&dir, 0);
        assert!(unsafe { shanjie_engine_load_lm(e2, lm_c.as_ptr()) } == 0);
        assert!(unsafe { shanjie_engine_learning_open(e2, learn_c.as_ptr()) } == 0);
        assert!(unsafe { shanjie_engine_set_left_context(e2, left_c.as_ptr()) } == 0);
        assert!(type_xin(e2) == "心", "persisted pick survives reopen");
        assert!(unsafe { shanjie_engine_learning_clear(e2) } == 0);
        assert!(!learn_dir.join(crate::learn_store::FILE).exists(), "clear deleted learning.tsv");
        flags = 99u32;
        assert!(unsafe { shanjie_engine_learning_status(e2, &mut flags) } == 0 && flags == 0);
        unsafe { shanjie_engine_free(e2) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn learning_open_persists_and_clears_on_windows() {
        let (ok, out, _) = run_child("child_win_learn", false);
        assert!(ok, "win_learn child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
    }

    /// Digits (docs/spec/english-mixed.md §13.1) through the C ABI: a data directory with a tiny `digits.tsv`, the tiny model, `set_english(1)`:
    /// 2 0 2 6 Enter commits "2026"; with `set_english(0)` the same keys are the old Zhuyin keys.
    #[test]
    fn child_digits() {
        if !is_child("child_digits") {
            return;
        }
        let dir = tiny_dir("digits", "ㄒㄧㄣ 鑫 -1.0\n".as_bytes());
        let mut table = String::from("T\t1000\nN\t100\nS\t10\nD\t<s>\t5\t100\n");
        for k in 1..=9 {
            table += &format!("L\t{k}\t10\n");
        }
        table += "L\t10+\t10\n";
        for c in "0123456789./-".chars() {
            table += &format!("C\t{c}\t10\n");
        }
        std::fs::write(dir.join("digits.tsv"), table).unwrap();
        let lm_path = dir.join("tiny.sjlm");
        let tiny = tiny_lm();
        std::fs::write(&lm_path, &tiny).unwrap();
        let (cls, emit) = ([1u16, 2, 0xFFFF, 0xFFFF], [1.0, 1.0, 0.0, 0.0]);
        std::fs::write(dir.join("classes.sjc"), crate::lm::test_classes(&tiny, 0, 0.8, &cls, &emit, &[0.1; 9])).unwrap();
        let e = new_engine(&dir, 0);
        let c = CString::new(lm_path.to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, c.as_ptr()) } == 0, "load_lm");
        let keys = |e, s: &str| s.chars().map(|ch| send(e, key(CHAR, ch))).last().unwrap();
        assert!(set_english(e, 1) == 0);
        keys(e, "2026");
        let (rc, _, commit) = send(e, key(ENTER, '\0'));
        assert!(rc == 0 && commit == "2026", "set_english(1): 2026 Enter commits the digits");
        assert!(set_english(e, 0) == 0);
        let (rc, preedit, _) = send(e, key(CHAR, '2'));
        assert!(rc == 0 && preedit == "ㄉ", "set_english(0): the old Zhuyin key");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn digits_through_the_c_abi() {
        let (ok, out, err) = run_child("child_digits", false);
        assert!(ok, "digits child failed: {out} {err}");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
        assert!(!out.contains("2026") && !err.contains("2026"), "the keys leaked");
    }

    // ---- zhen-mixed: set_english (docs/spec/english-mixed.md §12) ----

    /// set_english; returns the code and frees the output.
    fn set_english(e: *mut ShanjieEngine, on: u32) -> i32 {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_english(e, on, &mut o) };
        if rc == 0 {
            unsafe { shanjie_output_free(o) };
        } else {
            assert!(o.is_null(), "*out NULL on a non-zero code");
        }
        rc
    }

    /// set_english_overwrite; returns the code and frees the output.
    fn set_overwrite(e: *mut ShanjieEngine, on: u32) -> i32 {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_english_overwrite(e, on, &mut o) };
        if rc == 0 {
            unsafe { shanjie_output_free(o) };
        } else {
            assert!(o.is_null(), "*out NULL on a non-zero code");
        }
        rc
    }

    /// set_english_key_order; returns the code and frees the output.
    fn set_key_order(e: *mut ShanjieEngine, on: u32) -> i32 {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_english_key_order(e, on, &mut o) };
        if rc == 0 {
            unsafe { shanjie_output_free(o) };
        } else {
            assert!(o.is_null(), "*out NULL on a non-zero code");
        }
        rc
    }

    /// set_english_reversal_guard; returns the code and frees the output.
    fn set_reversal_guard(e: *mut ShanjieEngine, on: u32) -> i32 {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_english_reversal_guard(e, on, &mut o) };
        if rc == 0 {
            unsafe { shanjie_output_free(o) };
        } else {
            assert!(o.is_null(), "*out NULL on a non-zero code");
        }
        rc
    }

    /// Types `keys` (Space for `_`); the last output's (candidates, commit, preedit), freed.
    fn type_out(e: *mut ShanjieEngine, keys: &str) -> (Vec<String>, String, String) {
        let mut last = (Vec::new(), String::new(), String::new());
        for c in keys.chars() {
            let mut o = ptr::null_mut();
            let k = if c == '_' { key(SPACE, '\0') } else { key(CHAR, c) };
            assert!(unsafe { shanjie_engine_key(e, k, &mut o) } == 0, "typing");
            // SAFETY: test-only read of a live output.
            last = unsafe {
                let s = |p| CStr::from_ptr(p).to_str().unwrap().to_string();
                let n = (*o).candidate_count as usize;
                let cands = (0..n).map(|i| s(*(*o).candidates.add(i))).collect();
                (cands, s((*o).commit), s((*o).preedit))
            };
            unsafe { shanjie_output_free(o) };
        }
        last
    }

    #[test]
    fn child_english() {
        if !is_child("child_english") {
            return;
        }
        let dir = tiny_dir("english", "ㄒㄧㄣ 鑫 -1.0\nㄋㄠ 鬧 -1.0\n".as_bytes());
        let e = new_engine(&dir, 0);
        // set_english codes, like set_abbreviation.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_english(e, 1, ptr::null_mut()) } == 1, "set_english out NULL");
        assert!(unsafe { shanjie_engine_set_english(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "set_english engine NULL");
        for v in [2, u32::MAX] {
            assert!(set_english(e, v) == 2, "set_english out of range");
        }
        // `rust` reverts and no window opens.
        assert!(set_english(e, 1) == 0);
        let (cands, _, preedit) = type_out(e, "rust_");
        assert!(cands.is_empty() && preedit == "rust", "no window");
        assert!(send(e, key(ESC, '\0')).0 == 0);

        // set_english_overwrite (docs/spec/english-mixed.md §11): the codes of set_english.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_english_overwrite(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "overwrite engine NULL");
        assert!(unsafe { shanjie_engine_set_english_overwrite(e, 1, ptr::null_mut()) } == 1, "overwrite out NULL");
        for v in [2, u32::MAX] {
            assert!(set_overwrite(e, v) == 2, "overwrite out of range");
        }
        // Through the C ABI, on by default: `o k` reverts to the raw keys, Space makes the one English token; nothing is committed
        // and no candidate window opens (docs/spec/english-mixed.md §13.1).
        let (cands, commit, preedit) = type_out(e, "ok");
        assert!(cands.is_empty() && commit.is_empty() && preedit == "ok", "the raw keys are the preedit");
        let (cands, commit, preedit) = type_out(e, "_");
        assert!(cands.is_empty() && commit.is_empty() && preedit == "ok", "the token stays in the composition");
        let (_, preedit, commit) = send(e, key(ENTER, '\0'));
        assert!(preedit.is_empty() && commit == "ok", "Enter sends it");
        let (cands, commit, preedit) = type_out(e, "gta6_");
        assert!(cands.is_empty() && commit.is_empty() && preedit == "gta6", "letters and a digit in one token");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        // Off: a fourth key over the same column replaces, as it always did; on again, it reverts.
        assert!(set_overwrite(e, 0) == 0);
        let (_, _, preedit) = type_out(e, "vupp");
        assert!(preedit == "ㄒㄧㄣ", "off: the key replaces");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        assert!(set_overwrite(e, 1) == 0);
        let (_, _, preedit) = type_out(e, "vupp");
        assert!(preedit == "vupp", "on: the raw keys");
        // Esc right after a revert brings the Zhuyin back; the second one clears it (docs/spec/english-mixed.md §4.2, §4.3, §4.5).
        assert!(send(e, key(ESC, '\0')).1 == "ㄒㄧㄣ");
        assert!(send(e, key(ESC, '\0')).1.is_empty());
        // set_english_reversal_guard (docs/spec/english-mixed.md §1.1, §3.2): the codes of set_english_key_order, then the switch through the C ABI.
        // On (the default) `l s` Space is the Chinese ㄋㄠ although the key-order switch is on; off, it is the English token `ls`.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_english_reversal_guard(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "guard engine NULL");
        assert!(unsafe { shanjie_engine_set_english_reversal_guard(e, 1, ptr::null_mut()) } == 1, "guard out NULL");
        for v in [2, u32::MAX] {
            assert!(set_reversal_guard(e, v) == 2, "guard out of range");
        }
        let (_, _, preedit) = type_out(e, "ls_");
        assert!(preedit != "ls" && !preedit.is_empty(), "guard on by default: Chinese, {preedit}");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        assert!(set_reversal_guard(e, 0) == 0);
        let (_, _, preedit) = type_out(e, "ls_");
        assert!(preedit == "ls", "guard off: the English token");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        // set_english_auto (docs/spec/english-mixed.md §16.7): the same codes; no table is loaded here, so the switch changes no key.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_english_auto(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "auto engine NULL");
        assert!(unsafe { shanjie_engine_set_english_auto(e, 1, ptr::null_mut()) } == 1, "auto out NULL");
        for v in [2, u32::MAX, 0, 1] {
            let mut o: *mut ShanjieOutput = sentinel();
            let rc = unsafe { shanjie_engine_set_english_auto(e, v, &mut o) };
            assert!(rc == if v > 1 { 2 } else { 0 } && o.is_null() == (v > 1), "auto codes");
            if rc == 0 {
                assert!(unsafe { (*o).handled } == 1);
                unsafe { shanjie_output_free(o) };
            }
        }
        // The key-order cases below are trigger (b) itself, so the guard stays off for them.
        // set_english_key_order (docs/spec/english-mixed.md §11): the codes of set_english_overwrite, then the switch through the C ABI. On
        // (the default), `p v` is out of column order and reverts; off, the symbol goes into its column.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_english_key_order(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "key order engine NULL");
        assert!(unsafe { shanjie_engine_set_english_key_order(e, 1, ptr::null_mut()) } == 1, "key order out NULL");
        for v in [2, u32::MAX] {
            assert!(set_key_order(e, v) == 2, "key order out of range");
        }
        let (_, _, preedit) = type_out(e, "pv");
        assert!(preedit == "pv", "key order on by default");
        assert!(send(e, key(ESC, '\0')).1 == "ㄒㄣ");
        assert!(send(e, key(ESC, '\0')).1.is_empty());
        assert!(set_key_order(e, 0) == 0);
        let (_, _, preedit) = type_out(e, "pv");
        assert!(preedit == "ㄒㄣ", "key order off: today");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        assert!(set_key_order(e, 1) == 0);
        // The last two fields (docs/spec/english-mixed.md §4.6): an open English run, in UTF-16 units of `preedit`; 0 and 0 otherwise.
        let fields = |k: ShanjieKey| {
            let mut o = ptr::null_mut();
            assert!(unsafe { shanjie_engine_key(e, k, &mut o) } == 0, "typing");
            // SAFETY: test-only read of a live output.
            let r = unsafe { (CStr::from_ptr((*o).preedit).to_str().unwrap().to_string(), (*o).english_run_utf16_start, (*o).english_run_utf16_len) };
            unsafe { shanjie_output_free(o) };
            r
        };
        type_out(e, "vup_"); // ㄒㄧㄣ with tone 1: one Chinese character in front
        let r = fields(ShanjieKey { kind: CHAR, ch: 'w' as u32, modifiers: 1 });
        assert!(r.0.chars().count() == 2 && r.1 == 1 && r.2 == 1, "the run `W` after the character: {r:?}");
        let r = fields(key(CHAR, 'i'));
        assert!(r.1 == 1 && r.2 == 2, "{r:?}");
        let r = fields(key(SPACE, '\0'));
        assert!(r.1 == 0 && r.2 == 0, "the run ended: 0 and 0, {r:?}");
        assert!(send(e, key(ESC, '\0')).0 == 0);
        // set_ascii (docs/spec/keys-and-composition.md §9.3): the codes of set_english, then the state through the C ABI.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_ascii(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "ascii engine NULL");
        assert!(unsafe { shanjie_engine_set_ascii(e, 1, ptr::null_mut()) } == 1, "ascii out NULL");
        for v in [2, u32::MAX] {
            let mut o: *mut ShanjieOutput = sentinel();
            assert!(unsafe { shanjie_engine_set_ascii(e, v, &mut o) } == 2 && o.is_null(), "ascii out of range");
        }
        // ㄏ then ASCII: the snapshot is the run `c` (bold range), the next `1` is a character, Enter sends them.
        type_out(e, "c");
        let mut o = ptr::null_mut();
        assert!(unsafe { shanjie_engine_set_ascii(e, 1, &mut o) } == 0);
        // SAFETY: test-only read of a live output.
        let r = unsafe { (CStr::from_ptr((*o).preedit).to_str().unwrap().to_string(), (*o).handled, (*o).english_run_utf16_start, (*o).english_run_utf16_len) };
        unsafe { shanjie_output_free(o) };
        assert!(r == ("c".to_string(), 1, 0, 1), "{r:?}");
        let r = fields(key(CHAR, '1'));
        assert!(r.0 == "c1" && r.1 == 0 && r.2 == 2, "{r:?}");
        assert!(send(e, key(ENTER, '\0')).2 == "c1");
        let mut o = ptr::null_mut();
        assert!(unsafe { shanjie_engine_set_ascii(e, 0, &mut o) } == 0);
        unsafe { shanjie_output_free(o) };
        // Off: the same keys no longer revert.
        assert!(set_english(e, 0) == 0);
        let (_, _, preedit) = type_out(e, "ok");
        assert!(preedit == "ㄜ", "off");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn english_codes_through_the_c_abi() {
        let (ok, out, err) = run_child("child_english", false);
        assert!(ok, "english child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
        let all = format!("{out}{err}");
        assert!(!all.contains("shanjie-ffi-") && !all.contains("rust") && !all.contains("google"), "a path or a word leaked");
    }

    // ---- fuzzy input: set_fuzzy (docs/spec/decoder.md §6.2) ----

    /// Calls set_fuzzy; returns (code, out was NULL, handled, preedit, commit) and frees the output.
    fn fuzzy(e: *mut ShanjieEngine, flags: u32) -> (i32, bool, i32, String, String) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_fuzzy(e, flags, &mut o) };
        if o.is_null() {
            return (rc, true, 0, String::new(), String::new());
        }
        // SAFETY: test-only read of a live output.
        let r = unsafe {
            let s = |p| CStr::from_ptr(p).to_str().unwrap().to_string();
            (rc, false, (*o).handled, s((*o).preedit), s((*o).commit))
        };
        unsafe { shanjie_output_free(o) };
        r
    }

    #[test]
    fn child_fuzzy() {
        if !is_child("child_fuzzy") {
            return;
        }
        // 星 (ㄒㄧㄥ) beside 鑫 and 心 (ㄒㄧㄣ); the toy model likes 鑫 (see `tiny_lm`), and 星 is scored low enough that 鑫 beats it with the pair on even after
        // the sound penalty (`fuzzy::DELTA_SOUND`, 2.5).
        let dir = tiny_dir("fuzzy", "ㄒㄧㄣ 鑫 -1.0\nㄒㄧㄣ 心 -4.0\nㄒㄧㄥ 星 -6.0\n".as_bytes());
        let lm_path = dir.join("tiny.sjlm");
        std::fs::write(&lm_path, tiny_lm()).unwrap();
        let tiny = tiny_lm();
        let (cls, emit) = ([1u16, 2, 0xFFFF, 0xFFFF], [1.0, 1.0, 0.0, 0.0]);
        std::fs::write(dir.join("classes.sjc"), crate::lm::test_classes(&tiny, 0, 0.8, &cls, &emit, &[0.1; 9])).unwrap();
        let lm_c = CString::new(lm_path.to_str().unwrap()).unwrap();
        let e = new_engine(&dir, 0);
        assert!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) } == 0, "load ok");

        // NULLs are 1 (and *out is NULL for a NULL engine).
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_fuzzy(e, 1, ptr::null_mut()) } == 1, "out NULL");
        assert!(unsafe { shanjie_engine_set_fuzzy(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "engine NULL");

        // Types ㄒㄧㄥ (`v u /`): the toy model's exact answer is 星.
        for c in ['v', 'u', '/'] {
            assert!(send(e, key(CHAR, c)).0 == 0, "typing");
        }
        let shown = send(e, key(SPACE, '\0')).1;
        assert!(shown == "星", "exact reading, got {shown}");

        // Any bit above bit 5 is 2 with a NULL out and the state unchanged: 0b100_0001 must not turn bit 0 on.
        for flags in [64, 65, 0xffff_ffff] {
            let (rc, null, ..) = fuzzy(e, flags);
            assert!(rc == 2 && null, "undefined bit {flags}");
        }
        assert!(send(e, key(LEFT, '\0')).1 == "星", "a refused call changed nothing");
        // Bit 0 (ㄣ/ㄥ) is 0 with the snapshot of the recomputed composition: 鑫 is read through ㄒㄧㄥ.
        let (rc, null, handled, preedit, commit) = fuzzy(e, 1);
        assert!(rc == 0 && !null && handled == 1 && commit.is_empty(), "snapshot");
        assert!(preedit == "鑫", "the composition is recomputed with the pair on, got {preedit}");
        // 0, 31 and 63 (bit 5, one-symbol slips) are valid; 0 puts the exact answer back.
        assert!(fuzzy(e, 31).0 == 0);
        assert!(fuzzy(e, 63).0 == 0 && fuzzy(e, 32).0 == 0, "bit 5 is a defined bit");
        let (rc, _, _, preedit, _) = fuzzy(e, 0);
        assert!(rc == 0 && preedit == "星", "all off again");
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fuzzy_codes_through_the_c_abi() {
        let (ok, out, err) = run_child("child_fuzzy", false);
        assert!(ok, "fuzzy child failed: {out}{err}");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!format!("{out}{err}").contains("shanjie-ffi-"), "a path leaked");
    }

    // ---- S7c-2a: load_tinylm, set_rerank, take / run / apply / free (docs/spec/semantic-rerank.md §10) ----

    /// dev302 row 12 (as engine_lm.rs counts it): the n-gram shows RERANK_NGRAM, and the toy model below changes it.
    const RERANK_ROW: usize = 12;
    const RERANK_NGRAM: &str = "我在家";
    /// docs/spec/semantic-rerank.md §10: an ASCII marker in the left text that reaches a job (the last L = 8 characters of "我說zqxjvk ";
    /// no Han tail, so the n-gram decodes as without a left text).
    const LEFT_MARKER: &str = "zqxjvk";

    fn set_left(e: *mut ShanjieEngine, text: &str) -> i32 {
        let c = CString::new(text).unwrap();
        unsafe { shanjie_engine_set_left_context(e, c.as_ptr()) }
    }

    /// The version 1 file at `p` rewritten as version 5 declaring the left-context length `l` (docs/spec/semantic-rerank.md §5.2, §2.1):
    /// both deltas 0, the standard triples for every level, an all-zero side file hash, then L.
    fn as_v5(p: &Path, l: u32) {
        let b = std::fs::read(p).unwrap();
        let triple = |at: usize| [&b[at..at + 16], &0f64.to_le_bytes()[..]].concat();
        let (chat, formal) = (triple(36), triple(52));
        let mut h = [&b[..100], &[0; 16][..], &chat, &chat, &formal, &formal, &[0; 32][..], &l.to_le_bytes()[..]].concat();
        h[7] = b'5';
        h[8..12].copy_from_slice(&5u32.to_le_bytes());
        std::fs::write(p, [h.as_slice(), &b[100..]].concat()).unwrap();
    }

    /// data/lm/bigram.sjlm and classes.sjc symlinked into `dir` without the kn.sjkn model-v6 puts beside them: the toy `.sjtl`
    /// files here (versions 1 and 3) were tuned without a side file and pair only with the model loaded without KN (model-v6
    /// docs/spec/semantic-rerank.md §2.1). Returns the model path.
    fn lm_without_kn(dir: &Path) -> PathBuf {
        for f in ["bigram.sjlm", "classes.sjc"] {
            let _ = std::fs::remove_file(dir.join(f));
            #[cfg(unix)]
            std::os::unix::fs::symlink(root().join("data/lm").join(f), dir.join(f)).unwrap();
            #[cfg(windows)]
            std::fs::copy(root().join("data/lm").join(f), dir.join(f)).unwrap();
        }
        dir.join("bigram.sjlm")
    }

    /// The toy model of eval/golden/tinylm-tiny/ in `dir`, its n-gram hash patched to data/lm/bigram.sjlm's (offset 68) and alpha
    /// 100 / tau infinite for both profiles (offsets 36, 52), so its LLs decide (core/tests/engine_rerank.rs). `hash: false`
    /// keeps the recorded hash (kn-tiny's), a model for another n-gram model.
    fn toy_sjtl(dir: &Path, name: &str, hash: bool) -> PathBuf {
        let mut b = std::fs::read(root().join("eval/golden/tinylm-tiny/tiny-int8.sjtl")).unwrap();
        if hash {
            let h = crate::eval::sha256_hex(&std::fs::read(root().join("data/lm/bigram.sjlm")).unwrap());
            for i in 0..32 {
                b[68 + i] = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap();
            }
        }
        for at in [36, 52] {
            b[at..at + 8].copy_from_slice(&100f64.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&f64::INFINITY.to_le_bytes());
        }
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }

    /// The real data, its model, and the keys of RERANK_ROW (standard layout).
    fn rerank_engine() -> (*mut ShanjieEngine, Vec<ShanjieKey>) {
        let data = root().join("data/lexicon");
        let lex = crate::engine::load_lexicon(&data).unwrap();
        let mut rows = Vec::new();
        for t in dev_texts() {
            rows.extend(parse_rows(&t).unwrap());
        }
        let r = usable(&lex, rows).swap_remove(RERANK_ROW - 1);
        let syls = r.reading.clone().unwrap_or_else(|| lex.to_syllables(&r.sent).unwrap());
        let keys = syls.iter().flat_map(|s| keys_of(Layout::Standard, s)).collect();
        (new_engine(&data, 0), keys)
    }

    fn load_tinylm(e: *mut ShanjieEngine, p: &Path) -> i32 {
        let c = CString::new(p.to_str().unwrap()).unwrap();
        unsafe { shanjie_engine_load_tinylm(e, c.as_ptr()) }
    }

    /// take; returns (code, job).
    fn take(e: *mut ShanjieEngine) -> (i32, *mut ShanjieRerankJob) {
        let mut j: *mut ShanjieRerankJob = sentinel();
        let rc = unsafe { shanjie_engine_rerank_take(e, &mut j) };
        (rc, j)
    }

    /// apply; returns (code, preedit when 0). `*out` is NULL on every non-zero code.
    fn apply(e: *mut ShanjieEngine, j: *mut ShanjieRerankJob) -> (i32, String) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_rerank_apply(e, j, &mut o) };
        if rc != 0 {
            assert!(o.is_null(), "*out NULL on a non-zero code");
            return (rc, String::new());
        }
        let p = read_out(o).5;
        unsafe { shanjie_output_free(o) };
        (rc, p)
    }

    /// set_rerank; returns (code, preedit when 0).
    fn set_rerank(e: *mut ShanjieEngine, on: u32) -> (i32, String) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_rerank(e, on, &mut o) };
        if rc != 0 {
            assert!(o.is_null(), "*out NULL on a non-zero code");
            return (rc, String::new());
        }
        let p = read_out(o).5;
        unsafe { shanjie_output_free(o) };
        (rc, p)
    }

    #[test]
    fn child_rerank() {
        if !is_child("child_rerank") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("shanjie-ffi-{}-rerank", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = toy_sjtl(&dir, "good.sjtl", true);
        let other = toy_sjtl(&dir, "other.sjtl", false);
        let garbage = dir.join("garbage.sjtl");
        std::fs::write(&garbage, b"SJTL0001 not a model").unwrap();
        let (e, keys) = rerank_engine();
        let bad_utf8 = CString::new(vec![0xffu8, 0xfe]).unwrap();
        let good_c = CString::new(good.to_str().unwrap()).unwrap();
        unsafe { shanjie_rerank_free(ptr::null_mut()) };

        // load_tinylm: 1 for NULLs, 2 for a non-UTF-8 path, 3 before the n-gram model and for bad files.
        assert!(unsafe { shanjie_engine_load_tinylm(ptr::null_mut(), good_c.as_ptr()) } == 1, "load engine NULL");
        assert!(unsafe { shanjie_engine_load_tinylm(e, ptr::null()) } == 1, "load path NULL");
        assert!(unsafe { shanjie_engine_load_tinylm(e, bad_utf8.as_ptr()) } == 2, "load non-UTF-8");
        assert!(load_tinylm(e, &good) == 3, "no n-gram model yet");
        let lm = CString::new(lm_without_kn(&dir).to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0, "load_lm");
        for bad in [dir.join("missing.sjtl"), garbage, other, dir.clone()] {
            assert!(load_tinylm(e, &bad) == 3, "bad tinylm file");
        }

        // set_rerank codes, like set_demote.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_rerank(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "set_rerank engine NULL");
        assert!(unsafe { shanjie_engine_set_rerank(e, 1, ptr::null_mut()) } == 1, "set_rerank out NULL");
        for v in [2, u32::MAX] {
            assert!(set_rerank(e, v).0 == 2, "set_rerank out of range");
        }

        // NULL combinations of take, run and apply.
        let mut j: *mut ShanjieRerankJob = sentinel();
        assert!(unsafe { shanjie_engine_rerank_take(ptr::null_mut(), &mut j) } == 1 && j.is_null(), "take engine NULL");
        assert!(unsafe { shanjie_engine_rerank_take(e, ptr::null_mut()) } == 1, "take job NULL");
        assert!(unsafe { shanjie_rerank_run(ptr::null_mut()) } == 1, "run NULL");
        assert!(apply(ptr::null_mut(), sentinel()).0 == 1, "apply engine NULL");
        assert!(apply(e, ptr::null_mut()).0 == 1, "apply job NULL");

        // Failed loads left no model: typing makes no job, even with the switch on.
        assert!(set_rerank(e, 1).0 == 0, "switch on");
        for &k in &keys {
            assert!(send(e, k).0 == 0, "typing");
            let (rc, j) = take(e);
            assert!(rc == 0 && j.is_null(), "no job without a model");
        }
        assert!(send(e, key(ESC, '\0')).0 == 0);

        // load_tinylm does not turn rerank back on.
        assert!(set_rerank(e, 0).0 == 0);
        assert!(load_tinylm(e, &good) == 0, "load ok");
        for &k in &keys {
            send(e, k);
            assert!(take(e).1.is_null(), "off after load_tinylm");
        }
        // On again: set_rerank recomputes, and that refresh makes a job.
        let (rc, shown) = set_rerank(e, 1);
        assert!(rc == 0 && shown == RERANK_NGRAM, "snapshot");
        let (rc, j) = take(e);
        assert!(rc == 0 && !j.is_null(), "a job");
        assert!(take(e).1.is_null(), "taken once");

        // apply before run: no result yet; apply's out NULL: 1.
        assert!(apply(e, j).0 == SHANJIE_NO_CHANGE, "apply before run");
        assert!(unsafe { shanjie_engine_rerank_apply(e, j, ptr::null_mut()) } == 1, "apply out NULL");
        assert!(unsafe { shanjie_rerank_run(j) } == 0, "run");
        let (rc, after) = apply(e, j);
        assert!(rc == 0 && after != RERANK_NGRAM && after.chars().count() == RERANK_NGRAM.chars().count(), "applied a change");
        assert!(apply(e, j).0 == SHANJIE_NO_CHANGE, "second apply");
        assert!(unsafe { shanjie_rerank_run(j) } == 0 && apply(e, j).0 == SHANJIE_NO_CHANGE, "run again after the apply: stale");
        unsafe { shanjie_rerank_free(j) };
        let (rc, _, commit) = send(e, key(ENTER, '\0'));
        assert!(rc == 0 && commit == after, "Enter sends the applied text");

        // A key that does not re-decode (a cursor move) keeps the job; one that does (Backspace deleting a syllable) makes it stale.
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        assert!(send(e, key(LEFT, '\0')).1 == RERANK_NGRAM);
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        let (rc, moved) = apply(e, j);
        assert!(rc == 0 && moved == after, "applied after a cursor move");
        unsafe { shanjie_rerank_free(j) };
        assert!(send(e, key(ESC, '\0')).0 == 0);
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        assert!(send(e, key(BACKSPACE, '\0')).1 != RERANK_NGRAM, "Backspace re-decodes");
        assert!(apply(e, j).0 == SHANJIE_NO_CHANGE, "stale");
        unsafe { shanjie_rerank_free(j) };
        assert!(send(e, key(ESC, '\0')).0 == 0);

        // apply code 4 (injected panic after the change): NULL out, composition discarded.
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        ARMED.with(|a| a.set(true));
        assert!(apply(e, j).0 == 4, "apply panic maps to 4");
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit.is_empty(), "discarded after apply's 4");
        unsafe { shanjie_rerank_free(j) };

        // A job outlives its engine: run and free after engine_free.
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        unsafe { shanjie_engine_free(e) };
        assert!(unsafe { shanjie_rerank_run(j) } == 0, "run after engine_free");
        unsafe { shanjie_rerank_free(j) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rerank_codes_through_the_c_abi() {
        let (ok, out, err) = run_child("child_rerank", false);
        assert!(ok, "rerank child failed");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }

    // ---- docs/spec/prediction.md §12: the prediction row off the key path (set_pred_async, pred_take, pred_run, pred_apply, pred_free, pred_pending) ----

    const TAB: u32 = 13;

    /// The real lexicon and n-gram model, the prediction row on (the default).
    fn pred_engine() -> *mut ShanjieEngine {
        let e = new_engine(&root().join("data/lexicon"), 0);
        let lm = CString::new(root().join("data/lm/bigram.sjlm").to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0, "load_lm");
        e
    }

    /// ㄋㄧˇ ㄏㄠˇ: two syllables, the cursor at the end, so the row has items.
    fn pred_keys() -> Vec<ShanjieKey> {
        ["ㄋㄧˇ", "ㄏㄠˇ"].iter().flat_map(|s| keys_of(Layout::Standard, s)).collect()
    }

    fn pred_take(e: *mut ShanjieEngine) -> (i32, *mut ShanjiePredJob) {
        let mut j: *mut ShanjiePredJob = sentinel();
        let rc = unsafe { shanjie_engine_pred_take(e, &mut j) };
        (rc, j)
    }

    /// apply; (code, the row the output carries when 0). `*out` is NULL on every non-zero code.
    fn pred_apply(e: *mut ShanjieEngine, j: *mut ShanjiePredJob) -> (i32, Vec<String>) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_pred_apply(e, j, &mut o) };
        if rc != 0 {
            assert!(o.is_null(), "*out NULL on a non-zero code");
            return (rc, Vec::new());
        }
        let row = read_out(o).0;
        unsafe { shanjie_output_free(o) };
        (rc, row)
    }

    fn pred_pending(e: *mut ShanjieEngine) -> u32 {
        let mut p = 7u32;
        assert!(unsafe { shanjie_engine_pred_pending(e, &mut p) } == 0, "pending");
        p
    }

    fn pred_catch_ups(e: *mut ShanjieEngine) -> u64 {
        let mut n = 7u64;
        assert!(unsafe { shanjie_engine_pred_catch_ups(e, &mut n) } == 0, "catch_ups");
        n
    }

    fn set_pred_async(e: *mut ShanjieEngine, on: u32) -> i32 {
        unsafe { shanjie_engine_set_pred_async(e, on) }
    }

    #[test]
    fn child_pred() {
        if !is_child("child_pred") {
            return;
        }
        let e = pred_engine();
        let keys = pred_keys();
        unsafe { shanjie_pred_free(ptr::null_mut()) };

        // NULL and range codes.
        let mut j: *mut ShanjiePredJob = sentinel();
        assert!(unsafe { shanjie_engine_pred_take(ptr::null_mut(), &mut j) } == 1 && j.is_null(), "take engine NULL");
        assert!(unsafe { shanjie_engine_pred_take(e, ptr::null_mut()) } == 1, "take job NULL");
        assert!(unsafe { shanjie_pred_run(ptr::null_mut()) } == 1, "run NULL");
        assert!(pred_apply(ptr::null_mut(), sentinel()).0 == 1, "apply engine NULL");
        assert!(pred_apply(e, ptr::null_mut()).0 == 1, "apply job NULL");
        assert!(unsafe { shanjie_engine_pred_apply(e, sentinel(), ptr::null_mut()) } == 1, "apply out NULL");
        let (mut p, mut n) = (0u32, 0u64);
        assert!(unsafe { shanjie_engine_pred_pending(ptr::null_mut(), &mut p) } == 1 && unsafe { shanjie_engine_pred_pending(e, ptr::null_mut()) } == 1, "pending NULL");
        assert!(unsafe { shanjie_engine_pred_catch_ups(ptr::null_mut(), &mut n) } == 1 && unsafe { shanjie_engine_pred_catch_ups(e, ptr::null_mut()) } == 1, "catch_ups NULL");
        assert!(set_pred_async(ptr::null_mut(), 1) == 1, "set_pred_async engine NULL");
        for v in [2, u32::MAX] {
            assert!(set_pred_async(e, v) == 2, "set_pred_async out of range");
        }

        // Default off: the row comes with the key, no job, never pending.
        let mut sync_row = Vec::new();
        for &k in &keys {
            sync_row = vkey(e, k).2;
            let (rc, j) = pred_take(e);
            assert!(rc == 0 && j.is_null() && pred_pending(e) == 0, "off: no job, nothing owed");
        }
        assert!(!sync_row.is_empty(), "premise: two syllables give a row");
        assert!(send(e, key(ESC, '\0')).0 == 0);

        // On: the key's output carries no row, a job is taken once, run, applied once, and its output is the row the synchronous mode shows.
        assert!(set_pred_async(e, 1) == 0, "on");
        let mut out_row = Vec::new();
        for &k in &keys {
            out_row = vkey(e, k).2;
        }
        assert!(out_row.is_empty() && pred_pending(e) == 1, "on: the output has no row and the row is owed");
        let (rc, j) = pred_take(e);
        assert!(rc == 0 && !j.is_null(), "a job");
        assert!(pred_take(e).1.is_null(), "taken once");
        assert!(pred_apply(e, j).0 == SHANJIE_NO_CHANGE, "apply before run");
        assert!(unsafe { shanjie_pred_run(j) } == 0, "run");
        let (rc, row) = pred_apply(e, j);
        assert!(rc == 0 && row == sync_row && pred_pending(e) == 0, "applied: the synchronous row");
        assert!(pred_apply(e, j).0 == SHANJIE_NO_CHANGE, "second apply");
        assert!(unsafe { shanjie_pred_run(j) } == 0 && pred_apply(e, j).0 == SHANJIE_NO_CHANGE, "run again after the apply: not owed");
        unsafe { shanjie_pred_free(j) };

        // A key that needs the row computes it first (Tab enters the row), and the job in hand goes stale.
        assert!(send(e, key(ESC, '\0')).0 == 0);
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = pred_take(e);
        assert!(unsafe { shanjie_pred_run(j) } == 0);
        let before = pred_catch_ups(e);
        let tab = vkey(e, key(TAB, '\0'));
        assert!(tab.0 == 0 && tab.2 == sync_row && tab.3 == 0, "Tab entered the caught-up row");
        assert!(pred_catch_ups(e) == before + 1 && pred_pending(e) == 0, "one catch-up");
        assert!(pred_apply(e, j).0 == SHANJIE_NO_CHANGE, "stale after the catch-up");
        unsafe { shanjie_pred_free(j) };

        // A key that changes what the row reads makes the job stale too (Backspace re-plans: the old job is not the new row).
        assert!(send(e, key(ESC, '\0')).0 == 0);
        for &k in &keys {
            send(e, k);
        }
        let (_, old) = pred_take(e);
        assert!(unsafe { shanjie_pred_run(old) } == 0);
        send(e, key(BACKSPACE, '\0'));
        assert!(pred_apply(e, old).0 == SHANJIE_NO_CHANGE, "stale after another plan");
        unsafe { shanjie_pred_free(old) };
        assert!(send(e, key(ESC, '\0')).0 == 0);

        // run code 4 (injected panic): no result, no engine touched; the next run is fine.
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = pred_take(e);
        ARMED.with(|a| a.set(true));
        assert!(unsafe { shanjie_pred_run(j) } == 4, "run panic maps to 4");
        assert!(PAYLOAD.with(|p| !p.borrow().is_empty()), "the payload carries the typed text");
        assert!(pred_apply(e, j).0 == SHANJIE_NO_CHANGE, "no result after the panic");
        assert!(unsafe { shanjie_pred_run(j) } == 0 && pred_apply(e, j).0 == 0, "the next run is fine");
        unsafe { shanjie_pred_free(j) };
        assert!(send(e, key(ESC, '\0')).0 == 0);

        // apply code 4 (injected panic after the change): NULL out, composition discarded.
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = pred_take(e);
        assert!(unsafe { shanjie_pred_run(j) } == 0);
        ARMED.with(|a| a.set(true));
        assert!(pred_apply(e, j).0 == 4, "apply panic maps to 4");
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit.is_empty(), "discarded after apply's 4");
        unsafe { shanjie_pred_free(j) };

        // A job outlives its engine: run and free after engine_free.
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = pred_take(e);
        assert!(!j.is_null());
        unsafe { shanjie_engine_free(e) };
        assert!(unsafe { shanjie_pred_run(j) } == 0, "run after engine_free");
        unsafe { shanjie_pred_free(j) };
    }

    #[test]
    fn pred_codes_through_the_c_abi() {
        let (ok, out, err) = run_child("child_pred", false);
        assert!(ok, "pred child failed: {out}{err}");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }

    // ---- Rerank strength: set_rerank_level, rerank_levels (docs/spec/semantic-rerank.md §7, §10) ----

    /// alpha 0: the fused score is the n-gram score, so the first always stays (`pick` moves only on a strictly higher score).
    const KEEP: (f64, f64, f64) = (0.0, f64::INFINITY, 0.0);
    /// alpha 100, tau infinite, delta 0: the toy model's LLs decide, and RERANK_ROW changes (as `toy_sjtl`).
    const MOVE: (f64, f64, f64) = (100.0, f64::INFINITY, 0.0);

    /// The synthetic version 3 file eval/golden/tinylm-tiny/tiny-int8-v3.sjtl in `dir`, its n-gram hash patched to
    /// data/lm/bigram.sjlm's, with MOVE for both profiles at level `moving` (`RerankLevel` code) and KEEP at the other two: which
    /// level the rerank used then shows in whether RERANK_ROW changes. Offsets: docs/spec/semantic-rerank.md §2.1.
    fn toy_sjtl_v3(dir: &Path, moving: u32) -> PathBuf {
        let mut b = std::fs::read(root().join("eval/golden/tinylm-tiny/tiny-int8-v3.sjtl")).unwrap();
        let h = crate::eval::sha256_hex(&std::fs::read(root().join("data/lm/bigram.sjlm")).unwrap());
        for i in 0..32 {
            b[68 + i] = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap();
        }
        let t = |level: u32| if level == moving { MOVE } else { KEEP };
        // (alpha, tau, delta offsets, level): the standard sets (chat, formal), then chat conservative, chat aggressive, formal
        // conservative, formal aggressive.
        let sets = [(36, 44, 100, 1), (52, 60, 108, 1), (116, 124, 132, 0), (140, 148, 156, 2), (164, 172, 180, 0), (188, 196, 204, 2)];
        for (a, tau, d, level) in sets {
            let (x, y, z) = t(level);
            b[a..a + 8].copy_from_slice(&x.to_le_bytes());
            b[tau..tau + 8].copy_from_slice(&y.to_le_bytes());
            b[d..d + 8].copy_from_slice(&z.to_le_bytes());
        }
        let p = dir.join(format!("v3-moving-{moving}.sjtl"));
        std::fs::write(&p, b).unwrap();
        p
    }

    /// set_rerank_level; returns (code, out was NULL) and frees the output.
    fn set_level(e: *mut ShanjieEngine, level: u32) -> (i32, bool) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_rerank_level(e, level, &mut o) };
        let null = o.is_null();
        unsafe { shanjie_output_free(o) };
        (rc, null)
    }

    fn levels(e: *mut ShanjieEngine) -> u32 {
        let mut m = 0xdead_beef;
        assert!(unsafe { shanjie_engine_rerank_levels(e, &mut m) } == 0, "rerank_levels");
        m
    }

    /// With RERANK_ROW composed: set the level (its snapshot re-decodes the n-gram text and leaves a job), take, run, apply;
    /// true when the composition changed.
    fn moves_at(e: *mut ShanjieEngine, level: u32) -> bool {
        assert!(set_level(e, level) == (0, false), "set level {level}");
        let (rc, j) = take(e);
        assert!(rc == 0 && !j.is_null(), "a job after set level {level}");
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        let (rc, shown) = apply(e, j);
        unsafe { shanjie_rerank_free(j) };
        assert!(rc == 0 || rc == SHANJIE_NO_CHANGE, "apply {rc}");
        assert!(rc == SHANJIE_NO_CHANGE || shown != RERANK_NGRAM);
        rc == 0
    }

    #[test]
    fn child_rerank_level() {
        if !is_child("child_rerank_level") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("shanjie-ffi-{}-rerank-level", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v1 = toy_sjtl(&dir, "v1.sjtl", true);
        let (e, keys) = rerank_engine();

        // Codes: 1 for a NULL engine or out, 2 out of range with *out NULL; rerank_levels 1 for a NULL engine or levels.
        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_rerank_level(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "engine NULL");
        assert!(unsafe { shanjie_engine_set_rerank_level(e, 1, ptr::null_mut()) } == 1, "out NULL");
        for v in [3, 7, u32::MAX] {
            assert!(set_level(e, v) == (2, true), "level {v} out of range");
        }
        let mut m = 0u32;
        assert!(unsafe { shanjie_engine_rerank_levels(ptr::null_mut(), &mut m) } == 1, "levels engine NULL");
        assert!(unsafe { shanjie_engine_rerank_levels(e, ptr::null_mut()) } == 1, "levels out NULL");

        // No small model: mask 0, and a level is remembered for the model loaded later.
        assert!(levels(e) == 0, "no model");
        assert!(set_level(e, 2) == (0, false), "remembered without a model");
        let lm = CString::new(lm_without_kn(&dir).to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0, "load_lm");
        assert!(levels(e) == 0, "no small model after load_lm");
        assert!(load_tinylm(e, &toy_sjtl_v3(&dir, 2)) == 0 && levels(e) == 7, "version 3: 7");
        assert!(set_rerank(e, 1).0 == 0);
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        let (rc, shown) = apply(e, j);
        assert!(rc == 0 && shown != RERANK_NGRAM, "the level set before the load is used");
        unsafe { shanjie_rerank_free(j) };

        // Out of range leaves level and generation alone: a job run before still applies (aggressive moves).
        assert!(set_level(e, 2) == (0, false));
        let (_, j) = take(e);
        assert!(!j.is_null() && unsafe { shanjie_rerank_run(j) } == 0);
        assert!(set_level(e, 3) == (2, true));
        let (rc, shown) = apply(e, j);
        assert!(rc == 0 && shown != RERANK_NGRAM, "level 3 changed neither the generation nor the level");
        unsafe { shanjie_rerank_free(j) };

        // A valid level makes a job already run stale (the job fixed its own (alpha, tau, delta) when it was made).
        assert!(set_level(e, 2) == (0, false));
        let (_, j) = take(e);
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        assert!(set_level(e, 2) == (0, false), "even the same level");
        assert!(apply(e, j).0 == SHANJIE_NO_CHANGE, "stale after set_rerank_level");
        unsafe { shanjie_rerank_free(j) };

        // Each level uses its own set, in both profiles: with MOVE at exactly one level, only that level changes the row.
        for moving in 0..3 {
            assert!(load_tinylm(e, &toy_sjtl_v3(&dir, moving)) == 0 && levels(e) == 7);
            for p in [1, 0] {
                assert!(profile(e, p).0 == 0);
                for level in 0..3 {
                    assert!(moves_at(e, level) == (level == moving), "MOVE at {moving}, level {level}, profile {p}");
                }
            }
        }

        // load_lm keeps the level (and drops the model: mask 0); the reloaded model uses it at once.
        assert!(set_level(e, 0) == (0, false));
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0 && levels(e) == 0);
        assert!(load_tinylm(e, &toy_sjtl_v3(&dir, 0)) == 0);
        assert!(set_rerank(e, 1).0 == 0);
        let (_, j) = take(e);
        assert!(unsafe { shanjie_rerank_run(j) } == 0 && apply(e, j).0 == 0, "conservative kept across load_lm and load_tinylm");
        unsafe { shanjie_rerank_free(j) };

        // A version 1 or 2 file: mask 2, and every level uses the standard set (the toy's alpha 100: it moves).
        let mut v2 = std::fs::read(&v1).unwrap();
        v2.splice(100..100, [0f64, 0f64].iter().flat_map(|d| d.to_le_bytes()));
        v2[7] = b'2';
        v2[8..12].copy_from_slice(&2u32.to_le_bytes());
        let v2_path = dir.join("v2.sjtl");
        std::fs::write(&v2_path, v2).unwrap();
        for f in [&v1, &v2_path] {
            assert!(load_tinylm(e, f) == 0 && levels(e) == 2, "version 1 or 2: 2");
            for level in 0..3 {
                assert!(moves_at(e, level), "level {level} uses the standard set");
            }
        }

        // Code 4 (injected panic): NULL out, composition discarded, the new level kept.
        assert!(load_tinylm(e, &toy_sjtl_v3(&dir, 2)) == 0);
        ARMED.with(|a| a.set(true));
        assert!(set_level(e, 2) == (4, true), "panic maps to 4 with NULL out");
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit.is_empty(), "composition discarded after code 4");
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        assert!(unsafe { shanjie_rerank_run(j) } == 0);
        assert!(apply(e, j).0 == 0, "the level set by the call that returned 4 is kept");
        unsafe { shanjie_rerank_free(j) };
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rerank_level_through_the_c_abi() {
        let (ok, out, err) = run_child("child_rerank_level", false);
        assert!(ok, "rerank level child failed: {err}");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }

    #[test]
    fn child_rerank_panic() {
        if !is_child("child_rerank_panic") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("shanjie-ffi-{}-rerank-panic", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = toy_sjtl(&dir, "good.sjtl", true);
        as_v5(&good, 8);
        let (e, keys) = rerank_engine();
        let lm = CString::new(lm_without_kn(&dir).to_str().unwrap()).unwrap();
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0 && load_tinylm(e, &good) == 0, "loads");
        assert!(set_rerank(e, 1).0 == 0, "on (off by default since S7c-2c)");
        assert!(set_left(e, &format!("我說{LEFT_MARKER} ")) == 0, "left text");
        for &k in &keys {
            send(e, k);
        }
        let (_, j) = take(e);
        assert!(!j.is_null(), "a job");
        // A first run succeeds; the second panics and must leave no result behind (not even the first one's).
        assert!(unsafe { shanjie_rerank_run(j) } == 0, "first run");
        ARMED.with(|a| a.set(true));
        assert!(unsafe { shanjie_rerank_run(j) } == 4, "run panic maps to 4");
        assert!(PAYLOAD.with(|p| p.borrow().contains(RERANK_NGRAM)), "payload carries the candidate text");
        assert!(PAYLOAD.with(|p| p.borrow().contains(LEFT_MARKER)), "payload carries the job's left text");
        // run has no engine: the composition is unchanged, and no result was stored.
        let (rc, preedit, _) = send(e, key(LEFT, '\0'));
        assert!(rc == 0 && preedit == RERANK_NGRAM, "composition unchanged after run's 4");
        assert!(apply(e, j).0 == SHANJIE_NO_CHANGE, "no result after run's 4");
        unsafe { shanjie_rerank_free(j) };
        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn r2_rerank_run_panic_is_silent() {
        let (ok, out, err) = run_child("child_rerank_panic", false);
        assert!(ok, "quiet child failed");
        for marker in [RERANK_NGRAM, LEFT_MARKER] {
            assert!(!out.contains(marker) && !err.contains(marker), "input text leaked with the silent hook");
        }
        assert!(out.contains("1 passed"), "child test actually ran");
        // Positive control: the same child with the default hook must show the text.
        let (ok, out, err) = run_child("child_rerank_panic", true);
        assert!(ok && out.contains("1 passed"), "default-hook child failed");
        assert!(err.contains(RERANK_NGRAM) && err.contains(LEFT_MARKER), "positive control: default hook did not print the text");
    }
    // ---- shared parts (docs/spec/c-abi.md §5.4): share, new_shared, shared_free ----

    fn real_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
    }
    fn cpath(p: &Path) -> CString {
        CString::new(p.to_str().unwrap()).unwrap()
    }

    /// A copy of the real data folder (files only), so a file can be taken out and put back.
    fn data_copy(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("shanjie-ffi-share-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in std::fs::read_dir(real_root().join("data/lexicon")).unwrap() {
            let f = f.unwrap();
            if f.file_type().unwrap().is_file() {
                std::fs::copy(f.path(), d.join(f.file_name())).unwrap();
            }
        }
        d
    }

    /// 你好 typed on the standard layout; the preedit it leaves (the engine is reset after).
    fn types_nihao(e: *mut ShanjieEngine) -> bool {
        let mut last = String::new();
        for (kind, c) in [(CHAR, 's'), (CHAR, 'u'), (CHAR, '3'), (CHAR, 'c'), (CHAR, 'l'), (CHAR, '3')] {
            let (rc, preedit, _) = send(e, key(kind, c));
            if rc != 0 {
                return false;
            }
            last = preedit;
        }
        let mut o = ptr::null_mut();
        let rc = unsafe { shanjie_engine_reset(e, 1, &mut o) };
        unsafe { shanjie_output_free(o) };
        rc == 0 && last == "你好"
    }

    /// An engine from the files, with the model: the source of every `share` below.
    fn source_engine(dir: &Path, packs_dir: &Path, packs: u32) -> *mut ShanjieEngine {
        let (d, p) = (cpath(dir), cpath(packs_dir));
        let lm = cpath(&real_root().join("data/lm/bigram.sjlm"));
        let mut e = ptr::null_mut();
        assert!(unsafe { shanjie_engine_new_packs(d.as_ptr(), 0, p.as_ptr(), packs, &mut e) } == 0, "source engine");
        assert!(unsafe { shanjie_engine_load_lm(e, lm.as_ptr()) } == 0, "source load_lm");
        e
    }

    #[test]
    fn child_share() {
        if !is_child("child_share") {
            return;
        }
        let dir = data_copy("codes");
        let packs = real_root().join("data/packs");
        let (pk, pk_none) = (cpath(&packs), CString::new("/nonexistent/shanjie-packs").unwrap());
        let mut sh: *mut ShanjieShared = sentinel_shared();
        let mut ne: *mut ShanjieEngine = ptr::NonNull::dangling().as_ptr();

        // share: NULL engine and NULL out are 1 (*out cleared when it can be); an engine without a model is 3, *out NULL.
        assert!(unsafe { shanjie_engine_share(ptr::null_mut(), &mut sh) } == 1 && sh.is_null(), "share engine NULL");
        let bare = new_engine(&dir, 0);
        assert!(unsafe { shanjie_engine_share(bare, ptr::null_mut()) } == 1, "share out NULL");
        sh = sentinel_shared();
        assert!(unsafe { shanjie_engine_share(bare, &mut sh) } == 3 && sh.is_null(), "share without a model");
        unsafe { shanjie_engine_free(bare) };

        // The source, and one handle of it.
        let src = source_engine(&dir, &packs, 29);
        assert!(unsafe { shanjie_engine_share(src, &mut sh) } == 0 && !sh.is_null(), "share");

        // new_shared: the argument codes, *out NULL on every non-zero.
        let mut call = |shared: *const ShanjieShared, layout: u32, pdir: *const c_char, mask: u32| {
            ne = ptr::NonNull::dangling().as_ptr();
            let rc = unsafe { shanjie_engine_new_shared(shared, layout, pdir, mask, &mut ne) };
            (rc, ne)
        };
        assert!(call(ptr::null(), 0, pk.as_ptr(), 1) == (1, ptr::null_mut()), "shared NULL");
        assert!(call(sh, 0, ptr::null(), 1) == (1, ptr::null_mut()), "packs_dir NULL with a mask");
        assert!(unsafe { shanjie_engine_new_shared(sh, 0, pk.as_ptr(), 1, ptr::null_mut()) } == 1, "out NULL");
        assert!(call(sh, 2, pk.as_ptr(), 1) == (2, ptr::null_mut()), "layout 2");
        assert!(call(sh, 0, pk.as_ptr(), 32) == (2, ptr::null_mut()), "an unknown mask bit");
        let bad_utf8 = CString::new(vec![0xffu8, 0xfe]).unwrap();
        assert!(call(sh, 0, bad_utf8.as_ptr(), 1) == (2, ptr::null_mut()), "packs_dir not UTF-8");
        // Mask 0 ignores packs_dir, even NULL.
        let (rc, e0) = call(sh, 0, ptr::null(), 0);
        assert!(rc == 0 && !e0.is_null() && types_nihao(e0), "mask 0, no packs_dir");
        unsafe { shanjie_engine_free(e0) };
        // A pack file that exists but is broken is 3; a missing one contributes nothing.
        let bad_packs = std::env::temp_dir().join(format!("shanjie-ffi-share-{}-badpack", std::process::id()));
        std::fs::create_dir_all(&bad_packs).unwrap();
        std::fs::write(bad_packs.join("acg-add.tsv"), "not a pack row\n").unwrap();
        let bp = cpath(&bad_packs);
        assert!(call(sh, 0, bp.as_ptr(), 1) == (3, ptr::null_mut()), "a broken pack file");
        let (rc, e1) = call(sh, 0, pk_none.as_ptr(), 31);
        assert!(rc == 0 && types_nihao(e1), "no pack files at all is the engine without packs");
        unsafe { shanjie_engine_free(e1) };
        std::fs::remove_dir_all(&bad_packs).unwrap();

        // The failure after the lexicon is built: the reading step (std-exempt.tsv gone). No engine, for mask 0 and for 29; once the file is
        // back the same handle builds, and the engine types.
        let exempt = dir.join(crate::engine::READING_EXEMPT_FILE);
        let keep = std::fs::read(&exempt).unwrap();
        std::fs::remove_file(&exempt).unwrap();
        for mask in [0, 29] {
            assert!(call(sh, 0, pk.as_ptr(), mask) == (3, ptr::null_mut()), "std-exempt.tsv gone, mask {mask}: code 3 and no engine");
        }
        std::fs::write(&exempt, keep).unwrap();
        for mask in [0, 29] {
            let (rc, e) = call(sh, 0, pk.as_ptr(), mask);
            assert!(rc == 0 && !e.is_null() && types_nihao(e), "the file is back, mask {mask}");
            unsafe { shanjie_engine_free(e) };
        }

        // Free the source: the handle still serves, and a free of NULL does nothing.
        unsafe { shanjie_engine_free(src) };
        let (rc, e) = call(sh, 0, pk.as_ptr(), 28);
        assert!(rc == 0 && types_nihao(e), "after the source is freed");
        unsafe { shanjie_engine_free(e) };
        unsafe { shanjie_shared_free(ptr::null_mut()) };

        // Another thread builds with the handle while this thread types on the source's successor.
        let src2 = source_engine(&dir, &packs, 29);
        let mut sh2 = sentinel_shared();
        assert!(unsafe { shanjie_engine_share(src2, &mut sh2) } == 0);
        let (shared_addr, pk2) = (sh2 as usize, pk.clone());
        let built = std::thread::spawn(move || {
            let mut out: *mut ShanjieEngine = ptr::null_mut();
            let rc = unsafe { shanjie_engine_new_shared(shared_addr as *const ShanjieShared, 0, pk2.as_ptr(), 28, &mut out) };
            (rc, out as usize)
        });
        for _ in 0..50 {
            assert!(types_nihao(src2), "the source types while the other thread builds");
        }
        let (rc, addr) = built.join().unwrap();
        let e = addr as *mut ShanjieEngine;
        assert!(rc == 0 && !e.is_null() && types_nihao(e), "the engine built on another thread types here");
        unsafe { shanjie_engine_free(e) };
        unsafe { shanjie_engine_free(src2) };
        unsafe { shanjie_shared_free(sh2) };
        unsafe { shanjie_shared_free(sh) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sentinel_shared() -> *mut ShanjieShared {
        ptr::NonNull::dangling().as_ptr()
    }

    /// docs/spec/c-abi.md §5.4 through the C ABI: the codes, nothing half-built, the handle outliving the source, a build on another thread.
    #[test]
    fn share_and_new_shared_through_the_c_abi() {
        let (ok, out, err) = run_child("child_share", false);
        assert!(ok, "shared parts child failed: {out}{err}");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }

    // ---- partial half-width punctuation: set_half_punct ----

    fn half_punct(e: *mut ShanjieEngine, mask: u32) -> (i32, bool, i32, String, String) {
        let mut o: *mut ShanjieOutput = sentinel();
        let rc = unsafe { shanjie_engine_set_half_punct(e, mask, &mut o) };
        if o.is_null() {
            return (rc, true, 0, String::new(), String::new());
        }
        // SAFETY: test-only read of a live output.
        let r = unsafe {
            let s = |p| CStr::from_ptr(p).to_str().unwrap().to_string();
            (rc, false, (*o).handled, s((*o).preedit), s((*o).commit))
        };
        unsafe { shanjie_output_free(o) };
        r
    }

    #[test]
    fn child_half_punct() {
        if !is_child("child_half_punct") {
            return;
        }
        use crate::engine::{HALF_PUNCT_ALL_MASK, HALF_PUNCT_DEFAULT_MASK, MOD_SHIFT};

        let dir = tiny_dir("half_punct", "ㄅㄚ 爸 -1.0\n".as_bytes());
        let e = new_engine(&dir, 0);

        let mut o: *mut ShanjieOutput = sentinel();
        assert!(unsafe { shanjie_engine_set_half_punct(ptr::null_mut(), 1, &mut o) } == 1 && o.is_null(), "engine NULL");
        assert!(unsafe { shanjie_engine_set_half_punct(e, 1, ptr::null_mut()) } == 1, "out NULL");

        for bad in [HALF_PUNCT_ALL_MASK + 1, u32::MAX] {
            let (rc, null, ..) = half_punct(e, bad);
            assert!(rc == 2 && null, "invalid mask");
        }

        // Default mask 0 leaves Shift+` producing full-width ～.
        let shift_grave = ShanjieKey { kind: CHAR, ch: '`' as u32, modifiers: MOD_SHIFT };
        let (rc, pre, commit) = send(e, shift_grave);
        assert!(rc == 0 && pre == "～" && commit.is_empty(), "default off");
        assert!(send(e, key(BACKSPACE, '\0')).0 == 0);

        let (rc, null, handled, pre, commit) = half_punct(e, HALF_PUNCT_DEFAULT_MASK);
        assert!(rc == 0 && !null && handled == 1 && pre.is_empty() && commit.is_empty(), "valid mask");

        // Invalid mask keeps HALF_PUNCT_DEFAULT_MASK intact.
        for bad in [HALF_PUNCT_ALL_MASK + 1, u32::MAX] {
            let (rc, null, ..) = half_punct(e, bad);
            assert!(rc == 2 && null, "invalid mask with state active");
        }

        let (rc, pre, commit) = send(e, shift_grave);
        assert!(rc == 0 && pre == "~" && commit.is_empty(), "Shift+` -> ~");
        assert!(send(e, key(BACKSPACE, '\0')).0 == 0);

        let (rc, null, handled, pre, commit) = half_punct(e, 0);
        assert!(rc == 0 && !null && handled == 1 && pre.is_empty() && commit.is_empty(), "restore 0");
        let (rc, pre, commit) = send(e, shift_grave);
        assert!(rc == 0 && pre == "～" && commit.is_empty(), "restored");

        unsafe { shanjie_engine_free(e) };
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn half_punct_through_the_c_abi() {
        let (ok, out, err) = run_child("child_half_punct", false);
        assert!(ok, "half_punct child failed: {out}{err}");
        assert!(out.contains("1 passed"), "child test actually ran");
        assert!(!out.contains("shanjie-ffi-") && !err.contains("shanjie-ffi-"), "a path leaked");
    }
}
