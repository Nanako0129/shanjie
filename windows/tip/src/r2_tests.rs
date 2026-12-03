//! R2 behaviour test (docs/spec/windows-tip.md §3.13; the child-process style of the tests in core/src/ffi.rs).
//!
//! The child installs nothing: the production wrapper (`guard::com`) must install the silent hook itself. A panic inside it carries a marker
//! in its message; the parent finds the marker in neither stdout, stderr nor the debug output. Positive controls prove each capture works:
//! a child with the default hook panics unwrapped (the marker must show on stderr), a child calls `OutputDebugStringW` (the marker must
//! arrive as a debug event). The marker is ASCII so a debug-output code page cannot hide it.
use crate::candlayout::Mode;
use crate::{cand, cjk_spacing, guard, modehint, uielem};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::process::Command;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, E_FAIL, E_INVALIDARG, E_NOTIMPL, FALSE, HWND, RECT};
use windows::Win32::System::Diagnostics::Debug::{
    ContinueDebugEvent, OutputDebugStringW, ReadProcessMemory, WaitForDebugEvent, DEBUG_EVENT, EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT, OUTPUT_DEBUG_STRING_EVENT,
};
use windows::Win32::System::Threading::{CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::UI::TextServices::{IEnumTfUIElements, ITfCandidateListUIElement, ITfUIElement, ITfUIElementMgr, ITfUIElementMgr_Impl};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GWL_STYLE, WS_VISIBLE};
use windows_core::{implement, ComObject, Error, Interface, Ref, Result};

const MARKER: &str = "R2MARKER7F3A9C";
/// Sent to the debugger by the wrapper child first, so the parent can tell the child really ran.
const RAN: &str = "R2CHILDRAN";

#[link(name = "oleaut32")]
extern "system" {
    fn GetErrorInfo(reserved: u32, info: *mut *mut c_void) -> i32;
}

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
    let r: Result<()> = guard::com(|| -> Result<()> { panic!("{MARKER}") });
    let e = r.expect_err("a panic inside the wrapper must come back as an error, not unwind");
    assert!(e.code() == E_FAIL, "the failure is a bare E_FAIL");
    let mut info: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid out pointer.
    let hr = unsafe { GetErrorInfo(0, &mut info) };
    assert!(hr == 1 && info.is_null(), "GetErrorInfo is S_FALSE: no error object hangs on the thread");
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

#[implement(ITfUIElementMgr)]
struct R2MockMgr {
    next_id: Cell<u32>,
    retained: RefCell<Option<ITfCandidateListUIElement>>,
}

impl R2MockMgr {
    fn new() -> ComObject<Self> {
        Self { next_id: Cell::new(1), retained: RefCell::new(None) }.into()
    }
}

impl ITfUIElementMgr_Impl for R2MockMgr_Impl {
    fn BeginUIElement(&self, pelement: Ref<'_, ITfUIElement>, pbshow: *mut BOOL, pdwuielementid: *mut u32) -> Result<()> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let cand: ITfCandidateListUIElement = pelement.ok()?.cast()?;
        *self.retained.borrow_mut() = Some(cand);
        // SAFETY: valid test out pointers.
        unsafe {
            *pbshow = FALSE;
            *pdwuielementid = id;
        }
        Ok(())
    }
    fn UpdateUIElement(&self, _dwuielementid: u32) -> Result<()> {
        Ok(())
    }
    fn EndUIElement(&self, _dwuielementid: u32) -> Result<()> {
        Ok(())
    }
    fn GetUIElement(&self, _dwuielementid: u32) -> Result<ITfUIElement> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
    fn EnumUIElements(&self) -> Result<IEnumTfUIElements> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
}

