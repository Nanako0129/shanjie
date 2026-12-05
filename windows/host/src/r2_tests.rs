//! R2 behaviour test of the host (docs/spec/windows-tip.md §5.5 item 6: the text service's r2_tests.rs, for the host's
//! connection wrapper).
//!
//! The child installs nothing: the production wrapper (`guard::run`, which every connection runs in) must install the silent hook
//! itself. A panic inside it carries a marker in its message; the parent finds the marker in neither stdout, stderr nor the debug
//! output. Positive controls prove each capture works: a child with the default hook panics unwrapped (the marker must show on
//! stderr), a child calls `OutputDebugStringW` (the marker must arrive as a debug event). The marker is ASCII so a debug-output code
//! page cannot hide it.
use crate::{engine, guard, profile, testkit, timing};
use shanjie_win_proto::Key;
use std::process::Command;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED};
use windows::Win32::System::Diagnostics::Debug::{
    ContinueDebugEvent, OutputDebugStringW, ReadProcessMemory, WaitForDebugEvent, DEBUG_EVENT, EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT, OUTPUT_DEBUG_STRING_EVENT,
};
use windows::Win32::System::Threading::{CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW};

const MARKER: &str = "R2MARKER7F3A9C";
/// Sent to the debugger by the wrapper child first, so the parent can tell the child really ran.
const RAN: &str = "R2CHILDRAN";

fn is_child(name: &str) -> bool {
    let a: Vec<String> = std::env::args().collect();
    a.iter().any(|x| x == "--exact") && a.iter().any(|x| *x == format!("r2_tests::{name}"))
}

fn debug_string(s: &str) {
    let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated and alive for the call.
    unsafe { OutputDebugStringW(PCWSTR(w.as_ptr())) };
}

