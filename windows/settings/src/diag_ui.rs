//! Diagnostic preview dialog (read-only, non-selectable) and privacy-hardened clipboard copy (WIN-W1 §1.4, W1-02).
//!
//! Security & soundness invariants:
//! - The preview renders text with a custom painted viewport (`DrawTextW`), NOT an `EDIT` control, so
//!   text cannot be selected or copied via Ctrl+C around our `clear_gen` recheck and privacy exclusion flags.
//! - Window state lives strictly in `thread_local! { RefCell<Option<PreviewState>> }` matched by `HWND`
//!   (never in `GWLP_USERDATA`), and every `RefCell` borrow is dropped BEFORE any Win32 call that can
//!   dispatch window messages synchronously.
//! - Before writing to the clipboard, "複製" re-queries `T_GET_DIAG`, rejects empty snapshots, and aborts
//!   if `clear_gen` changed.
//! - Inside a single `OpenClipboard` transaction, writes `CF_UNICODETEXT` PLUS all three Windows clipboard
//!   privacy exclusion formats:
//!   1. `ExcludeClipboardContentFromMonitorProcessing` = 0
//!   2. `CanIncludeInClipboardHistory` = 0
//!   3. `CanUploadToCloudClipboard` = 0
//!   If any exclusion format write fails, `EmptyClipboard()` is called before `CloseClipboard()`.

use crate::guard;
use crate::pipe::{self, DiagSnapshot};
use crate::token::Facts;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Once;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetSysColor, GetSysColorBrush, InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    CLIP_DEFAULT_PRECIS, COLOR_3DFACE, COLOR_WINDOW, COLOR_WINDOWTEXT, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, FIXED_PITCH, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetScrollInfo, IsWindow, LoadCursorW, MoveWindow, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, ShowWindow, TranslateMessage, BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, HMENU, IDC_ARROW, MSG,
    SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBTRACK, SB_VERT, SCROLLBAR_COMMAND, SCROLLINFO, SIF_ALL, SIF_POS, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SW_SHOW,
    WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_SETFONT, WM_SIZE, WM_VSCROLL, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_DLGMODALFRAME, WS_POPUP, WS_SYSMENU, WS_VISIBLE, WS_VSCROLL,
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

struct PreviewState {
    me: Rc<Facts>,
    dlg: HWND,
    canvas: HWND,
    btn_cancel: HWND,
    btn_copy: HWND,
    snap: DiagSnapshot,
    text_with_crlf: Vec<u16>,
    mono_font: HFONT,
    scroll_y: i32,
    content_h: i32,
    done: bool,
}

thread_local! {
    /// Active modal preview state on this UI thread, matched by `HWND` (zero `GWLP_USERDATA` pointers).
    static PREVIEW: RefCell<Option<PreviewState>> = const { RefCell::new(None) };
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
            let h_icon = crate::helpers::load_shared_app_icon(hinst, SM_CXICON, SM_CYICON);
            let h_icon_sm = crate::helpers::load_shared_app_icon(hinst, SM_CXSMICON, SM_CYSMICON);
            let dlg_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(preview_wnd_proc),
                hInstance: hinst,
                hIcon: h_icon,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_3DFACE),
                lpszClassName: w!("ShanjieDiagPreviewDlg"),
                hIconSm: h_icon_sm,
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

fn update_canvas_scroll() {
    let Some((canvas, mono_font, mut tmp)) = PREVIEW.with(|cell| {
        let g = cell.borrow();
        let s = g.as_ref()?;
        if s.canvas.0.is_null() {
            return None;
        }
        Some((s.canvas, s.mono_font, s.text_with_crlf.clone()))
    }) else {
        return;
    };

    let mut rc = RECT::default();
    // SAFETY: live child window; zero `PREVIEW` borrow held during Win32/GDI calls.
    let (view_h, measured_h) = unsafe {
        if GetClientRect(canvas, &mut rc).is_err() {
            return;
        }
        let view_h = (rc.bottom - rc.top).max(1);
        let pad = 8;
        let mut calc = RECT { left: pad, top: pad, right: (rc.right - pad).max(pad + 1), bottom: 0 };
        let hdc = GetDC(Some(canvas));
        let measured = if !hdc.is_invalid() {
            let old = SelectObject(hdc, HGDIOBJ(mono_font.0));
            let h = DrawTextW(hdc, &mut tmp, &mut calc, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT);
            SelectObject(hdc, old);
            ReleaseDC(Some(canvas), hdc);
            Some(h + pad * 2)
        } else {
            None
        };
        (view_h, measured)
    };

    let Some((content_h, scroll_y)) = PREVIEW.with(|cell| {
        let mut g = cell.borrow_mut();
        let s = g.as_mut()?;
        if s.canvas != canvas {
            return None;
        }
        if let Some(ch) = measured_h {
            s.content_h = ch;
        }
        let max_scroll = (s.content_h - view_h).max(0);
        s.scroll_y = s.scroll_y.clamp(0, max_scroll);
        Some((s.content_h, s.scroll_y))
    }) else {
        return;
    };

    let si = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        nMin: 0,
        nMax: content_h.max(view_h) - 1,
        nPage: view_h as u32,
        nPos: scroll_y,
        nTrackPos: 0,
    };
    // SAFETY: live child window; zero `PREVIEW` borrow held.
    unsafe {
        SetScrollInfo(canvas, SB_VERT, &si, true);
        let _ = InvalidateRect(Some(canvas), None, true);
    }
}