/// Draws every candidate & prediction mode with `MARKER`, and exercises retained COM references across
/// `hide`, `hide_later`, `destroy`, and caught panic (W8-04). The parent scans stdout, stderr and debug output.
#[test]
fn child_candidate_window() {
    if !is_child("child_candidate_window") {
        return;
    }
    debug_string(RAN);
    let marker: Vec<u16> = MARKER.encode_utf16().collect();
    let rect = RECT { left: 100, top: 100, right: 160, bottom: 124 };
    for (mode, selected, cols) in [
        (Mode::VerticalCand, Some(0), 0u8),
        (Mode::VerticalCandExpand, Some(0), 3),
        (Mode::HorizontalCand, Some(0), 0),
        (Mode::HorizontalCandExpand, Some(0), 9),
        (Mode::VerticalPred, None, 0),
        (Mode::VerticalPred, Some(0), 0),
        (Mode::HorizontalPred, None, 0),
    ] {
        cand::show(cand::Show {
            rect: Some(rect),
            owner: HWND::default(),
            doc_mgr: None,
            items: vec![marker.clone(), marker.clone()],
            selected,
            mode,
            columns: cols,
            candidate_first: 0,
            candidate_total: 20,
            key_scheme: 1,
            show_settings: false,
            t_out: 0,
        });
        let Some((hwnd, shown)) = cand::window_for_test() else {
            eprintln!("check failed: no candidate window was made");
            panic!("check failed");
        };
        // SAFETY: plain queries on a window of this thread.
        let (visible, title_len, title) = unsafe {
            let mut buf = [0u16; 16];
            (style_visible(hwnd), GetWindowTextLengthW(hwnd), GetWindowTextW(hwnd, &mut buf))
        };
        if !(shown && visible && title_len == 0 && title == 0) {
            eprintln!("check failed: shown {shown} visible {visible} title length {title_len} {title}");
            panic!("check failed");
        }
        cand::hide();
        // SAFETY: as above.
        let still_visible = unsafe { style_visible(hwnd) };
        if still_visible {
            eprintln!("check failed: the window is still visible after hide");
            panic!("check failed");
        }
    }

    // W8-04: Retained ITfCandidateListUIElement COM reference is zeroed/cleared on hide, hide_later, destroy, and panic.
    let mgr_obj = R2MockMgr::new();
    let mgr: ITfUIElementMgr = mgr_obj.to_interface();
    let make_show = || cand::Show {
        rect: Some(rect),
        owner: HWND::default(),
        doc_mgr: None,
        items: vec![marker.clone(), marker.clone()],
        selected: Some(0),
        mode: Mode::VerticalCand,
        columns: 0,
        candidate_first: 0,
        candidate_total: 20,
        key_scheme: 1,
        show_settings: false,
        t_out: 0,
    };
    let assert_cleared = |what: &str| {
        let retained = mgr_obj.retained.borrow();
        let c = retained.as_ref().expect("retained COM ref");
        // SAFETY: querying retained COM ref after clear path.
        unsafe {
            let ui: ITfUIElement = c.cast().unwrap();
            let desc = ui.GetDescription().unwrap().to_string();
            assert!(!desc.contains(MARKER), "{what}: GetDescription must never contain candidate text");
            assert_eq!(c.GetCount().unwrap(), 0, "{what}: GetCount must be 0 after clear");
            assert_eq!(c.GetString(0).unwrap_err().code(), E_INVALIDARG, "{what}: GetString(0) must be E_INVALIDARG after clear");
        }
    };

    // Path 1: hide()
    cand::present_ui(Some(&mgr), make_show(), None);
    assert!(uielem::active_element_for_test().is_some());
    cand::hide();
    assert_cleared("hide");

    // Path 2: hide_later() (synchronous clear BEFORE timer fires!)
    cand::present_ui(Some(&mgr), make_show(), None);
    cand::hide_later();
    assert_cleared("hide_later");
    cand::hide();

    // Path 3: destroy()
    cand::present_ui(Some(&mgr), make_show(), None);
    cand::destroy();
    assert_cleared("destroy");

    // Path 4: caught panic cleanup
    cand::present_ui(Some(&mgr), make_show(), None);
    let r: Result<()> = guard::com_with(|| -> Result<()> { panic!("{MARKER}") }, || {
        cand::hide();
    });
    assert!(r.is_err());
    assert_cleared("panic");

    cand::destroy();
}

