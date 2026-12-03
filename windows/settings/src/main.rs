//! `shanjie-settings.exe`, the native Win32 settings application (WIN-W1 §1.4).
//!
//! Windows GUI subsystem, static CRT, embedded `RT_MANIFEST` ID 1 (`asInvoker`, `uiAccess="false"`,
//! ComCtl v6 `6.0.0.0`, `PerMonitorV2`). Empty binary on non-Windows targets (portable unit tests still run).
//!
//! Startup order (W1-01, W1-06):
//! 1. Silent panic hook (`guard::install_hook`, R2).
//! 2. `self_check()` — exits non-zero immediately unless plain unpackaged Medium desktop user.
//! 3. `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`.
//! 4. Single-instance mutex `Local\<IDS.pipe_prefix>settings-<SID>-<session>`.
//! 5. Native Win32 6-page settings UI (`ui::run`).

#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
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
#[cfg_attr(not(windows), allow(dead_code))]
mod models;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod reg;
#[cfg_attr(not(windows), allow(dead_code))]
mod theme;
#[cfg(windows)]
mod ui;
#[cfg_attr(not(windows), allow(dead_code))]
mod updater;

use shanjie_win_proto::ids::IDS;

#[cfg(windows)]
const EXIT_SELF_CHECK: i32 = 2;
#[cfg(windows)]
const EXIT_SETUP: i32 = 3;
#[cfg(windows)]
const EXIT_ARGS: i32 = 4;

/// `SECURITY_MANDATORY_MEDIUM_RID`, kept portable for unit tests on every platform.
pub const MEDIUM_RID: u32 = 0x2000;

/// Pure self-check predicate (W1-01): `shanjie-settings.exe` runs ONLY as a plain unpackaged Medium desktop user.
pub fn self_check_ok(integrity: u32, is_app_container: bool, restricted: bool, elevated: bool, session: u32, is_service: bool, has_package: bool) -> bool {
    integrity == MEDIUM_RID && !is_app_container && !restricted && !elevated && session != 0 && !is_service && !has_package
}

/// Single-instance mutex name scoped to build identity, user SID and logon session (settings GUI).
pub fn mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}settings-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Independent single-instance mutex name for `--check-update` (never blocks or wakes settings GUI, W9-04, W12 S7).
pub fn updater_mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}updater-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Independent single-instance mutex name for `--clear-learning` (WIN-W12 S4, S7).
pub fn clear_learning_mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}clear-learning-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Independent single-instance mutex name for `--open-update` (WIN-W12 S5, S7).
pub fn open_update_mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}open-update-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Closed-world CLI dispatch mode (WIN-W12 S4, S5): rejects any unknown or extra argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliMode {
    Gui,
    CheckUpdate,
    ClearLearning,
    OpenUpdate,
}

/// Parses CLI arguments (without argv[0]) strictly against the closed allowlist (WIN-W12 S4, S5).
/// Any unknown or extra argument returns `None` and exits non-zero with zero side effect.
pub fn parse_cli_mode(args: &[String]) -> Option<CliMode> {
    match args {
        [] => Some(CliMode::Gui),
        [a] if a == "--check-update" => Some(CliMode::CheckUpdate),
        [a] if a == "--clear-learning" => Some(CliMode::ClearLearning),
        [a] if a == "--open-update" => Some(CliMode::OpenUpdate),
        _ => None,
    }
}

/// CI marker exports (`build.rs` passes `/EXPORT:*` when the corresponding feature is enabled).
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

#[cfg(windows)]
fn self_check(f: &token::Facts) -> bool {
    self_check_ok(
        f.integrity,
        f.app_container.is_some(),
        f.restricted,
        f.elevated,
        f.session,
        token::is_service_account(&f.user),
        token::has_package(),
    )
}