unsafe extern "system" fn canvas_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        let ours = PREVIEW.with(|cell| cell.borrow().as_ref().is_some_and(|s| s.canvas == hwnd));
        if !ours {
            // SAFETY: non-matching or not-yet-registered window falls through to DefWindowProcW.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        match msg {
            WM_PAINT => {
                let Some((mono_font, scroll_y, content_h, mut tmp)) = PREVIEW.with(|cell| {
                    let g = cell.borrow();
                    let s = g.as_ref().filter(|s| s.canvas == hwnd)?;
                    Some((s.mono_font, s.scroll_y, s.content_h, s.text_with_crlf.clone()))
                }) else {
                    return LRESULT(0);
                };
                let mut ps = PAINTSTRUCT::default();
                // SAFETY: standard BeginPaint/EndPaint pair; zero `PREVIEW` borrow held.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    FillRect(hdc, &rc, GetSysColorBrush(COLOR_WINDOW));
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                    let old = SelectObject(hdc, HGDIOBJ(mono_font.0));
                    let pad = 8;
                    let mut draw_rc = RECT { left: pad, top: pad - scroll_y, right: (rc.right - pad).max(pad + 1), bottom: rc.bottom + content_h };
                    DrawTextW(hdc, &mut tmp, &mut draw_rc, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);
                    SelectObject(hdc, old);
                    let _ = EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_VSCROLL => {
                let mut si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
                // SAFETY: live scrollbar query with zero `PREVIEW` borrow held.
                if unsafe { GetScrollInfo(hwnd, SB_VERT, &mut si) }.is_ok() {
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
                    let clamped = pos.clamp(0, max_pos);
                    PREVIEW.with(|cell| {
                        if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.canvas == hwnd) {
                            s.scroll_y = clamped;
                        }
                    });
                    si.fMask = SIF_POS;
                    si.nPos = clamped;
                    // SAFETY: live child window; zero `PREVIEW` borrow held.
                    unsafe {
                        SetScrollInfo(hwnd, SB_VERT, &si, true);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as i32;
                let mut rc = RECT::default();
                // SAFETY: live child window with zero `PREVIEW` borrow held.
                let _ = unsafe { GetClientRect(hwnd, &mut rc) };
                let view_h = (rc.bottom - rc.top).max(1);
                let new_pos = PREVIEW.with(|cell| {
                    let mut g = cell.borrow_mut();
                    let s = g.as_mut().filter(|s| s.canvas == hwnd)?;
                    let max_scroll = (s.content_h - view_h).max(0);
                    s.scroll_y = (s.scroll_y - (delta / 120) * 48).clamp(0, max_scroll);
                    Some(s.scroll_y)
                });
                if let Some(pos) = new_pos {
                    let si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_POS, nPos: pos, ..Default::default() };
                    // SAFETY: live child window; zero `PREVIEW` borrow held.
                    unsafe {
                        SetScrollInfo(hwnd, SB_VERT, &si, true);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                LRESULT(0)
            }
            WM_NCDESTROY => {
                PREVIEW.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.canvas == hwnd) {
                        s.canvas = HWND::default();
                    }
                });
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

unsafe extern "system" fn preview_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        let ours = PREVIEW.with(|cell| cell.borrow().as_ref().is_some_and(|s| s.dlg == hwnd));
        if !ours {
            // SAFETY: non-matching or not-yet-registered window falls through to DefWindowProcW.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        match msg {
            WM_SIZE => {
                let Some((canvas, btn_copy, btn_cancel)) = PREVIEW.with(|cell| {
                    let g = cell.borrow();
                    let s = g.as_ref().filter(|s| s.dlg == hwnd)?;
                    Some((s.canvas, s.btn_copy, s.btn_cancel))
                }) else {
                    return LRESULT(0);
                };
                let mut rc = RECT::default();
                // SAFETY: live window and children; zero `PREVIEW` borrow held across MoveWindow.
                unsafe {
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    let _ = GetClientRect(hwnd, &mut rc);
                    let pad = scale(12, dpi);
                    let btn_w = scale(84, dpi);
                    let btn_h = scale(28, dpi);
                    let btn_y = rc.bottom - pad - btn_h;
                    let canvas_h = (btn_y - pad * 2).max(40);
                    let _ = MoveWindow(canvas, pad, pad, (rc.right - pad * 2).max(100), canvas_h, true);
                    let _ = MoveWindow(btn_copy, rc.right - pad - btn_w, btn_y, btn_w, btn_h, true);
                    let _ = MoveWindow(btn_cancel, rc.right - pad * 2 - btn_w * 2, btn_y, btn_w, btn_h, true);
                }
                update_canvas_scroll();
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if code == BN_CLICKED {
                    if id == ID_BTN_COPY {
                        let copied_args = PREVIEW.with(|cell| {
                            let g = cell.borrow();
                            let s = g.as_ref().filter(|s| s.dlg == hwnd)?;
                            Some((Rc::clone(&s.me), s.snap.clear_gen, s.snap.text.clone()))
                        });
                        if let Some((me, clear_gen, text)) = copied_args {
                            // P3: reject empty snapshots during recheck in addition to `clear_gen` mismatch.
                            let _ = copy_diag_checked(Some(hwnd), &text, clear_gen, || pipe::get_diag(&me).filter(|s| !s.empty).map(|s| s.clear_gen));
                        }
                        // SAFETY: post close to exit modal loop cleanly; zero `PREVIEW` borrow held.
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(0);
                    }
                    if id == ID_BTN_CANCEL {
                        // SAFETY: post close with zero `PREVIEW` borrow held.
                        unsafe {
                            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(0);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                PREVIEW.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.dlg == hwnd) {
                        s.done = true;
                    }
                });
                // SAFETY: destroys modal dialog; zero `PREVIEW` borrow held so WM_DESTROY/WM_NCDESTROY re-entry is safe.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PREVIEW.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.dlg == hwnd) {
                        s.done = true;
                    }
                });
                LRESULT(0)
            }
            WM_NCDESTROY => {
                PREVIEW.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.dlg == hwnd) {
                        s.dlg = HWND::default();
                        s.done = true;
                    }
                });
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

