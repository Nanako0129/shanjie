//! Silent panic hook and `catch_unwind` wrapper (R2, WIN-W11 S6).
//!
//! Panic payloads may carry paths or system state and must never be printed to
//! stdout, stderr, or debugger output.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

/// Installs a silent panic hook once per process.
pub fn install_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| std::panic::set_hook(Box::new(|_| {})));
}

/// Runs `f` with the silent panic hook installed; returns `fail` on panic.
pub fn run<T>(fail: T, f: impl FnOnce() -> T) -> T {
    install_hook();
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fail)
}
