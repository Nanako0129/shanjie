//! Background prediction row runner in the resident host (WIN-W2 §1.1, docs/spec/prediction.md §12).
//!
//! Reuses `rerank::Slots<PredJob>` behind its own lock (`PRED`).
//! Strict lock order: `SHARED` -> `PRED` (never nested with `RR`, and `pred_thread` never acquires `SHARED`).
//! Every `PredJob` handed out by `shanjie_engine_pred_take` is freed exactly once via `shanjie_pred_free`.

use crate::guard;
use crate::rerank::{Owner, Slots};
use crate::startup::{exit, EXIT_POISONED, EXIT_PRED};
use shanjie_core::ffi::{self as core_ffi, ShanjiePredJob};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Condvar, Mutex, MutexGuard};

/// One prediction job of the core. Dropping it frees it exactly once.
pub struct PredJob(pub(crate) *mut ShanjiePredJob);
// SAFETY: `shanjie.h`: `shanjie_pred_run` and `shanjie_pred_free` take no engine and may run on any thread.
unsafe impl Send for PredJob {}

impl PredJob {
    pub fn as_ptr(&self) -> *mut ShanjiePredJob {
        self.0
    }
}

impl Drop for PredJob {
    fn drop(&mut self) {
        // SAFETY: a job `shanjie_engine_pred_take` handed out, not currently running, freed once.
        unsafe { core_ffi::shanjie_pred_free(self.0) };
        #[cfg(test)]
        crate::engine::probe::PRED_FREES.fetch_add(1, Ordering::SeqCst);
    }
}

/// The prediction lock: taken after `SHARED` or alone, never before `SHARED`, never nested with `RR`.
static PRED: Mutex<Slots<PredJob>> = Mutex::new(Slots::new());
/// Signalled when a prediction job is queued (`pred_thread` waits on it).
static PRED_CHANGED: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, Slots<PredJob>> {
    PRED.lock().unwrap_or_else(|_| exit(EXIT_POISONED))
}

/// Queues `raw` for `owner`, discarding any older queued/done job outside `PRED`.
pub fn put(owner: Owner, raw: *mut ShanjiePredJob) {
    let old = {
        let mut s = lock();
        s.put(owner, PredJob(raw))
    };
    drop(old);
    PRED_CHANGED.notify_all();
}

/// Discards any queued/done prediction job and marks a running one unwanted.
pub fn discard() {
    let old = {
        let mut s = lock();
        s.discard()
    };
    drop(old);
}

/// Takes a finished prediction job belonging to `owner`, if any.
pub fn take_done(owner: Owner) -> Option<PredJob> {
    lock().take_done(owner)
}

/// Whether `owner` has a prediction job waiting, running, or finished.
pub fn pending(owner: Owner) -> bool {
    lock().pending(owner)
}

#[cfg(test)]
pub fn has_done(owner: Owner) -> bool {
    lock().has_done(owner)
}

#[cfg(test)]
pub fn has_queued() -> bool {
    lock().has_queued()
}

#[cfg(test)]
pub fn is_idle() -> bool {
    lock().is_idle()
}

/// Lazy one-time spawn of the background prediction thread (called on initial install when `Prediction` is on,
/// or on hot-reload when `Prediction` transitions `0 -> 1`).
pub fn ensure_pred_thread() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        #[cfg(test)]
        crate::engine::probe::PRED_THREAD_STARTS.fetch_add(1, Ordering::SeqCst);
        let spawned = std::thread::Builder::new().spawn(|| {
            guard::run((), || pred_thread());
            exit(EXIT_PRED)
        });
        if spawned.is_err() {
            exit(EXIT_PRED);
        }
    });
}

#[cfg(windows)]
fn below_normal() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    // SAFETY: the pseudo handle of this thread; failure leaves normal priority.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
fn below_normal() {}

/// The one background prediction thread: pops queued job, runs `shanjie_pred_run` without any lock,
/// then stores the result if still wanted or drops it.
fn pred_thread() -> ! {
    below_normal();
    loop {
        let (token, job) = {
            let mut s = lock();
            loop {
                if let Some(next) = s.start() {
                    break next;
                }
                s = PRED_CHANGED.wait(s).unwrap_or_else(|_| exit(EXIT_POISONED));
            }
        };
        #[cfg(test)]
        let _running = crate::engine::probe::PredRunning::enter();
        // SAFETY: a live `PredJob` that only this thread holds while running.
        let _ = unsafe { core_ffi::shanjie_pred_run(job.0) };
        #[cfg(test)]
        drop(_running);
        let rejected = {
            let mut s = lock();
            s.finish(token, job)
        };
        drop(rejected);
    }
}