#[test]
fn child_wrapper_panic() {
    if !is_child("child_wrapper_panic") {
        return;
    }
    debug_string(RAN);
    let served = guard::run(false, || -> bool { panic!("{MARKER}") });
    assert!(!served, "a panic inside the wrapper comes back as its failure value, not as an unwind");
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

#[test]
fn child_left_context_and_app_id_no_leak() {
    if !is_child("child_left_context_and_app_id_no_leak") {
        return;
    }
    debug_string(RAN);
    guard::install_hook();
    testkit::installed();
    let app_w: Vec<u16> = format!("{MARKER}.exe").encode_utf16().collect();
    let left_w: Vec<u16> = format!("prefix {MARKER} suffix").encode_utf16().collect();
    let identity = profile::AppIdentity::from_hello_app_id(&app_w);
    let allowed = profile::ClientPolicy { allow_left_context: true, is_app_container: false, identity };
    let blocked = profile::ClientPolicy { allow_left_context: false, is_app_container: true, identity };
    let owner_a = engine::Owner { conn: 9001, ctx: 1 };
    let owner_b = engine::Owner { conn: 9002, ctx: 2 };
    let _ = engine::key_with_context(owner_a, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, allowed, &left_w);
    let _ = engine::key_with_context(owner_a, Key { kind: 99, ch: 0, modifiers: 0 }, allowed, &left_w);
    let _ = engine::key_with_context(owner_b, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, blocked, &left_w);
    engine::release(owner_a);
    engine::release(owner_b);
    for (a, b) in [(1u64, 0u64), (0, 0), (0, 1)] {
        let line = timing::format_line(timing::EV_LEFT_CTX, a, b);
        assert!(line.bytes().all(|c| c.is_ascii_digit() || c == b'\t' || c == b'\n'));
        assert!(!line.contains(MARKER));
    }
}

fn run_child(name: &str) -> (bool, String, String) {
    let o = Command::new(std::env::current_exe().unwrap()).args(["--exact", &format!("r2_tests::{name}"), "--nocapture"]).output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

#[test]
fn r2_panic_marker_never_reaches_stdout_or_stderr() {
    let (ok, out, err) = run_child("child_wrapper_panic");
    assert!(ok, "wrapper child failed");
    assert!(out.contains("1 passed"), "wrapper child actually ran");
    assert!(!out.contains(MARKER) && !err.contains(MARKER), "marker leaked through the wrapper");
    // Positive control: the same panic with the default hook, no wrapper.
    let (ok, out, err) = run_child("child_default_hook_panic");
    assert!(ok, "default-hook child failed");
    assert!(out.contains("1 passed"), "default-hook child actually ran");
    assert!(err.contains(MARKER), "positive control: the default hook did not print the marker to stderr");
}

/// Runs the named child under this process as its debugger; returns its exit code and every debug string it sent (raw bytes).
fn run_under_debugger(name: &str) -> (u32, Vec<u8>) {
    let exe = std::env::current_exe().unwrap();
    let mut cmd: Vec<u16> = format!("\"{}\" --exact r2_tests::{name} --nocapture", exe.display()).encode_utf16().chain([0]).collect();
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: `cmd` is a writable NUL-terminated buffer; the structures are live.
    unsafe { CreateProcessW(PCWSTR::null(), Some(PWSTR(cmd.as_mut_ptr())), None, None, false, DEBUG_ONLY_THIS_PROCESS, None, PCWSTR::null(), &si, &mut pi) }.expect("spawn child");
    let mut bytes = Vec::new();
    let mut exit = u32::MAX;
    // 60 s timed out on loaded windows-2025 CI runners when parallel test binaries started under DEBUG_ONLY_THIS_PROCESS;
    // 180 s absorbs runner contention while still bounding a hung child well inside the job timeout.
    const DEBUG_EVENT_TIMEOUT_MS: u32 = 180_000;
    loop {
        let mut ev = DEBUG_EVENT::default();
        // SAFETY: valid out structure; DEBUG_EVENT_TIMEOUT_MS absorbs loaded CI runners while bounding a hung child.
        unsafe { WaitForDebugEvent(&mut ev, DEBUG_EVENT_TIMEOUT_MS) }.expect("debug event");
        let mut verdict = DBG_CONTINUE;
        let mut done = false;
        // SAFETY: the union member read matches the event code.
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
                // The initial loader breakpoint is continued; every other exception (a Rust panic is a C++ exception) goes to the program.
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
    // SAFETY: handles from CreateProcessW, closed once.
    unsafe {
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
    }
    (exit, bytes)
}

/// The text as ANSI/UTF-8 bytes or as UTF-16LE (a debug string may arrive either way).
fn contains(hay: &[u8], needle: &str) -> bool {
    let w: Vec<u8> = needle.encode_utf16().flat_map(u16::to_le_bytes).collect();
    hay.windows(needle.len()).any(|x| x == needle.as_bytes()) || hay.windows(w.len()).any(|x| x == w.as_slice())
}

#[test]
fn child_w3_english_and_ascii() {
    if !is_child("child_w3_english_and_ascii") {
        return;
    }
    crate::testkit::installed();
    crate::testkit::restore_test_baseline();
    crate::diag::init(true);
    debug_string(RAN);

    let owner = crate::engine::Owner { conn: 1 << 41, ctx: 1 };
    let _ = crate::engine::key(owner, shanjie_win_proto::Key { kind: 1, ch: b'r' as u32, modifiers: 1 });
    for b in MARKER.bytes() {
        let _ = crate::engine::key(owner, shanjie_win_proto::Key { kind: 1, ch: u32::from(b), modifiers: 0 });
    }
    let _ = crate::engine::set_ascii(owner, true);
    crate::diag::record_ascii("ascii_on");
    for b in MARKER.bytes() {
        let _ = crate::engine::key(owner, shanjie_win_proto::Key { kind: 1, ch: u32::from(b), modifiers: 0 });
    }
    let _ = crate::engine::set_ascii(owner, false);
    crate::diag::record_ascii("ascii_off");
    let _ = crate::engine::key(owner, shanjie_win_proto::Key { kind: 3, ch: 0, modifiers: 0 });
    crate::engine::release(owner);

    let (_, _, diag_u16) = crate::diag::export();
    let diag_s = String::from_utf16_lossy(&diag_u16);
    assert!(diag_s.contains("event=ascii tag=ascii_on") && diag_s.contains("event=ascii tag=ascii_off"));
    assert!(!diag_s.contains(MARKER), "diag output leaked typed English/ASCII marker");
}

#[test]
fn r2_w3_english_and_ascii_never_leak_text() {
    let (ok, out, err) = run_child("child_w3_english_and_ascii");
    assert!(ok, "w3 child failed");
    assert!(out.contains("1 passed"), "w3 child actually ran");
    assert!(!out.contains(MARKER) && !err.contains(MARKER), "marker leaked to stdout or stderr");

    let (exit, dbg) = run_under_debugger("child_w3_english_and_ascii");
    assert!(exit == 0, "w3 child failed under the debugger");
    assert!(contains(&dbg, RAN), "w3 child really ran under the debugger");
    assert!(!contains(&dbg, MARKER), "marker leaked into debug output");
}

#[test]
fn r2_panic_marker_never_reaches_the_debug_output() {
    let (exit, dbg) = run_under_debugger("child_wrapper_panic");
    assert!(exit == 0, "wrapper child failed under the debugger");
    assert!(contains(&dbg, RAN), "the wrapper child really ran (its first debug string arrived)");
    assert!(!contains(&dbg, MARKER), "marker leaked into the debug output");
    // Positive control: a child that sends the marker with OutputDebugStringW is seen.
    let (exit, dbg) = run_under_debugger("child_debug_string");
    assert!(exit == 0, "debug-string child failed");
    assert!(contains(&dbg, MARKER), "positive control: the debug capture did not see OutputDebugStringW");
}

#[test]
fn r2_left_context_and_app_id_never_leak_to_stdout_stderr_or_debug_output() {
    let (ok, out, err) = run_child("child_left_context_and_app_id_no_leak");
    assert!(ok, "left_context/app_id child failed");
    assert!(out.contains("1 passed"), "left_context/app_id child actually ran");
    assert!(!out.contains(MARKER) && !err.contains(MARKER), "marker in left_context/app_id leaked to stdout/stderr");

    let (exit, dbg) = run_under_debugger("child_left_context_and_app_id_no_leak");
    assert!(exit == 0, "left_context/app_id child failed under debugger");
    assert!(contains(&dbg, RAN), "left_context/app_id child really ran");
    assert!(!contains(&dbg, MARKER), "marker in left_context/app_id leaked to OutputDebugString");
}

/// WIN-W4 §3.1 / F12: learning open, write, private-field (IS_PRIVATE / allow_learning=false),
/// and clear emit zero paths or typed text to stdout, stderr, or debugger output.
const LEARN_DIR_MARKER: &str = "R2LEARNDIR8C2E";

#[test]
fn child_learning_r2_flow() {
    if !is_child("child_learning_r2_flow") {
        return;
    }
    use crate::engine::{self, LearnAuth, Owner};
    use crate::learn_lock::{self, LockOutcome};
    use crate::testkit::{chr, kind, parse_keys, repo_root, ENTER, SPACE};
    use shanjie_win_proto::settings::Settings;

    debug_string(RAN);
    let base = std::env::temp_dir().join(format!("shanjie-{LEARN_DIR_MARKER}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let (lock, learning_dir) = match learn_lock::acquire_in_base(&base, LEARN_DIR_MARKER) {
        LockOutcome::Acquired { lock, learning_dir } => (lock, learning_dir),
        _ => panic!("acquire_in_base failed"),
    };
    let mut s = Settings::default();
    s.key_scheme = 0;
    s.rerank = false;
    s.prediction = false;
    let e = engine::load_with_settings(repo_root(), &s).unwrap();
    // SAFETY: unexposed engine.
    let cdir = unsafe { engine::open_learning_raw(e, &learning_dir) }.unwrap();
    engine::install_with_learning(e, &s, Some(cdir));

    let owner = Owner { conn: 777, ctx: 1 };
    // 1. Learning write (normal field).
    let auth_write = LearnAuth { write: true, read: true };
    for k in parse_keys("q / 6 c j i 3") {
        let _ = engine::key_with_auth(owner, k, auth_write);
    }
    let _ = engine::key_with_auth(owner, kind(SPACE), auth_write);
    let _ = engine::key_with_auth(owner, chr('2'), auth_write);
    let _ = engine::key_with_auth(owner, kind(ENTER), auth_write);

    // 2. IS_PRIVATE / allow_learning = false commit (must not write or log).
    let auth_priv = LearnAuth { write: false, read: true };
    for k in parse_keys("s u 3 c l 3") {
        let _ = engine::key_with_auth(owner, k, auth_priv);
    }
    let _ = engine::key_with_auth(owner, kind(SPACE), auth_priv);
    let _ = engine::key_with_auth(owner, chr('2'), auth_priv);
    let _ = engine::key_with_auth(owner, kind(ENTER), auth_priv);

    // 3. Learning clear.
    assert!(engine::clear_learning());
    engine::release(owner);

    // Release LearnStore dir handle before cleaning up temp dir.
    let e2 = engine::load_with_settings(repo_root(), &s).unwrap();
    engine::install_with_settings(e2, &s);
    drop(lock);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn r2_learning_write_private_and_clear_emit_nothing() {
    let (ok, out, err) = run_child("child_learning_r2_flow");
    assert!(ok && out.contains("1 passed"), "learning R2 child failed");
    assert!(!out.contains(LEARN_DIR_MARKER) && !err.contains(LEARN_DIR_MARKER), "learning dir path leaked to stdout/stderr");
    assert!(!out.contains("learning.tsv") && !err.contains("learning.tsv"), "learning filename leaked to stdout/stderr");

    let (exit, dbg) = run_under_debugger("child_learning_r2_flow");
    assert!(exit == 0, "learning R2 child failed under debugger");
    assert!(contains(&dbg, RAN), "learning R2 child actually ran under debugger");
    assert!(!contains(&dbg, LEARN_DIR_MARKER), "learning dir path leaked to debug output");
    assert!(!contains(&dbg, "learning.tsv"), "learning filename leaked to debug output");
}
