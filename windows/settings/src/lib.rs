//! `shanjie_settings` staticlib/rlib backend core for `shanjie-settings.exe` (A2 WinUI 3).
//!
//! Owns all non-UI security, registry, pipe, updater, Ed25519, model manifest, offline clear,
//! clipboard privacy, preflight self-check, CLI allowlist, and single-instance mutex logic.
//! Exposed via `windows/settings/include/shanjie_settings_ffi.h`.

#[path = "../../host/src/guard.rs"]
mod guard;
#[cfg(windows)]
#[path = "../../tip/src/pipeio.rs"]
mod pipeio;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../tip/src/token.rs"]
mod token;

#[cfg(windows)]
mod clear_offline;
#[cfg(windows)]
mod diag_ui;
#[cfg_attr(not(windows), allow(dead_code))]
mod ed25519;
mod ffi;
mod helpers;
#[cfg_attr(not(windows), allow(dead_code))]
mod json;
#[cfg_attr(not(windows), allow(dead_code))]
mod models;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod reg;
#[cfg_attr(not(windows), allow(dead_code))]
mod updater;

pub use ffi::*;
pub use helpers::{clear_learning_mutex_name, mutex_name, open_update_mutex_name, parse_cli_mode, self_check_ok, updater_mutex_name, CliMode, MEDIUM_RID};

/// CI marker exports (the C++ `.vcxproj` passes `/EXPORT:*` when the corresponding feature is enabled).
/// Distinct return values prevent MSVC `/OPT:ICF` from folding two markers into one aliased export.
#[cfg(all(windows, feature = "release-ids"))]
#[no_mangle]
pub extern "C" fn SjMarkReleaseIds() -> u32 {
    1
}

#[cfg(all(windows, feature = "timing"))]
#[no_mangle]
pub extern "C" fn SjMarkTiming() -> u32 {
    2
}

#[cfg(all(windows, feature = "update-test"))]
#[no_mangle]
pub extern "C" fn SjMarkUpdateTest() -> u32 {
    3
}

