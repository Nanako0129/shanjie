//! Diagnostic preview dialog (read-only, non-selectable) and privacy-hardened clipboard copy (WIN-W1 §1.4, W1-02).
//!
//! Security invariants:
//! - The preview renders text with a custom painted viewport (`DrawTextW`), NOT an `EDIT` control, so
//!   text cannot be selected or copied via Ctrl+C around our `clear_gen` recheck and privacy exclusion flags.
//! - Before writing to the clipboard, "複製" re-queries `T_GET_DIAG` and aborts if `clear_gen` changed.
//! - Inside a single `OpenClipboard` transaction, writes `CF_UNICODETEXT` PLUS all three Windows clipboard
//!   privacy exclusion formats:
//!   1. `ExcludeClipboardContentFromMonitorProcessing` = 0
//!   2. `CanIncludeInClipboardHistory` = 0
//!   3. `CanUploadToCloudClipboard` = 0
//!   If any exclusion format write fails, `EmptyClipboard()` is called before `CloseClipboard()`.

use crate::guard;
use crate::pipe::{self, DiagSnapshot};
use crate::token::Facts;
use std::ffi::c_void;
use std::sync::Once;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, DeleteObject, DrawTextW, EndPaint, FillRect, GetSysColor, GetSysColorBrush, InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLIP_DEFAULT_PRECIS,
    COLOR_3DFACE, COLOR_WINDOW, COLOR_WINDOWTEXT, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, FIXED_PITCH, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetScrollInfo, GetWindowLongPtrW, LoadCursorW, MoveWindow, PostMessageW,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HMENU, IDC_ARROW, MSG, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBTRACK, SB_VERT, SCROLLBAR_COMMAND, SCROLLINFO, SIF_ALL, SIF_POS, SW_SHOW, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_SETFONT, WM_SIZE, WM_VSCROLL, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME,
    WS_POPUP, WS_SYSMENU, WS_VISIBLE, WS_VSCROLL,
};

const FMT_EXCLUDE_MONITOR: PCWSTR = w!("ExcludeClipboardContentFromMonitorProcessing");
const FMT_HISTORY: PCWSTR = w!("CanIncludeInClipboardHistory");
const FMT_CLOUD: PCWSTR = w!("CanUploadToCloudClipboard");

const ID_BTN_CANCEL: usize = 2;
const ID_BTN_COPY: usize = 1001;

#[derive(PartialEq, Eq)]
pub enum CopyOutcome {
    Copied,
    Aborted,
    Failed,
}

fn alloc_global_bytes(bytes: &[u8]) -> Option<HGLOBAL> {
    // SAFETY: allocates moveable global memory sized to `bytes.len()`, copies into it, unlocks.
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
        let ptr = GlobalLock(h);
        if ptr.is_null() {
            let _ = GlobalFree(Some(h));
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(h);
        Some(h)
    }
}

fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> bool {
    let Some(h) = alloc_global_bytes(bytes) else {
        return false;
    };
    // SAFETY: `h` transfers ownership to the clipboard on success; freed here on failure.
    if unsafe { SetClipboardData(format, Some(HANDLE(h.0))) }.is_err() {
        unsafe {
            let _ = GlobalFree(Some(h));
        }
        return false;
    }
    true
}

/// Writes `text_utf16` to the clipboard ONLY IF `recheck()` confirms `clear_gen == preview_clear_gen`,
/// attaching all three Windows clipboard privacy exclusion formats inside a single `OpenClipboard` transaction.
pub fn copy_diag_checked(hwnd: Option<HWND>, text_utf16: &[u16], preview_clear_gen: u64, recheck: impl FnOnce() -> Option<u64>) -> CopyOutcome {
    match recheck() {
        Some(cur_gen) if cur_gen == preview_clear_gen => {}
        _ => return CopyOutcome::Aborted,
    }
    // SAFETY: NUL-terminated static format names.
    let (fmt_exclude, fmt_history, fmt_cloud) = unsafe {
        (
            RegisterClipboardFormatW(FMT_EXCLUDE_MONITOR),
            RegisterClipboardFormatW(FMT_HISTORY),
            RegisterClipboardFormatW(FMT_CLOUD),
        )
    };
    if fmt_exclude == 0 || fmt_history == 0 || fmt_cloud == 0 {
        return CopyOutcome::Failed;
    }

    // Build UTF-16LE + NUL byte buffer.
    let mut text_bytes = Vec::with_capacity((text_utf16.len() + 1) * 2);
    for &u in text_utf16 {
        text_bytes.extend_from_slice(&u.to_le_bytes());
    }
    text_bytes.extend_from_slice(&0u16.to_le_bytes());
    let zero_dword = 0u32.to_le_bytes();

    // SAFETY: single OpenClipboard .. CloseClipboard transaction; EmptyClipboard on any failure so text never sits unguarded.
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return CopyOutcome::Failed;
        }
        let ok = EmptyClipboard().is_ok()
            && set_clipboard_bytes(u32::from(CF_UNICODETEXT.0), &text_bytes)
            && set_clipboard_bytes(fmt_exclude, &zero_dword)
            && set_clipboard_bytes(fmt_history, &zero_dword)
            && set_clipboard_bytes(fmt_cloud, &zero_dword);
        if !ok {
            let _ = EmptyClipboard();
        }
        let _ = CloseClipboard();
        if ok {
            CopyOutcome::Copied
        } else {
            CopyOutcome::Failed
        }
    }
}