#[cfg(windows)]
fn main() {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};

    // 1. Silent panic hook (R2).
    guard::install_hook();

    // 2. Strict token self-check (exits non-zero if elevated, non-Medium, AppContainer, restricted, service, session 0, or packaged).
    let me = token::process_facts().filter(self_check).unwrap_or_else(|| std::process::exit(EXIT_SELF_CHECK));

    // 3. Restrict DLL search order to System32 (W1-06).
    // SAFETY: constant Win32 flag.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.unwrap_or_else(|_| std::process::exit(EXIT_SETUP));

    // 4. Closed-world CLI dispatch with 4 independent single-instance mutexes (W9-04, W12 S4, S5, S7).
    // Any unknown or extra argument exits non-zero immediately with zero side effect.
    let sid = token::sid_string(&me.user).unwrap_or_else(|| std::process::exit(EXIT_SETUP));
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let mode = parse_cli_mode(&args).unwrap_or_else(|| std::process::exit(EXIT_ARGS));

    match mode {
        CliMode::CheckUpdate => {
            let mname: Vec<u16> = updater_mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
            // SAFETY: NUL-terminated mutex name; closed before exit.
            let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }.unwrap_or_else(|_| std::process::exit(EXIT_SETUP));
            // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if !already {
                guard::run((), updater::run_background_check);
            }
            // SAFETY: handle created above.
            unsafe {
                let _ = CloseHandle(mutex);
            }
            std::process::exit(0);
        }
        CliMode::ClearLearning => {
            let mname: Vec<u16> = clear_learning_mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
            // SAFETY: NUL-terminated mutex name; closed before exit.
            let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }.unwrap_or_else(|_| std::process::exit(EXIT_SETUP));
            // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if !already {
                guard::run((), || {
                    let _ = ui::run_clear_learning_dialog(None, &me);
                });
            }
            // SAFETY: handle created above.
            unsafe {
                let _ = CloseHandle(mutex);
            }
            std::process::exit(0);
        }
        CliMode::OpenUpdate => {
            let mname: Vec<u16> = open_update_mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
            // SAFETY: NUL-terminated mutex name; closed before exit.
            let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }.unwrap_or_else(|_| std::process::exit(EXIT_SETUP));
            // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if !already {
                guard::run((), updater::run_open_update);
            }
            // SAFETY: handle created above.
            unsafe {
                let _ = CloseHandle(mutex);
            }
            std::process::exit(0);
        }
        CliMode::Gui => {}
    }

    // 5. Single-instance mutex per user + session + build identity for the settings GUI.
    let mname: Vec<u16> = mutex_name(&sid, me.session).encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated mutex name; closed before exit.
    let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mname.as_ptr())) }.unwrap_or_else(|_| std::process::exit(EXIT_SETUP));
    // SAFETY: reads Win32 last error immediately after `CreateMutexW`.
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already {
        // SAFETY: brings existing settings window forward and exits cleanly.
        unsafe {
            if let Ok(hwnd) = FindWindowW(ui::window_class_name(), PCWSTR::null()) {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = CloseHandle(mutex);
        }
        std::process::exit(0);
    }

    // 5. Run native Win32 UI inside `guard::run`.
    guard::run((), || ui::run(&me));

    // SAFETY: handle created above.
    unsafe {
        let _ = CloseHandle(mutex);
    }
}

#[cfg(not(windows))]
fn main() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_check_rejects_elevated_non_medium_ac_restricted_service_session0_packaged() {
        assert!(self_check_ok(MEDIUM_RID, false, false, false, 1, false, false));
        assert!(!self_check_ok(0x3000, false, false, true, 1, false, false), "elevated High refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, true, 1, false, false), "elevated Medium refused");
        assert!(!self_check_ok(0x1000, false, false, false, 1, false, false), "Low integrity refused");
        assert!(!self_check_ok(MEDIUM_RID, true, false, false, 1, false, false), "AppContainer refused");
        assert!(!self_check_ok(MEDIUM_RID, false, true, false, 1, false, false), "restricted refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, false, 0, false, false), "session 0 refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, false, 1, true, false), "service account refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, false, 1, false, true), "packaged refused");
    }

    #[test]
    fn mutex_name_tracks_build_identity() {
        let prefix = if cfg!(feature = "release-ids") { "shanjie-" } else { "shanjie-dev-" };
        let m_gui = mutex_name("S-1-5-21-1-2-3-1001", 2);
        let m_upd = updater_mutex_name("S-1-5-21-1-2-3-1001", 2);
        let m_clr = clear_learning_mutex_name("S-1-5-21-1-2-3-1001", 2);
        let m_opn = open_update_mutex_name("S-1-5-21-1-2-3-1001", 2);
        assert_eq!(m_gui, format!(r"Local\{prefix}settings-S-1-5-21-1-2-3-1001-2"));
        assert_eq!(m_upd, format!(r"Local\{prefix}updater-S-1-5-21-1-2-3-1001-2"));
        assert_eq!(m_clr, format!(r"Local\{prefix}clear-learning-S-1-5-21-1-2-3-1001-2"));
        assert_eq!(m_opn, format!(r"Local\{prefix}open-update-S-1-5-21-1-2-3-1001-2"));
        let all = [&m_gui, &m_upd, &m_clr, &m_opn];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j], "all 4 single-instance mutexes must be distinct");
            }
        }
    }

    #[test]
    fn cli_mode_allowlist_accepts_only_four_modes_and_rejects_extra_or_unknown() {
        assert_eq!(parse_cli_mode(&[]), Some(CliMode::Gui));
        assert_eq!(parse_cli_mode(&["--check-update".to_owned()]), Some(CliMode::CheckUpdate));
        assert_eq!(parse_cli_mode(&["--clear-learning".to_owned()]), Some(CliMode::ClearLearning));
        assert_eq!(parse_cli_mode(&["--open-update".to_owned()]), Some(CliMode::OpenUpdate));

        for bad in [
            vec!["--check-update".to_owned(), "--extra".to_owned()],
            vec!["--clear-learning".to_owned(), "--yes".to_owned()],
            vec!["--open-update".to_owned(), "https://evil.example".to_owned()],
            vec!["--other".to_owned()],
            vec!["--CLEAR-LEARNING".to_owned()],
            vec!["".to_owned()],
            vec!["--open-update".to_owned(), "--clear-learning".to_owned()],
        ] {
            assert_eq!(parse_cli_mode(&bad), None, "unexpected args {bad:?} must be rejected");
        }
    }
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
        loop {
            let mut ev = DEBUG_EVENT::default();
            // SAFETY: valid out struct.
            unsafe { WaitForDebugEvent(&mut ev, 60_000) }.expect("debug event");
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