#[cfg(all(windows, test))]
mod r2_tests {
    //! R2 child-process tests for `shanjie-settings` (WIN-W1 §3.1): panic payloads never reach stdout, stderr or debugger output.
    use crate::guard;
    use std::process::Command;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED};
    use windows::Win32::System::Diagnostics::Debug::{
        ContinueDebugEvent, OutputDebugStringW, ReadProcessMemory, WaitForDebugEvent, DEBUG_EVENT, EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT, OUTPUT_DEBUG_STRING_EVENT,
    };
    use windows::Win32::System::Threading::{CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW};

    const MARKER: &str = "R2SETTINGSMARKER9D4B";
    const RAN: &str = "R2SETTINGSCHILDRAN";

    fn is_child(name: &str) -> bool {
        let a: Vec<String> = std::env::args().collect();
        a.iter().any(|x| x == "--exact") && a.iter().any(|x| *x == format!("r2_tests::{name}"))
    }

    fn debug_string(s: &str) {
        let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated.
        unsafe { OutputDebugStringW(PCWSTR(w.as_ptr())) };
    }

    #[test]
    fn child_wrapper_panic() {
        if !is_child("child_wrapper_panic") {
            return;
        }
        debug_string(RAN);
        let ok = guard::run(false, || -> bool { panic!("{MARKER}") });
        assert!(!ok);
    }

    #[test]
    fn child_default_hook_panic() {
        if !is_child("child_default_hook_panic") {
            return;
        }
        let _ = std::panic::catch_unwind(|| panic!("{MARKER}"));
    }

    #[test]
    fn child_debug_string() {
        if !is_child("child_debug_string") {
            return;
        }
        debug_string(MARKER);
    }

    fn run_child(name: &str) -> (bool, String, String) {
        let o = Command::new(std::env::current_exe().unwrap()).args(["--exact", &format!("r2_tests::{name}"), "--nocapture"]).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
    }

    #[test]
    fn r2_panic_marker_never_reaches_stdout_or_stderr() {
        let (ok, out, err) = run_child("child_wrapper_panic");
        assert!(ok && out.contains("1 passed"));
        assert!(!out.contains(MARKER) && !err.contains(MARKER));
        let (ok, out, err) = run_child("child_default_hook_panic");
        assert!(ok && out.contains("1 passed"));
        assert!(err.contains(MARKER));
    }

    fn run_under_debugger(name: &str) -> (u32, Vec<u8>) {
        let exe = std::env::current_exe().unwrap();
        let mut cmd: Vec<u16> = format!("\"{}\" --exact r2_tests::{name} --nocapture", exe.display()).encode_utf16().chain([0]).collect();
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        // SAFETY: writable NUL-terminated command buffer.
        unsafe { CreateProcessW(PCWSTR::null(), Some(PWSTR(cmd.as_mut_ptr())), None, None, false, DEBUG_ONLY_THIS_PROCESS, None, PCWSTR::null(), &si, &mut pi) }.expect("spawn child");
        let mut bytes = Vec::new();
        let mut exit = u32::MAX;
        // 60 s timed out on loaded windows-2025 CI runners when parallel test binaries started under DEBUG_ONLY_THIS_PROCESS;
        // 180 s absorbs runner contention while still bounding a hung child well inside the job timeout.
        const DEBUG_EVENT_TIMEOUT_MS: u32 = 180_000;
        loop {
            let mut ev = DEBUG_EVENT::default();
            // SAFETY: valid out struct.
            unsafe { WaitForDebugEvent(&mut ev, DEBUG_EVENT_TIMEOUT_MS) }.expect("debug event");
            let mut verdict = DBG_CONTINUE;
            let mut done = false;
            // SAFETY: matching union arm.
            unsafe {
                match ev.dwDebugEventCode {
                    OUTPUT_DEBUG_STRING_EVENT => {
                        let d = ev.u.DebugString;
                        let n = d.nDebugStringLength as usize * if d.fUnicode != 0 { 2 } else { 1 };
                        let mut buf = vec![0u8; n];
                        let mut got = 0usize;
                        if ReadProcessMemory(pi.hProcess, d.lpDebugStringData.0.cast(), buf.as_mut_ptr().cast(), n, Some(&mut got)).is_ok() {
                            bytes.extend_from_slice(&buf[..got.min(n)]);
                        }
                    }
                    EXCEPTION_DEBUG_EVENT => {
                        if ev.u.Exception.ExceptionRecord.ExceptionCode.0 != 0x8000_0003u32 as i32 {
                            verdict = DBG_EXCEPTION_NOT_HANDLED;
                        }
                    }
                    EXIT_PROCESS_DEBUG_EVENT => {
                        exit = ev.u.ExitProcess.dwExitCode;
                        done = true;
                    }
                    _ => {}
                }
                ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, verdict).expect("continue");
            }
            if done {
                break;
            }
        }
        // SAFETY: handles returned by CreateProcessW.
        unsafe {
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(pi.hThread);
        }
        (exit, bytes)
    }

    fn contains(hay: &[u8], needle: &str) -> bool {
        let w: Vec<u8> = needle.encode_utf16().flat_map(u16::to_le_bytes).collect();
        hay.windows(needle.len()).any(|x| x == needle.as_bytes()) || hay.windows(w.len()).any(|x| x == w.as_slice())
    }

    #[test]
    fn r2_panic_marker_never_reaches_the_debug_output() {
        let (exit, dbg) = run_under_debugger("child_wrapper_panic");
        assert!(exit == 0 && contains(&dbg, RAN) && !contains(&dbg, MARKER));
        let (exit, dbg) = run_under_debugger("child_debug_string");
        assert!(exit == 0 && contains(&dbg, MARKER));
    }
}