/// The WS_VISIBLE bit of the window's style.
unsafe fn style_visible(hwnd: HWND) -> bool {
    // SAFETY: the caller passes a window of this thread.
    (unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32) & WS_VISIBLE.0 != 0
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
fn child_modehint_and_cjk_spacing_and_break_hint() {
    if !is_child("child_modehint_and_cjk_spacing_and_break_hint") {
        return;
    }
    debug_string(RAN);
    let rect = RECT { left: 100, top: 100, right: 160, bottom: 124 };
    modehint::show(modehint::HintTarget { rect, owner: HWND::default() }, true);
    assert!(modehint::attempted(), "modehint::attempted() protects DllCanUnloadNow");
    let Some((hwnd, shown)) = modehint::window_for_test() else {
        eprintln!("check failed: no modehint window was made");
        panic!("check failed");
    };
    // SAFETY: plain queries on a window of this thread.
    let (visible, title_len, title) = unsafe {
        let mut buf = [0u16; 16];
        (style_visible(hwnd), GetWindowTextLengthW(hwnd), GetWindowTextW(hwnd, &mut buf))
    };
    assert!(shown && visible && title_len == 0 && title == 0, "modehint visible with empty title");
    modehint::show(modehint::HintTarget { rect, owner: HWND::default() }, false);
    modehint::destroy();

    // Exercise cand::show_hint ("空白：英文斷開") after an active candidate window + UIElement,
    // verifying empty window title AND that both `uielem` and `HoverSnap`/interactive caches are cleared!
    let mgr_obj = R2MockMgr::new();
    let mgr: ITfUIElementMgr = mgr_obj.to_interface();
    let marker_u16_cand: Vec<u16> = MARKER.encode_utf16().collect();
    cand::present_ui(
        Some(&mgr),
        cand::Show {
            rect: Some(rect),
            owner: HWND::default(),
            doc_mgr: None,
            items: vec![marker_u16_cand.clone()],
            selected: Some(0),
            mode: Mode::VerticalCand,
            columns: 0,
            candidate_first: 0,
            candidate_total: 1,
            key_scheme: 1,
            show_settings: false,
            t_out: 0,
        },
        None,
    );
    assert!(uielem::active_element_for_test().is_some(), "UIElement active before show_hint");
    cand::show_hint(cand::HintShow { rect, owner: HWND::default(), t_out: 0 });
    assert!(uielem::active_element_for_test().is_none(), "show_hint must end any active UIElement");
    assert!(cand::interactive_cache_empty_for_test(), "show_hint must clear HoverSnap and interactive regions");
    let Some((chwnd, cshown)) = cand::window_for_test() else {
        eprintln!("check failed: no cand hint window was made");
        panic!("check failed");
    };
    // SAFETY: plain query on window of this thread.
    let ctitle_len = unsafe { GetWindowTextLengthW(chwnd) };
    assert!(cshown && ctitle_len == 0, "cand break hint visible with empty title");
    cand::destroy();

    // Exercise cjk_spacing with marker text; LastCharKind holds no text and leaks nothing.
    let marker_u16: Vec<u16> = format!("測試{MARKER}寫").encode_utf16().collect();
    let (spaced, next) = cjk_spacing::apply(cjk_spacing::LastCharKind::Han, &marker_u16);
    assert!(!spaced.is_empty() && next == cjk_spacing::LastCharKind::Han);
}

#[test]
fn r2_candidate_text_never_reaches_stdout_stderr_or_the_debug_output() {
    let (ok, out, err) = run_child("child_candidate_window");
    assert!(ok, "candidate window child failed: {err}");
    assert!(out.contains("1 passed"), "candidate window child actually ran");
    assert!(!out.contains(MARKER) && !err.contains(MARKER), "a candidate text reached stdout or stderr");
    // Under the debugger: the drawing must not send the marker to `OutputDebugString` (the positive control is in the test above).
    let (exit, dbg) = run_under_debugger("child_candidate_window");
    assert!(exit == 0, "candidate window child failed under the debugger");
    assert!(contains(&dbg, RAN), "the candidate window child really ran (its first debug string arrived)");
    assert!(!contains(&dbg, MARKER), "a candidate text reached the debug output");
}

#[test]
fn r2_modehint_break_hint_and_cjk_spacing_never_leak_text() {
    let (ok, out, err) = run_child("child_modehint_and_cjk_spacing_and_break_hint");
    assert!(ok, "modehint/cjk_spacing child failed: {err}");
    assert!(out.contains("1 passed"), "child actually ran");
    assert!(!out.contains(MARKER) && !err.contains(MARKER), "marker reached stdout or stderr");
    let (exit, dbg) = run_under_debugger("child_modehint_and_cjk_spacing_and_break_hint");
    assert!(exit == 0, "modehint/cjk_spacing child failed under the debugger");
    assert!(contains(&dbg, RAN), "child really ran");
    assert!(!contains(&dbg, MARKER), "marker reached the debug output");
}