// ---- Non-selectable read-only preview modal dialog ----

struct PreviewState<'a> {
    me: &'a Facts,
    snap: DiagSnapshot,
    text_with_crlf: Vec<u16>,
    mono_font: HFONT,
    ui_font: HFONT,
    canvas: HWND,
    btn_cancel: HWND,
    btn_copy: HWND,
    scroll_y: i32,
    content_h: i32,
    done: bool,
}

fn to_crlf_utf16(src: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(src.len() + 64);
    for &u in src {
        if u == u16::from(b'\n') {
            out.push(u16::from(b'\r'));
        }
        out.push(u);
    }
    out
}

fn register_preview_classes(hinst: HINSTANCE) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain class registration using this process's HINSTANCE.
        unsafe {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let dlg_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(preview_wnd_proc),
                hInstance: hinst,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_3DFACE),
                lpszClassName: w!("ShanjieDiagPreviewDlg"),
                ..Default::default()
            };
            let _ = RegisterClassExW(&dlg_cls);

            let canvas_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(canvas_wnd_proc),
                hInstance: hinst,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: w!("ShanjieDiagCanvas"),
                ..Default::default()
            };
            let _ = RegisterClassExW(&canvas_cls);
        }
    });
}

fn scale(v: i32, dpi: u32) -> i32 {
    (v * dpi as i32 + 48) / 96
}

fn update_canvas_scroll(state: &mut PreviewState) {
    if state.canvas.0.is_null() {
        return;
    }
    let mut rc = RECT::default();
    // SAFETY: live child window.
    unsafe {
        if GetClientRect(state.canvas, &mut rc).is_err() {
            return;
        }
        let view_h = (rc.bottom - rc.top).max(1);
        let pad = 8;
        let mut calc = RECT { left: pad, top: pad, right: (rc.right - pad).max(pad + 1), bottom: 0 };
        let hdc = windows::Win32::Graphics::Gdi::GetDC(Some(state.canvas));
        if !hdc.is_invalid() {
            let old = SelectObject(hdc, HGDIOBJ(state.mono_font.0));
            let mut tmp = state.text_with_crlf.clone();
            let h = DrawTextW(hdc, &mut tmp, &mut calc, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT);
            SelectObject(hdc, old);
            windows::Win32::Graphics::Gdi::ReleaseDC(Some(state.canvas), hdc);
            state.content_h = h + pad * 2;
        }
        let max_scroll = (state.content_h - view_h).max(0);
        state.scroll_y = state.scroll_y.clamp(0, max_scroll);
        let si = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            nMin: 0,
            nMax: state.content_h.max(view_h) - 1,
            nPage: view_h as u32,
            nPos: state.scroll_y,
            nTrackPos: 0,
        };
        SetScrollInfo(state.canvas, SB_VERT, &si, true);
        let _ = InvalidateRect(Some(state.canvas), None, true);
    }
}