/// Creates the preview dialog and its child controls (without showing or storing any `GWLP_USERDATA`).
/// Returns `(dlg, canvas, btn_cancel, btn_copy)` on success.
fn create_preview_windows(owner: Option<HWND>, hinst: HINSTANCE, ui_font: HFONT, dpi: u32, dark: bool) -> Option<(HWND, HWND, HWND, HWND)> {
    register_preview_classes(hinst);
    let w_px = scale(540, dpi);
    let h_px = scale(400, dpi);
    // SAFETY: Win32 popup and child control creation; zero `PREVIEW` borrow held.
    unsafe {
        let dlg = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            w!("ShanjieDiagPreviewDlg"),
            w!("診斷紀錄預覽"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            120,
            120,
            w_px,
            h_px,
            owner,
            None,
            Some(hinst),
            None,
        )
        .ok()?;
        crate::helpers::set_immersive_dark_mode(dlg, dark);

        let canvas = CreateWindowExW(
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
        )
        .unwrap_or_default();

        let btn_cancel = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("取消"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            0,
            0,
            80,
            28,
            Some(dlg),
            Some(HMENU(ID_BTN_CANCEL as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !btn_cancel.0.is_null() {
            let _ = SendMessageW(btn_cancel, WM_SETFONT, Some(WPARAM(ui_font.0 as usize)), Some(LPARAM(1)));
        }

        let btn_copy = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("複製"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            0,
            0,
            80,
            28,
            Some(dlg),
            Some(HMENU(ID_BTN_COPY as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !btn_copy.0.is_null() {
            let _ = SendMessageW(btn_copy, WM_SETFONT, Some(WPARAM(ui_font.0 as usize)), Some(LPARAM(1)));
        }

        Some((dlg, canvas, btn_cancel, btn_copy))
    }
}

/// Displays the read-only non-selectable diagnostic preview dialog modally over `owner`.
#[allow(dead_code)]
pub fn show_diag_preview(owner: HWND, me: Rc<Facts>, snap: DiagSnapshot, ui_font: HFONT, dark: bool) {
    // SAFETY: Win32 modal popup lifecycle with balanced EnableWindow, DestroyWindow, and font cleanup.
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else { return };
        let hinst = HINSTANCE(hmod.0);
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
        let Some((dlg, canvas, btn_cancel, btn_copy)) = create_preview_windows(Some(owner), hinst, ui_font, dpi, dark) else {
            let _ = DeleteObject(HGDIOBJ(mono_font.0));
            return;
        };

        let text_with_crlf = to_crlf_utf16(&snap.text);
        PREVIEW.with(|cell| {
            *cell.borrow_mut() = Some(PreviewState {
                me,
                dlg,
                canvas,
                btn_cancel,
                btn_copy,
                snap,
                text_with_crlf,
                mono_font,
                scroll_y: 0,
                content_h: 0,
                done: false,
            });
        });

        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        // Trigger initial layout (with zero `PREVIEW` borrow held).
        let _ = SendMessageW(dlg, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));

        let mut msg = MSG::default();
        let mut quit_code: Option<i32> = None;
        loop {
            let done = PREVIEW.with(|cell| cell.borrow().as_ref().is_none_or(|s| s.done));
            if done {
                break;
            }
            let r = GetMessageW(&mut msg, None, 0, 0).0;
            if r == 0 {
                // WM_QUIT arrived while modal dialog was open: tear down cleanly and re-post for outer loop.
                quit_code = Some(msg.wParam.0 as i32);
                break;
            }
            if r < 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let live_dlg = PREVIEW.with(|cell| cell.borrow().as_ref().map(|s| s.dlg).filter(|h| !h.0.is_null()));
        if let Some(d) = live_dlg {
            if IsWindow(Some(d)).as_bool() {
                let _ = DestroyWindow(d);
            }
        }
        PREVIEW.with(|cell| {
            *cell.borrow_mut() = None;
        });
        if let Some(code) = quit_code {
            PostQuitMessage(code);
        }

        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
        let _ = DeleteObject(HGDIOBJ(mono_font.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token;
    use std::sync::{Mutex, PoisonError};
    use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, GWLP_USERDATA};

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

    /// Finding 1 regression: preview dialog and canvas NEVER store raw pointers in `GWLP_USERDATA`,
    /// and re-entrant `WM_SIZE` / `WM_CLOSE` -> `DestroyWindow` -> `WM_DESTROY`/`WM_NCDESTROY` do not alias or panic.
    #[test]
    fn preview_window_uses_thread_local_and_leaves_gwlp_userdata_zero() {
        let me = Rc::new(token::process_facts().expect("own token"));
        // SAFETY: hidden test popup created and destroyed cleanly on this thread.
        unsafe {
            let hinst = HINSTANCE(GetModuleHandleW(None).expect("hmod").0);
            let (dlg, canvas, btn_cancel, btn_copy) = create_preview_windows(None, hinst, HFONT::default(), 96, false).expect("create hidden preview");
            let snap = DiagSnapshot { clear_gen: 1, empty: false, text: "line1\nline2\n".encode_utf16().collect() };
            let text_with_crlf = to_crlf_utf16(&snap.text);
            PREVIEW.with(|cell| {
                *cell.borrow_mut() = Some(PreviewState {
                    me,
                    dlg,
                    canvas,
                    btn_cancel,
                    btn_copy,
                    snap,
                    text_with_crlf,
                    mono_font: HFONT::default(),
                    scroll_y: 0,
                    content_h: 0,
                    done: false,
                });
            });

            assert_eq!(GetWindowLongPtrW(dlg, GWLP_USERDATA), 0, "preview dialog GWLP_USERDATA must be 0");
            assert_eq!(GetWindowLongPtrW(canvas, GWLP_USERDATA), 0, "preview canvas GWLP_USERDATA must be 0");

            // Exercise re-entrant layout (`preview_wnd_proc` WM_SIZE -> MoveWindow(canvas) -> canvas_wnd_proc)
            // and re-entrant teardown (`WM_CLOSE` -> `DestroyWindow` -> `WM_DESTROY` / `WM_NCDESTROY`).
            let _ = SendMessageW(dlg, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));
            let _ = SendMessageW(dlg, WM_CLOSE, Some(WPARAM(0)), Some(LPARAM(0)));

            PREVIEW.with(|cell| {
                let g = cell.borrow();
                assert!(g.as_ref().is_some_and(|s| s.done && s.dlg.0.is_null() && s.canvas.0.is_null()));
            });
            PREVIEW.with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }
}