unsafe extern "system" fn canvas_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        // SAFETY: GWLP_USERDATA holds pointer to `PreviewState` alive for the modal loop.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PreviewState;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let state = unsafe { &mut *ptr };
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                // SAFETY: standard BeginPaint/EndPaint pair.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    FillRect(hdc, &rc, GetSysColorBrush(COLOR_WINDOW));
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                    let old = SelectObject(hdc, HGDIOBJ(state.mono_font.0));
                    let pad = 8;
                    let mut draw_rc = RECT { left: pad, top: pad - state.scroll_y, right: (rc.right - pad).max(pad + 1), bottom: rc.bottom + state.content_h };
                    let mut tmp = state.text_with_crlf.clone();
                    DrawTextW(hdc, &mut tmp, &mut draw_rc, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);
                    SelectObject(hdc, old);
                    let _ = EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_VSCROLL => {
                let mut si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
                // SAFETY: live scrollbar query.
                unsafe {
                    if GetScrollInfo(hwnd, SB_VERT, &mut si).is_ok() {
                        let cmd = SCROLLBAR_COMMAND((wparam.0 & 0xFFFF) as i32);
                        let mut pos = si.nPos;
                        match cmd {
                            SB_LINEUP => pos -= 24,
                            SB_LINEDOWN => pos += 24,
                            SB_PAGEUP => pos -= si.nPage as i32,
                            SB_PAGEDOWN => pos += si.nPage as i32,
                            SB_THUMBTRACK => pos = si.nTrackPos,
                            _ => {}
                        }
                        let max_pos = (si.nMax - si.nPage as i32 + 1).max(0);
                        state.scroll_y = pos.clamp(0, max_pos);
                        si.fMask = SIF_POS;
                        si.nPos = state.scroll_y;
                        SetScrollInfo(hwnd, SB_VERT, &si, true);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as i32;
                let mut rc = RECT::default();
                // SAFETY: live child window.
                unsafe {
                    let _ = GetClientRect(hwnd, &mut rc);
                    let view_h = (rc.bottom - rc.top).max(1);
                    let max_scroll = (state.content_h - view_h).max(0);
                    state.scroll_y = (state.scroll_y - (delta / 120) * 48).clamp(0, max_scroll);
                    let si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_POS, nPos: state.scroll_y, ..Default::default() };
                    SetScrollInfo(hwnd, SB_VERT, &si, true);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                LRESULT(0)
            }
            WM_NCDESTROY => {
                // SAFETY: detach state pointer before teardown completes.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

unsafe extern "system" fn preview_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        // SAFETY: GWLP_USERDATA points to `PreviewState` during the modal loop.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PreviewState;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let state = unsafe { &mut *ptr };
        match msg {
            WM_SIZE => {
                let mut rc = RECT::default();
                // SAFETY: live window.
                unsafe {
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    let _ = GetClientRect(hwnd, &mut rc);
                    let pad = scale(12, dpi);
                    let btn_w = scale(84, dpi);
                    let btn_h = scale(28, dpi);
                    let btn_y = rc.bottom - pad - btn_h;
                    let canvas_h = (btn_y - pad * 2).max(40);
                    let _ = MoveWindow(state.canvas, pad, pad, (rc.right - pad * 2).max(100), canvas_h, true);
                    let _ = MoveWindow(state.btn_copy, rc.right - pad - btn_w, btn_y, btn_w, btn_h, true);
                    let _ = MoveWindow(state.btn_cancel, rc.right - pad * 2 - btn_w * 2, btn_y, btn_w, btn_h, true);
                }
                update_canvas_scroll(state);
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if code == BN_CLICKED {
                    if id == ID_BTN_COPY {
                        let me = state.me;
                        let clear_gen = state.snap.clear_gen;
                        let _ = copy_diag_checked(Some(hwnd), &state.snap.text, clear_gen, || pipe::get_diag(me).map(|s| s.clear_gen));
                        // SAFETY: post close to exit modal loop cleanly.
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(0);
                    }
                    if id == ID_BTN_CANCEL {
                        // SAFETY: post close.
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(0);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                state.done = true;
                // SAFETY: destroys modal dialog.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                state.done = true;
                LRESULT(0)
            }
            WM_NCDESTROY => {
                // SAFETY: detach state pointer before teardown completes.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

/// Displays the read-only non-selectable diagnostic preview dialog modally over `owner`.
pub fn show_diag_preview(owner: HWND, me: &Facts, snap: DiagSnapshot, ui_font: HFONT, dark: bool) {
    // SAFETY: Win32 modal popup lifecycle with balanced EnableWindow, DestroyWindow, and font cleanup.
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else { return };
        let hinst = HINSTANCE(hmod.0);
        register_preview_classes(hinst);
        let dpi = GetDpiForWindow(owner).max(96);
        let mono_font = CreateFontW(
            -scale(12, dpi),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            DEFAULT_QUALITY,
            FIXED_PITCH.0 as u32,
            w!("Consolas"),
        );
        let text_with_crlf = to_crlf_utf16(&snap.text);
        let mut state = Box::new(PreviewState {
            me,
            snap,
            text_with_crlf,
            mono_font,
            ui_font,
            canvas: HWND::default(),
            btn_cancel: HWND::default(),
            btn_copy: HWND::default(),
            scroll_y: 0,
            content_h: 0,
            done: false,
        });
        let w_px = scale(540, dpi);
        let h_px = scale(400, dpi);
        let Ok(dlg) = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            w!("ShanjieDiagPreviewDlg"),
            w!("診斷紀錄預覽"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            120,
            120,
            w_px,
            h_px,
            Some(owner),
            None,
            Some(hinst),
            None,
        ) else {
            let _ = DeleteObject(HGDIOBJ(mono_font.0));
            return;
        };
        let dark_val: i32 = i32::from(dark);
        let _ = DwmSetWindowAttribute(dlg, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark_val as *const i32).cast::<c_void>(), std::mem::size_of::<i32>() as u32);

        let state_ptr = (&mut *state as *mut PreviewState) as isize;
        SetWindowLongPtrW(dlg, GWLP_USERDATA, state_ptr);

        if let Ok(canvas) = CreateWindowExW(
            Default::default(),
            w!("ShanjieDiagCanvas"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL,
            0,
            0,
            100,
            100,
            Some(dlg),
            None,
            Some(hinst),
            None,
        ) {
            SetWindowLongPtrW(canvas, GWLP_USERDATA, state_ptr);
            state.canvas = canvas;
        }
        if let Ok(b) = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("取消"),
            WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            0,
            0,
            80,
            28,
            Some(dlg),
            Some(HMENU(ID_BTN_CANCEL as *mut c_void)),
            Some(hinst),
            None,
        ) {
            let _ = SendMessageW(b, WM_SETFONT, Some(WPARAM(state.ui_font.0 as usize)), Some(LPARAM(1)));
            state.btn_cancel = b;
        }
        if let Ok(b) = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("複製"),
            WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            0,
            0,
            80,
            28,
            Some(dlg),
            Some(HMENU(ID_BTN_COPY as *mut c_void)),
            Some(hinst),
            None,
        ) {
            let _ = SendMessageW(b, WM_SETFONT, Some(WPARAM(state.ui_font.0 as usize)), Some(LPARAM(1)));
            state.btn_copy = b;
        }

        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        // Trigger initial layout.
        let _ = SendMessageW(dlg, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));

        let mut msg = MSG::default();
        while !state.done && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
        let _ = DeleteObject(HGDIOBJ(mono_font.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, PoisonError};
    use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};

    static CLIP_LOCK: Mutex<()> = Mutex::new(());

    /// WIN-W1 §3.1 (W1-02): if `clear_gen` changed (or recheck fails), copy MUST abort without modifying clipboard.
    #[test]
    fn clear_gen_mismatch_aborts_copy() {
        let text: Vec<u16> = "diag line\n".encode_utf16().collect();
        assert!(copy_diag_checked(None, &text, 5, || Some(6)) == CopyOutcome::Aborted, "different clear_gen aborts");
        assert!(copy_diag_checked(None, &text, 5, || None) == CopyOutcome::Aborted, "failed recheck aborts");
    }

    /// WIN-W1 §3.1 (W1-02): safe copy writes `CF_UNICODETEXT` AND all three privacy exclusion formats (DWORD 0).
    #[test]
    fn clipboard_copy_writes_all_three_privacy_exclusion_formats() {
        let _g = CLIP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let text: Vec<u16> = "shanjie-diag-test\n".encode_utf16().collect();
        assert!(copy_diag_checked(None, &text, 7, || Some(7)) == CopyOutcome::Copied, "matching clear_gen copies");

        // SAFETY: inspect clipboard within a single OpenClipboard .. CloseClipboard transaction, then empty.
        unsafe {
            OpenClipboard(None).expect("OpenClipboard for verification");
            assert!(IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_ok(), "CF_UNICODETEXT present");
            for fmt_name in [FMT_EXCLUDE_MONITOR, FMT_HISTORY, FMT_CLOUD] {
                let fmt = RegisterClipboardFormatW(fmt_name);
                assert!(fmt != 0);
                assert!(IsClipboardFormatAvailable(fmt).is_ok(), "privacy format present");
                let h = GetClipboardData(fmt).expect("GetClipboardData");
                let p = GlobalLock(HGLOBAL(h.0));
                assert!(!p.is_null());
                let val = *(p.cast::<u32>());
                let _ = GlobalUnlock(HGLOBAL(h.0));
                assert_eq!(val, 0, "privacy exclusion format must be DWORD 0");
            }
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}
