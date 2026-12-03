//! Native Win32 + Direct2D/DirectWrite + Mica six-page settings window (WIN-W1 §1.4, Item A1).
//!
//! Six pages matching the macOS settings structure (一般、選字、外觀、選字記憶、診斷、關於):
//! left owner-drawn `LISTBOX` navigation rail (`ID_SIDEBAR = 100`, 220 DIP) + right scrollable
//! card-based content pane (`ShanjieSettingsPane`) with Windows 11 Mica backdrop and Light/Dark
//! theme support. Every edit writes directly to HKCU via `reg::write_dword` (anti-symlink),
//! triggering the resident host's debounced hot-reload.
//!
//! Soundness & security invariants (Finding 1):
//! - All window state lives in `thread_local! { RefCell<Option<AppState>> }`, matched strictly by
//!   `HWND` — never stored as a raw pointer in `GWLP_USERDATA` or `SetWindowSubclass` `dwRefData`.
//! - Every `RefCell` borrow is dropped BEFORE any Win32 call that can synchronously dispatch
//!   messages (`CreateWindowExW`, `DestroyWindow`, `MoveWindow`, `SetWindowPos`, `SendMessageW`,
//!   `TaskDialog`, `show_diag_preview`, `ScrollWindowEx`, `SetScrollInfo`, `EnableWindow`,
//!   `SetWindowTextW`, `ShowWindow`, `ShellExecuteW`), so re-entrant callbacks can never alias or panic.

use crate::clear_offline;
use crate::diag_ui;
use crate::guard;
use crate::models::{self, ModelRow};
use crate::pipe::{self, ClearPipeResult};
use crate::reg;
use crate::theme::{
    build_page_layout, palette, px_to_dip, scale, win_paint, ControlKind, PageLayout, PageLayoutInput, DEFAULT_WIN_H_DIP, DEFAULT_WIN_W_DIP, MIN_WIN_H_DIP,
    MIN_WIN_W_DIP, NAV_ITEM_PITCH_DIP, NAV_PANE_W_DIP, NAV_TOP_PAD_DIP, PAGES, PAGE_ICONS,
};
use crate::theme::{
    ID_ABBREVIATION, ID_ABBREVIATION_TRY, ID_ABOUT_AUTO_CHECK, ID_ABOUT_CHECK_NOW, ID_ABOUT_DOWNLOAD, ID_ABOUT_NOTIFY, ID_ABOUT_UPDATE_STATUS, ID_ABOUT_WEBSITE,
    ID_APP_PROFILES_ADD, ID_APP_PROFILES_ADD_MODE, ID_APP_PROFILES_HINT, ID_APP_PROFILES_INPUT, ID_APP_PROFILES_LIST, ID_APP_PROFILES_REFRESH, ID_APP_PROFILES_REMOVE,
    ID_APP_PROFILES_TOGGLE, ID_BROWSER_FIRST, ID_CAND_VERTICAL, ID_CJK_SPACING, ID_DEMOTE_SENSITIVE, ID_DIAG_COPY, ID_DIAG_LOG, ID_ENGLISH, ID_ENGLISH_KEY_ORDER,
    ID_ENGLISH_OVERWRITE, ID_ENGLISH_REV_GUARD, ID_FUZZY_BASE, ID_HALF_PUNCT, ID_HALF_PUNCT_BIT_BASE, ID_HALF_PUNCT_ETEN_NOTE, ID_HALF_PUNCT_RESET, ID_KEY_SCHEME,
    ID_LAYOUT, ID_MEMORY_CLEAR, ID_MEMORY_STATUS, ID_PACK_ACG, ID_PACK_ACG_DATE, ID_PACK_BEAUTY, ID_PACK_IT, ID_PACK_MEME, ID_PACK_QUOTES, ID_PREDICTION, ID_PROFILE_MODE,
    ID_PUNCT_LAYOUT, ID_RERANK, ID_RERANK_LEVEL, ID_SHIFT_SIDE, ID_SHIFT_TOGGLE, ID_SIDEBAR, ID_TONE3_SANDHI,
};
use crate::token::{self, Facts};
use crate::updater::{self, UpdateState, UpdateStatus};
use shanjie_win_proto::settings::{self, Settings, APP_PROFILES_MAX, APP_PROFILE_NAME_MAX, HALF_PUNCT_DEFAULT_MASK, HALF_PUNCT_ITEMS};
use shanjie_win_proto::{ClientConfig, LEARNING_STATUS_CANNOT_SAVE, LEARNING_STATUS_UNAVAILABLE};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io::Read;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, Once};
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontIndirectW, DeleteObject, EndPaint, ExcludeClipRect, FillRect, GetStockObject, GetWindowDC, InvalidateRect, MapWindowPoints, PtInRect, RedrawWindow,
    ReleaseDC, SetBkColor, SetTextColor, BLACK_BRUSH, HBRUSH, HDC, HFONT, HGDIOBJ, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE,
};
use windows::Win32::Security::TOKEN_QUERY;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Controls::{
    BeginBufferedPaint, BufferedPaintInit, BufferedPaintSetAlpha, BufferedPaintUnInit, EndBufferedPaint, GetComboBoxInfo, InitCommonControlsEx, SetScrollInfo, TaskDialog,
    TaskDialogIndirect, BPBF_TOPDOWNDIB, BP_PAINTPARAMS, BST_CHECKED, COMBOBOXINFO, DRAWITEMSTRUCT, EM_SETCUEBANNER, ICC_LINK_CLASS, ICC_STANDARD_CLASSES,
    INITCOMMONCONTROLSEX, MEASUREITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDCBF_OK_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClientRect, GetCursorPos, GetMessageW, GetScrollInfo, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, LoadCursorW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW,
    ScrollWindowEx, SendMessageW, SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX,
    BS_PUSHBUTTON, CBN_SELCHANGE, CBS_AUTOHSCROLL, CBS_DROPDOWN, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_LIMITTEXT, CB_RESETCONTENT, CB_SETCURSEL, CS_HREDRAW,
    CS_VREDRAW, ES_AUTOHSCROLL, GWL_STYLE, HMENU, IDCANCEL, IDC_ARROW, IDYES, LBN_DBLCLK, LBN_SELCHANGE, LBS_HASSTRINGS, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, LBS_OWNERDRAWFIXED,
    LB_ADDSTRING, LB_GETCURSEL, LB_GETTEXT, LB_GETTEXTLEN, LB_ITEMFROMPOINT, LB_RESETCONTENT, LB_SETCURSEL, LB_SETITEMHEIGHT, MINMAXINFO, MSG, NONCLIENTMETRICSW, SB_LINEDOWN,
    SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBTRACK, SB_VERT, SCROLLBAR_COMMAND, SCROLLINFO, SIF_ALL, SIF_POS, SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE,
    SW_INVALIDATE, SW_SCROLLCHILDREN, SW_SHOW, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLEAR,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_CUT, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_ENABLE, WM_ERASEBKGND, WM_GETMINMAXINFO,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MEASUREITEM, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCPAINT, WM_PAINT,
    WM_PASTE, WM_PRINT, WM_PRINTCLIENT, WM_SETFOCUS, WM_SETFONT, WM_SETREDRAW, WM_SETTINGCHANGE, WM_SETTEXT, WM_SIZE, WM_UNDO, WM_VSCROLL, WNDCLASSEXW, WS_BORDER, WS_CHILD,
    WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

/// Runs the ComCtl v6 `TaskDialogIndirect` confirmation (default button = Cancel) and clears learned
/// choice memory ONLY on explicit user confirmation (WIN-W4 §1.2, WIN-W12 S4).
/// Shared by both `shanjie-settings.exe --clear-learning` (standalone) and the Settings GUI button.
pub fn run_clear_learning_dialog(owner: Option<HWND>, me: &token::Facts) -> bool {
    if owner.is_none() {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        // SAFETY: plain ComCtl v6 initialization for standalone `--clear-learning` dialog.
        unsafe {
            let _ = InitCommonControlsEx(&icc);
        }
    }
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: IDYES.0, pszButtonText: w!("清除") },
        TASKDIALOG_BUTTON { nButtonID: IDCANCEL.0, pszButtonText: w!("取消") },
    ];
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner.unwrap_or_default(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: window_title(),
        pszMainInstruction: w!("清除選字記憶？"),
        pszContent: w!("確定要清除所有已學習的選字記憶嗎？此操作無法復原。"),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCANCEL.0,
        ..Default::default()
    };
    let mut button = 0i32;
    // SAFETY: ComCtl v6 `TaskDialogIndirect` with static NUL-terminated strings and live `buttons`;
    // caller holds zero `APP` RefCell borrow (re-entry safe).
    let ok = unsafe { TaskDialogIndirect(&cfg, Some(&mut button), None, None).is_ok() };
    if !(ok && button == IDYES.0) {
        return false;
    }
    let cleared = match pipe::clear_learning_status(me) {
        ClearPipeResult::HostAnswered(v) => v,
        ClearPipeResult::HostNotRunning => clear_offline::clear().unwrap_or(false),
        ClearPipeResult::Failed => false,
    };
    let (heading, body) = if cleared {
        (w!("已清除選字記憶"), w!("本機選字記憶已清除完成。"))
    } else {
        (w!("無法清除選字記憶"), w!("選字記憶清除失敗。可能有其他登入工作階段正在使用，或本機檔案無法存取。"))
    };
    // SAFETY: feedback TaskDialog with static NUL-terminated strings; zero `APP` borrow held.
    unsafe {
        let _ = TaskDialog(owner, None, window_title(), heading, body, TDCBF_OK_BUTTON, PCWSTR::null(), None);
    }
    cleared
}

pub fn window_class_name() -> PCWSTR {
    if cfg!(feature = "release-ids") {
        w!("ShanjieSettingsMain")
    } else {
        w!("ShanjieDevSettingsMain")
    }
}

fn window_title() -> PCWSTR {
    if cfg!(feature = "release-ids") {
        w!("善解輸入法設定")
    } else {
        w!("善解輸入法（開發版）設定")
    }
}

fn product_name() -> &'static str {
    if cfg!(feature = "release-ids") {
        "善解輸入法"
    } else {
        "善解輸入法（開發版）"
    }
}

const WM_APP_UPDATE_DONE: u32 = WM_APP + 10;
const WM_MOUSELEAVE: u32 = 0x02A3;
const BM_SETSTATE: u32 = 0x00F3;
const BM_CLICK: u32 = 0x00F5;
const EM_REPLACESEL: u32 = 0x00C2;
const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
const PRF_NONCLIENT: u32 = 0x0002;
const PRF_CLIENT: u32 = 0x0004;
const PRF_ERASEBKGND: u32 = 0x0008;
const PRF_CHILDREN: u32 = 0x0010;

/// Result handoff from background manual update-check thread to the UI thread (zero raw pointers).
static PENDING_UPDATE_RESULT: Mutex<Option<UpdateState>> = Mutex::new(None);

/// Subclass kind IDs passed as plain integer `dwRefData` (never raw pointers).
const SUBCLASS_KIND_TOGGLE: usize = 1;
const SUBCLASS_KIND_CHECKBOX: usize = 2;
const SUBCLASS_KIND_BTN_SECONDARY: usize = 3;
const SUBCLASS_KIND_BTN_PRIMARY: usize = 4;
const SUBCLASS_KIND_LABEL_PRIMARY: usize = 5;
const SUBCLASS_KIND_LABEL_SECONDARY: usize = 6;
const SUBCLASS_KIND_OPAQUE_COMBO: usize = 7;
const SUBCLASS_KIND_OPAQUE_INPUT: usize = 8;
const SUBCLASS_ID_CTRL: usize = 1;
const SUBCLASS_ID_OPAQUE_GDI: usize = 2;
const SUBCLASS_ID_SIDEBAR: usize = 10;

#[derive(Clone, Copy)]
struct SubclassUi {
    dark: bool,
    mica_active: bool,
    hover_hwnd: isize,
    pressed_hwnd: isize,
    nav_hover_idx: Option<usize>,
}

impl SubclassUi {
    const fn empty() -> Self {
        Self { dark: false, mica_active: false, hover_hwnd: 0, pressed_hwnd: 0, nav_hover_idx: None }
    }
}

thread_local! {
    /// UI-thread hover/press/theme cache for subclassed controls (integer handles only, zero pointers).
    static SUBCLASS_UI: Cell<SubclassUi> = const { Cell::new(SubclassUi::empty()) };
}

struct AppState {
    me: Rc<Facts>,
    hinst: HINSTANCE,
    hwnd: HWND,
    sidebar: HWND,
    pane: HWND,
    font: HFONT,
    dpi: u32,
    dark: bool,
    mica_active: bool,
    page: usize,
    settings: Settings,
    update_state: UpdateState,
    checking_update: bool,
    models: Vec<ModelRow>,
    host_cfg: Option<ClientConfig>,
    diag_empty: bool,
    acg_data_date: Option<String>,
    layout: PageLayout,
    pane_children: Vec<(usize, ControlKind, HWND)>,
    scroll_y: i32,
    content_h: i32,
    input_brush: HBRUSH,
    nav_bg_brush: HBRUSH,
}

thread_local! {
    /// Active settings window state on this UI thread, matched by `HWND` (zero `GWLP_USERDATA` pointers).
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn rc_facts(f: &Facts) -> Rc<Facts> {
    Rc::new(Facts {
        user: f.user.clone(),
        session: f.session,
        integrity: f.integrity,
        app_container: f.app_container.clone(),
        restricted: f.restricted,
        elevated: f.elevated,
    })
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn read_hwnd_text(hwnd: HWND) -> String {
    // SAFETY: live child window text query.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 || len > 1024 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        if got > 0 {
            String::from_utf16_lossy(&buf[..got as usize])
        } else {
            String::new()
        }
    }
}

fn create_ui_font(dpi: u32) -> HFONT {
    let mut ncm = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
    // SAFETY: valid struct sized with cbSize.
    unsafe {
        if SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, Some((&mut ncm as *mut NONCLIENTMETRICSW).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() {
            let mut lf = ncm.lfMessageFont;
            lf.lfHeight = -scale(14, dpi);
            let f = CreateFontIndirectW(&lf);
            if !f.0.is_null() {
                return f;
            }
        }
    }
    HFONT::default()
}

fn register_classes(hinst: HINSTANCE) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain window class registration.
        unsafe {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let (h_icon, h_icon_sm) = win_paint::load_app_icons(hinst);
            let main_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(main_wnd_proc),
                hInstance: hinst,
                hIcon: h_icon,
                hIconSm: h_icon_sm,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: window_class_name(),
                ..Default::default()
            };
            let _ = RegisterClassExW(&main_cls);

            let pane_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(pane_wnd_proc),
                hInstance: hinst,
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszClassName: w!("ShanjieSettingsPane"),
                ..Default::default()
            };
            let _ = RegisterClassExW(&pane_cls);
        }
    });
}

fn memory_status_text(host_cfg: Option<ClientConfig>) -> &'static str {
    match host_cfg {
        Some(c) if c.learning_status_flags & LEARNING_STATUS_UNAVAILABLE != 0 => "選字記憶狀態：尚未啟用持久化（目前僅於本次工作階段暫存）。",
        Some(c) if c.learning_status_flags & LEARNING_STATUS_CANNOT_SAVE != 0 => "選字記憶狀態：上次儲存失敗，請檢查本機存取權限。",
        Some(_) => "選字記憶狀態：運作正常。",
        None => "選字記憶狀態：尚未連線到善解輸入法常駐程序。",
    }
}

// ---- ACG manifest (`<install_dir>\data\packs\acg.json`) bounded reader & ISO-8601 UTC parser ----

const ACG_JSON_MAX_BYTES: usize = 64 * 1024;
const JSON_MAX_DEPTH: usize = 32;

fn exe_path() -> Option<PathBuf> {
    let mut cap = 512usize;
    loop {
        let mut buf = vec![0u16; cap];
        // SAFETY: `buf` holds `cap` UTF-16 code units.
        let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
        if n == 0 {
            return None;
        }
        if n < cap {
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        if cap >= 65536 {
            return None;
        }
        cap *= 2;
    }
}

fn read_acg_data_date() -> Option<String> {
    let exe = exe_path()?;
    let install_dir = exe.parent()?;
    read_acg_data_date_from_path(&install_dir.join("data").join("packs").join("acg.json"))
}

fn read_acg_data_date_from_path(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > ACG_JSON_MAX_BYTES as u64 {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(ACG_JSON_MAX_BYTES));
    let mut limited = file.take((ACG_JSON_MAX_BYTES + 1) as u64);
    limited.read_to_end(&mut buf).ok()?;
    if buf.len() > ACG_JSON_MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    parse_acg_data_date_from_json(text)
}

/// Parses strict ISO-8601 UTC `YYYY-MM-DDTHH:MM:SSZ` and returns `YYYY-MM-DD`.
fn parse_iso8601_utc_date(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let d2 = |i: usize| -> Option<u32> {
        let a = b[i].checked_sub(b'0')?;
        let c = b[i + 1].checked_sub(b'0')?;
        (a < 10 && c < 10).then_some(u32::from(a) * 10 + u32::from(c))
    };
    let year = d2(0)? * 100 + d2(2)?;
    let month = d2(5)?;
    let day = d2(8)?;
    let hour = d2(11)?;
    let minute = d2(14)?;
    let second = d2(17)?;

    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if day == 0 || day > max_day {
        return None;
    }
    Some(s[..10].to_string())
}

struct JsonScan<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonScan<'a> {
    fn new(s: &'a str) -> Self {
        Self { s, b: s.as_bytes(), i: 0 }
    }

    fn skip_ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.b.get(self.i).copied()
    }

    fn expect(&mut self, ch: u8) -> Option<()> {
        self.skip_ws();
        if self.b.get(self.i).copied() == Some(ch) {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }

    fn hex4(&mut self) -> Option<u16> {
        let slice = self.b.get(self.i..self.i + 4)?;
        let mut val = 0u16;
        for &c in slice {
            let d = match c {
                b'0'..=b'9' => u16::from(c - b'0'),
                b'a'..=b'f' => u16::from(c - b'a' + 10),
                b'A'..=b'F' => u16::from(c - b'A' + 10),
                _ => return None,
            };
            val = (val << 4) | d;
        }
        self.i += 4;
        Some(val)
    }

    fn parse_string_opt(&mut self, collect: bool) -> Option<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = *self.b.get(self.i)?;
            if byte == b'"' {
                self.i += 1;
                return Some(out);
            }
            if byte < 0x20 {
                return None;
            }
            if byte == b'\\' {
                self.i += 1;
                let esc = *self.b.get(self.i)?;
                self.i += 1;
                let ch = match esc {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{0008}',
                    b'f' => '\u{000C}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        let u1 = self.hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1) {
                            if self.b.get(self.i..self.i + 2) != Some(b"\\u") {
                                return None;
                            }
                            self.i += 2;
                            let u2 = self.hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&u2) {
                                return None;
                            }
                            let cp = 0x10000 + ((u32::from(u1) - 0xD800) << 10) + (u32::from(u2) - 0xDC00);
                            char::from_u32(cp)?
                        } else if (0xDC00..=0xDFFF).contains(&u1) {
                            return None;
                        } else {
                            char::from_u32(u32::from(u1))?
                        }
                    }
                    _ => return None,
                };
                if collect {
                    out.push(ch);
                }
            } else if byte < 0x80 {
                self.i += 1;
                if collect {
                    out.push(char::from(byte));
                }
            } else {
                let ch = self.s[self.i..].chars().next()?;
                self.i += ch.len_utf8();
                if collect {
                    out.push(ch);
                }
            }
        }
    }

    fn skip_number(&mut self) -> Option<()> {
        if self.b.get(self.i).copied() == Some(b'-') {
            self.i += 1;
        }
        match *self.b.get(self.i)? {
            b'0' => {
                self.i += 1;
            }
            b'1'..=b'9' => {
                self.i += 1;
                while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return None,
        }
        if self.b.get(self.i).copied() == Some(b'.') {
            self.i += 1;
            if !matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        Some(())
    }

    fn skip_value(&mut self, depth: usize) -> Option<()> {
        if depth > JSON_MAX_DEPTH {
            return None;
        }
        match self.peek()? {
            b'"' => {
                self.parse_string_opt(false)?;
                Some(())
            }
            b'{' => {
                self.i += 1;
                if self.peek()? == b'}' {
                    self.i += 1;
                    return Some(());
                }
                loop {
                    self.parse_string_opt(false)?;
                    self.expect(b':')?;
                    self.skip_value(depth + 1)?;
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                if self.peek()? == b']' {
                    self.i += 1;
                    return Some(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(())
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(())
            }
            b'n' if self.b[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(())
            }
            b'-' | b'0'..=b'9' => self.skip_number(),
            _ => None,
        }
    }
}

fn parse_acg_data_date_from_json(text: &str) -> Option<String> {
    if text.len() > ACG_JSON_MAX_BYTES {
        return None;
    }
    let mut scan = JsonScan::new(text);
    scan.expect(b'{')?;
    let mut found: Option<Option<String>> = None;
    if scan.peek()? == b'}' {
        scan.i += 1;
    } else {
        loop {
            let key = scan.parse_string_opt(true)?;
            scan.expect(b':')?;
            if key == "latest_source_revision" {
                let date = if scan.peek()? == b'"' {
                    let val = scan.parse_string_opt(true)?;
                    parse_iso8601_utc_date(&val)
                } else {
                    scan.skip_value(1)?;
                    None
                };
                found = Some(date);
            } else {
                scan.skip_value(1)?;
            }
            match scan.peek()? {
                b',' => scan.i += 1,
                b'}' => {
                    scan.i += 1;
                    break;
                }
                _ => return None,
            }
        }
    }
    scan.skip_ws();
    if scan.i != scan.b.len() {
        return None;
    }
    found.flatten()
}

fn update_status_text(st: &UpdateState, checking: bool) -> String {
    if checking {
        return "更新狀態：正在檢查更新…".to_owned();
    }
    match st.status {
        UpdateStatus::Never => "更新狀態：尚未檢查更新。".to_owned(),
        UpdateStatus::UpToDate => "更新狀態：目前已是最新版本。".to_owned(),
        UpdateStatus::Available => match st.available_version {
            Some((ma, mi, pa)) => format!("更新狀態：有新版本可用（{ma}.{mi}.{pa}）。"),
            None => "更新狀態：尚未檢查更新。".to_owned(),
        },
        UpdateStatus::Error => "更新狀態：檢查更新失敗，請稍後再試。".to_owned(),
    }
}

fn download_button_text(st: &UpdateState) -> Option<String> {
    if st.status == UpdateStatus::Available {
        st.available_version.map(|(ma, mi, pa)| format!("前往下載 {ma}.{mi}.{pa}"))
    } else {
        None
    }
}

/// Whether the 3-level semantic rerank strength control is enabled (WIN-W5 §1.4):
/// requires `DemoteSensitive`, `Rerank`, and a loaded small model reporting both conservative (bit0)
/// and aggressive (bit2) levels in `ClientConfig.rerank_levels_mask` (`(mask & 0b101) == 0b101`).
fn rerank_level_control_enabled(demote_sensitive: bool, rerank: bool, host_cfg: Option<ClientConfig>) -> bool {
    demote_sensitive && rerank && host_cfg.is_some_and(|c| (c.rerank_levels_mask & 0b101) == 0b101)
}

/// Validates and inserts/updates an `AppProfiles` entry while enforcing the 256-entry cap and
/// ASCII `[A-Za-z0-9._-]` basename constraint (WIN-W5 §1.4, F9).
fn validate_and_upsert_app_profile(map: &mut BTreeMap<String, u8>, raw: &str, mode: u8) -> Result<String, &'static str> {
    let Some(clean) = settings::sanitize_app_profile_name(raw.trim()) else {
        return Err("請輸入合法檔名（例如 notepad.exe，僅限英數與 . _ -）。");
    };
    if !map.contains_key(&clean) && map.len() >= APP_PROFILES_MAX {
        return Err("已達上限（256 筆），請先移除既有項目。");
    }
    map.insert(clean.clone(), mode.min(1));
    Ok(clean)
}

struct EnumRunningCtx<'a> {
    me: &'a Facts,
    own_pid: u32,
    names: BTreeSet<String>,
    path_buf: Vec<u16>,
}

unsafe extern "system" fn enum_running_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    guard::run(TRUE, || {
        if lparam.0 == 0 {
            return TRUE;
        }
        // SAFETY: pointer to stack-local `EnumRunningCtx` alive for the entire synchronous `EnumWindows` call.
        let ctx = unsafe { &mut *(lparam.0 as *mut EnumRunningCtx<'_>) };
        if ctx.names.len() >= APP_PROFILES_MAX {
            return TRUE;
        }
        // SAFETY: plain read-only window visibility / PID query; never sends messages to other windows.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return TRUE;
            }
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == ctx.own_pid {
                return TRUE;
            }
            let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return TRUE;
            };
            let mut tok = HANDLE::default();
            let same_user = if OpenProcessToken(proc_h, TOKEN_QUERY, &mut tok).is_ok() {
                let ok = token::facts(tok).is_some_and(|f| f.user == ctx.me.user && f.session == ctx.me.session);
                let _ = CloseHandle(tok);
                ok
            } else {
                false
            };
            if same_user {
                let mut len = ctx.path_buf.len() as u32;
                if QueryFullProcessImageNameW(proc_h, PROCESS_NAME_WIN32, PWSTR(ctx.path_buf.as_mut_ptr()), &mut len).is_ok() && len > 0 {
                    let slice = &ctx.path_buf[..(len as usize).min(ctx.path_buf.len())];
                    let start = slice.iter().rposition(|&u| u == u16::from(b'\\') || u == u16::from(b'/')).map_or(0, |i| i + 1);
                    if let Ok(base) = String::from_utf16(&slice[start..]) {
                        if let Some(clean) = settings::sanitize_app_profile_name(&base) {
                            if clean != "shanjie-settings.exe" && clean != "shanjie-host.exe" {
                                ctx.names.insert(clean);
                            }
                        }
                    }
                }
            }
            let _ = CloseHandle(proc_h);
        }
        TRUE
    })
}

/// Enumerates sorted lowercase exe basenames of visible top-level windows belonging to the same user & session
/// without using `IFileOpenDialog` or sending messages to other windows (WIN-W5 §1.4).
fn enumerate_same_user_running_apps(me: &Facts) -> Vec<String> {
    // SAFETY: plain query.
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut ctx = EnumRunningCtx { me, own_pid, names: BTreeSet::new(), path_buf: vec![0u16; 32_768] };
    // SAFETY: synchronous `EnumWindows` with stack-local `ctx`; zero `APP` borrow held.
    unsafe {
        let _ = EnumWindows(Some(enum_running_proc), LPARAM((&mut ctx as *mut EnumRunningCtx<'_>) as isize));
    }
    ctx.names.into_iter().collect()
}

// ---- Subclass procs (zero raw pointers in `dwRefData`; all state via Win32 messages & `SUBCLASS_UI`) ----

fn button_def_suppressed(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: live child BUTTON window; suppress classic GetDC painting while visible without altering WS_VISIBLE on hidden controls.
    unsafe {
        let was_visible = (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0) != 0;
        if was_visible {
            let _ = DefSubclassProc(hwnd, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }
        let res = DefSubclassProc(hwnd, msg, wparam, lparam);
        if IsWindow(Some(hwnd)).as_bool() {
            if was_visible {
                let _ = DefSubclassProc(hwnd, WM_SETREDRAW, WPARAM(1), LPARAM(0));
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        res
    }
}

unsafe extern "system" fn ctrl_subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, uid: usize, ref_data: usize) -> LRESULT {
    guard::run(LRESULT(0), || {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let ui = SUBCLASS_UI.with(Cell::get);
                let h_id = hwnd.0 as isize;
                let hovered = ui.hover_hwnd == h_id;
                let pressed = ui.pressed_hwnd == h_id && hovered;
                // SAFETY: live child control queries during WM_PAINT.
                let (enabled, focused, checked) = unsafe {
                    let en = IsWindowEnabled(hwnd).as_bool();
                    let foc = GetFocus() == hwnd;
                    let chk = SendMessageW(hwnd, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 as u32 == BST_CHECKED.0;
                    (en, foc, chk)
                };
                let mut ps = PAINTSTRUCT::default();
                let mut rc = RECT::default();
                // SAFETY: standard BeginPaint/EndPaint pair.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let _ = GetClientRect(hwnd, &mut rc);
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    match ref_data {
                        SUBCLASS_KIND_TOGGLE => win_paint::draw_toggle_switch(hdc, rc, dpi, ui.dark, checked, enabled, hovered, pressed, focused),
                        SUBCLASS_KIND_CHECKBOX => {
                            let label = read_hwnd_text(hwnd);
                            win_paint::draw_checkbox(hdc, rc, dpi, ui.dark, &label, checked, enabled, hovered, pressed, focused);
                        }
                        SUBCLASS_KIND_BTN_SECONDARY | SUBCLASS_KIND_BTN_PRIMARY => {
                            let label = read_hwnd_text(hwnd);
                            win_paint::draw_push_button(hdc, rc, dpi, ui.dark, &label, ref_data == SUBCLASS_KIND_BTN_PRIMARY, enabled, hovered, pressed, focused);
                        }
                        SUBCLASS_KIND_LABEL_PRIMARY | SUBCLASS_KIND_LABEL_SECONDARY => {
                            let label = read_hwnd_text(hwnd);
                            win_paint::draw_dynamic_label(hdc, rc, dpi, ui.dark, &label, ref_data == SUBCLASS_KIND_LABEL_PRIMARY);
                        }
                        _ => {}
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let h = hwnd.0 as isize;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = RECT::default();
                // SAFETY: live child window hit test (handles captured mouse leaving rect while pressed).
                let inside = unsafe { GetClientRect(hwnd, &mut rc).is_ok() && PtInRect(&rc, POINT { x, y }).as_bool() };
                let target_hover = if inside { h } else { 0 };
                let (changed, is_pressed) = SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    let was = u.hover_hwnd == h;
                    let now = target_hover == h;
                    let pr = u.pressed_hwnd == h;
                    if was != now {
                        u.hover_hwnd = target_hover;
                        c.set(u);
                        (true, pr)
                    } else {
                        (false, pr)
                    }
                });
                if changed && inside {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: live child window.
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                if is_pressed {
                    return button_def_suppressed(hwnd, msg, wparam, lparam);
                }
                if changed {
                    // SAFETY: live child window.
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            WM_MOUSELEAVE => {
                let h = hwnd.0 as isize;
                let changed = SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    if u.hover_hwnd == h {
                        u.hover_hwnd = 0;
                        c.set(u);
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    // SAFETY: live child window.
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let h = hwnd.0 as isize;
                SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    u.pressed_hwnd = h;
                    u.hover_hwnd = h;
                    c.set(u);
                });
                return button_def_suppressed(hwnd, WM_LBUTTONDOWN, wparam, lparam);
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                let h = hwnd.0 as isize;
                SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    if u.pressed_hwnd == h {
                        u.pressed_hwnd = 0;
                        c.set(u);
                    }
                });
                // Do NOT wrap in WM_SETREDRAW(0): `Button_WndProc` may synchronously dispatch `BN_CLICKED`
                // into modal dialogs (`TaskDialogIndirect`, `show_diag_preview`) or close the window.
                // Internal `BM_SETSTATE`/`BM_SETCHECK` calls are already suppressed by `button_def_suppressed`.
                // SAFETY: live child button window.
                unsafe {
                    let res = DefSubclassProc(hwnd, msg, wparam, lparam);
                    if IsWindow(Some(hwnd)).as_bool() {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return res;
                }
            }
            WM_KEYUP => {
                // Do NOT wrap in WM_SETREDRAW(0): Spacebar release dispatches `BN_CLICKED` synchronously.
                // SAFETY: live child button window.
                unsafe {
                    let res = DefSubclassProc(hwnd, msg, wparam, lparam);
                    if IsWindow(Some(hwnd)).as_bool() {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return res;
                }
            }
            BM_CLICK => {
                // Do NOT wrap in WM_SETREDRAW(0): synthetic `BM_CLICK` dispatches `BN_CLICKED` synchronously.
                // SAFETY: live child button window.
                unsafe {
                    let res = DefSubclassProc(hwnd, msg, wparam, lparam);
                    if IsWindow(Some(hwnd)).as_bool() {
                        let h = hwnd.0 as isize;
                        let mut pt = POINT::default();
                        let mut rc = RECT::default();
                        let cursor_inside = GetCursorPos(&mut pt).is_ok()
                            && MapWindowPoints(None, Some(hwnd), std::slice::from_mut(&mut pt)) != 0
                            && GetClientRect(hwnd, &mut rc).is_ok()
                            && PtInRect(&rc, pt).as_bool();
                        if !cursor_inside {
                            SUBCLASS_UI.with(|c| {
                                let mut u = c.get();
                                if u.hover_hwnd == h {
                                    u.hover_hwnd = 0;
                                    c.set(u);
                                }
                            });
                        }
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return res;
                }
            }
            BM_SETCHECK | BM_SETSTATE | WM_ENABLE | WM_SETFOCUS | WM_KILLFOCUS | WM_KEYDOWN | WM_SETTEXT => {
                return button_def_suppressed(hwnd, msg, wparam, lparam);
            }
            WM_NCDESTROY => {
                let h = hwnd.0 as isize;
                SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    if u.hover_hwnd == h {
                        u.hover_hwnd = 0;
                    }
                    if u.pressed_hwnd == h {
                        u.pressed_hwnd = 0;
                    }
                    c.set(u);
                });
                // SAFETY: detach subclass cleanly before DefSubclassProc teardown.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(ctrl_subclass_proc), uid);
                    return DefSubclassProc(hwnd, msg, wparam, lparam);
                }
            }
            _ => {}
        }
        // SAFETY: pass unhandled messages down the subclass chain.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    })
}

unsafe extern "system" fn opaque_gdi_subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, uid: usize, ref_data: usize) -> LRESULT {
    guard::run(LRESULT(0), || {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let ui = SUBCLASS_UI.with(Cell::get);
                let pal = palette(ui.dark);
                let mut ps = PAINTSTRUCT::default();
                let mut rc = RECT::default();
                // SAFETY: buffered 32-bpp top-down DIB paint forces alpha=255 so Mica never punches holes through GDI controls.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if GetClientRect(hwnd, &mut rc).is_ok() && rc.right > rc.left && rc.bottom > rc.top {
                        let mut buf_dc = HDC::default();
                        let bp = BP_PAINTPARAMS { cbSize: std::mem::size_of::<BP_PAINTPARAMS>() as u32, ..Default::default() };
                        let hbp = BeginBufferedPaint(hdc, &rc, BPBF_TOPDOWNDIB, Some(&bp), &mut buf_dc);
                        if hbp != 0 && !buf_dc.is_invalid() {
                            let bg_rgb = if ref_data == SUBCLASS_KIND_OPAQUE_COMBO { pal.btn_bg } else { pal.input_bg };
                            let bg = win_paint::solid_brush(bg_rgb);
                            if !bg.0.is_null() {
                                FillRect(buf_dc, &rc, bg);
                                let _ = DeleteObject(HGDIOBJ(bg.0));
                            }
                            let _ = DefSubclassProc(
                                hwnd,
                                WM_PRINTCLIENT,
                                WPARAM(buf_dc.0 as usize),
                                LPARAM((PRF_CLIENT | PRF_ERASEBKGND | PRF_CHILDREN) as isize),
                            );
                            let _ = BufferedPaintSetAlpha(hbp, None, 255);
                            let _ = EndBufferedPaint(hbp, true);
                        } else {
                            let _ = DefSubclassProc(hwnd, WM_PAINT, WPARAM(hdc.0 as usize), LPARAM(0));
                        }
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            WM_NCPAINT if ref_data == SUBCLASS_KIND_OPAQUE_INPUT => {
                let ui = SUBCLASS_UI.with(Cell::get);
                let pal = palette(ui.dark);
                let mut wrc = RECT::default();
                let mut crc = RECT::default();
                // SAFETY: buffered non-client paint for WS_BORDER / LISTBOX scrollbars with alpha=255.
                unsafe {
                    if GetWindowRect(hwnd, &mut wrc).is_ok() && GetClientRect(hwnd, &mut crc).is_ok() {
                        let w = wrc.right - wrc.left;
                        let h = wrc.bottom - wrc.top;
                        if w > 0 && h > 0 {
                            let hdc_win = GetWindowDC(Some(hwnd));
                            if !hdc_win.is_invalid() {
                                let mut pt = POINT { x: 0, y: 0 };
                                let _ = MapWindowPoints(Some(hwnd), None, std::slice::from_mut(&mut pt));
                                let cl_l = pt.x - wrc.left;
                                let cl_t = pt.y - wrc.top;
                                let cl_r = cl_l + (crc.right - crc.left);
                                let cl_b = cl_t + (crc.bottom - crc.top);
                                let _ = ExcludeClipRect(hdc_win, cl_l, cl_t, cl_r, cl_b);
                                let full_rc = RECT { left: 0, top: 0, right: w, bottom: h };
                                let mut buf_dc = HDC::default();
                                let bp = BP_PAINTPARAMS { cbSize: std::mem::size_of::<BP_PAINTPARAMS>() as u32, ..Default::default() };
                                let hbp = BeginBufferedPaint(hdc_win, &full_rc, BPBF_TOPDOWNDIB, Some(&bp), &mut buf_dc);
                                let painted = hbp != 0 && !buf_dc.is_invalid();
                                if painted {
                                    let border = win_paint::solid_brush(pal.card_border);
                                    if !border.0.is_null() {
                                        FillRect(buf_dc, &full_rc, border);
                                        let _ = DeleteObject(HGDIOBJ(border.0));
                                    }
                                    let _ = DefSubclassProc(hwnd, WM_PRINT, WPARAM(buf_dc.0 as usize), LPARAM(PRF_NONCLIENT as isize));
                                    let _ = BufferedPaintSetAlpha(hbp, None, 255);
                                    let _ = EndBufferedPaint(hbp, true);
                                }
                                let _ = ReleaseDC(Some(hwnd), hdc_win);
                                if painted {
                                    return LRESULT(0);
                                }
                            }
                        }
                    }
                }
            }
            WM_CHAR
            | WM_KEYDOWN
            | WM_KEYUP
            | WM_PASTE
            | WM_CUT
            | WM_CLEAR
            | WM_UNDO
            | WM_SETTEXT
            | EM_REPLACESEL
            | WM_IME_ENDCOMPOSITION
            | WM_ENABLE
            | WM_SETFOCUS
            | WM_KILLFOCUS
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | CB_SETCURSEL
            | LB_SETCURSEL
            | LB_ADDSTRING
            | LB_RESETCONTENT => {
                // SAFETY: forward first so control state updates, then trigger buffered WM_PAINT so direct-GetDC pixels get alpha=255.
                let res = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return res;
            }
            WM_NCDESTROY => {
                // SAFETY: detach subclass cleanly.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(opaque_gdi_subclass_proc), uid);
                    return DefSubclassProc(hwnd, msg, wparam, lparam);
                }
            }
            _ => {}
        }
        // SAFETY: pass unhandled messages down the subclass chain.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    })
}

fn attach_opaque_gdi_subclass(hwnd: HWND, ref_data: usize) {
    if !hwnd.0.is_null() {
        // SAFETY: `ref_data` is an integer constant (`SUBCLASS_KIND_OPAQUE_*`), never a pointer.
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(opaque_gdi_subclass_proc), SUBCLASS_ID_OPAQUE_GDI, ref_data);
        }
    }
}

unsafe extern "system" fn sidebar_subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, uid: usize, _ref_data: usize) -> LRESULT {
    guard::run(LRESULT(0), || {
        match msg {
            WM_ERASEBKGND => {
                let hdc = HDC(wparam.0 as *mut c_void);
                let mut rc = RECT::default();
                // SAFETY: live listbox client area; paint only the empty area below the 6 nav items so items never flicker.
                unsafe {
                    if GetClientRect(hwnd, &mut rc).is_ok() {
                        let dpi = GetDpiForWindow(hwnd).max(96);
                        let list_bottom = (PAGES.len() as i32 * scale(NAV_ITEM_PITCH_DIP, dpi)).min(rc.bottom);
                        let empty_h = rc.bottom - list_bottom;
                        if empty_h > 0 {
                            let ui = SUBCLASS_UI.with(Cell::get);
                            let clear = (!ui.mica_active).then_some(palette(ui.dark).window_fallback);
                            win_paint::paint_d2d(hdc, 0, list_bottom, rc.right - rc.left, empty_h, dpi, clear, |_, _, _| {});
                        }
                    }
                }
                return LRESULT(1);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // SAFETY: live listbox hit test.
                let hit = unsafe { SendMessageW(hwnd, LB_ITEMFROMPOINT, Some(WPARAM(0)), Some(LPARAM((((y & 0xFFFF) << 16) | (x & 0xFFFF)) as isize))).0 };
                let idx = if (hit & 0xFFFF_0000) == 0 {
                    let i = (hit & 0xFFFF) as usize;
                    (i < PAGES.len()).then_some(i)
                } else {
                    None
                };
                let changed = SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    if u.nav_hover_idx != idx {
                        u.nav_hover_idx = idx;
                        c.set(u);
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: live listbox.
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            WM_MOUSELEAVE => {
                let changed = SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    if u.nav_hover_idx.is_some() {
                        u.nav_hover_idx = None;
                        c.set(u);
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    // SAFETY: live listbox.
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            WM_NCDESTROY => {
                SUBCLASS_UI.with(|c| {
                    let mut u = c.get();
                    u.nav_hover_idx = None;
                    c.set(u);
                });
                // SAFETY: detach subclass cleanly.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(sidebar_subclass_proc), uid);
                    return DefSubclassProc(hwnd, msg, wparam, lparam);
                }
            }
            _ => {}
        }
        // SAFETY: pass unhandled messages down the subclass chain.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    })
}

fn attach_ctrl_subclass(hwnd: HWND, ref_data: usize) {
    if !hwnd.0.is_null() {
        // SAFETY: `ref_data` is an integer constant (`SUBCLASS_KIND_*`), never a pointer.
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(ctrl_subclass_proc), SUBCLASS_ID_CTRL, ref_data);
        }
    }
}

// ---- Pure child-control builders (called with ZERO `APP` borrow held) ----

struct PaneBuilder {
    pane: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    dark: bool,
    children: Vec<(usize, ControlKind, HWND)>,
}

impl PaneBuilder {
    fn add_dynamic_label(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize, primary: bool) {
        let wt = wide_nul(text);
        // SAFETY: child STATIC control owned by `self.pane`; zero `APP` borrow held.
        let h = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                PCWSTR(wt.as_ptr()),
                WS_CHILD | WS_VISIBLE,
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !h.0.is_null() {
            // SAFETY: live control and font.
            unsafe {
                let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
            attach_ctrl_subclass(h, if primary { SUBCLASS_KIND_LABEL_PRIMARY } else { SUBCLASS_KIND_LABEL_SECONDARY });
            self.children.push((id, ControlKind::DynamicLabel, h));
        }
    }

    fn add_checkbox_or_toggle(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize, checked: bool, is_toggle: bool) {
        // Win32 BUTTON controls interpret single `&` as an accelerator mnemonic prefix, erasing it
        // (e.g. `&（Shift+7）` renders as `_（Shift+7）`). Double `&` so literal ampersands render.
        let escaped = text.replace('&', "&&");
        let wt = wide_nul(&escaped);
        // SAFETY: child BS_AUTOCHECKBOX control; zero `APP` borrow held.
        let h = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR(wt.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !h.0.is_null() {
            // SAFETY: live checkbox control.
            unsafe {
                let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                let _ = SendMessageW(h, BM_SETCHECK, Some(WPARAM(if checked { BST_CHECKED.0 as usize } else { 0 })), Some(LPARAM(0)));
            }
            let (kind, ref_data) = if is_toggle {
                (ControlKind::ToggleSwitch, SUBCLASS_KIND_TOGGLE)
            } else {
                (ControlKind::Checkbox, SUBCLASS_KIND_CHECKBOX)
            };
            attach_ctrl_subclass(h, ref_data);
            self.children.push((id, kind, h));
        }
    }

    fn add_button(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize, primary: bool) {
        let wt = wide_nul(text);
        // SAFETY: child push button control; zero `APP` borrow held.
        let h = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR(wt.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !h.0.is_null() {
            // SAFETY: live button control.
            unsafe {
                let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
            let (kind, ref_data) = if primary {
                (ControlKind::PrimaryButton, SUBCLASS_KIND_BTN_PRIMARY)
            } else {
                (ControlKind::SecondaryButton, SUBCLASS_KIND_BTN_SECONDARY)
            };
            attach_ctrl_subclass(h, ref_data);
            self.children.push((id, kind, h));
        }
    }

    fn add_combo(&mut self, items: &[&str], selected: usize, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) {
        // SAFETY: child dropdown-list COMBOBOX control; zero `APP` borrow held.
        let h = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("COMBOBOX"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !h.0.is_null() {
            // SAFETY: live combobox; strings are NUL-terminated for each SendMessageW call.
            unsafe {
                let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                win_paint::apply_control_theme(h, self.dark, true);
                for item in items {
                    let w = wide_nul(item);
                    let _ = SendMessageW(h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
                }
                let _ = SendMessageW(h, CB_SETCURSEL, Some(WPARAM(selected.min(items.len().saturating_sub(1)))), Some(LPARAM(0)));
            }
            attach_opaque_gdi_subclass(h, SUBCLASS_KIND_OPAQUE_COMBO);
            self.children.push((id, ControlKind::ComboBox, h));
        }
    }

    fn add_edit(&mut self, cue: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) {
        // SAFETY: child EDIT control owned by `self.pane`; zero `APP` borrow held.
        let h = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !h.0.is_null() {
            let wc = wide_nul(cue);
            // SAFETY: live EDIT control, font, and NUL-terminated cue banner string.
            unsafe {
                let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                win_paint::apply_control_theme(h, self.dark, false);
                let _ = SendMessageW(h, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(wc.as_ptr() as isize)));
            }
            attach_opaque_gdi_subclass(h, SUBCLASS_KIND_OPAQUE_INPUT);
            self.children.push((id, ControlKind::EditBox, h));
        }
    }

    fn add_editable_combo(&mut self, items: &[String], x: i32, y: i32, w_px: i32, h_px: i32, id: usize) {
        // SAFETY: child editable COMBOBOX control; zero `APP` borrow held.
        let h = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("COMBOBOX"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE((CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32),
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !h.0.is_null() {
            // SAFETY: live combobox; strings are NUL-terminated for each SendMessageW call.
            unsafe {
                let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                win_paint::apply_control_theme(h, self.dark, true);
                let _ = SendMessageW(h, CB_LIMITTEXT, Some(WPARAM(APP_PROFILE_NAME_MAX)), Some(LPARAM(0)));
                for item in items {
                    let w = wide_nul(item);
                    let _ = SendMessageW(h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
                }
                let mut cbi = COMBOBOXINFO { cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32, ..Default::default() };
                if GetComboBoxInfo(h, &mut cbi).is_ok() && !cbi.hwndItem.0.is_null() {
                    win_paint::apply_control_theme(cbi.hwndItem, self.dark, false);
                    attach_opaque_gdi_subclass(cbi.hwndItem, SUBCLASS_KIND_OPAQUE_INPUT);
                }
            }
            attach_opaque_gdi_subclass(h, SUBCLASS_KIND_OPAQUE_COMBO);
            self.children.push((id, ControlKind::EditableComboBox, h));
        }
    }

    fn add_listbox(&mut self, entries: &BTreeMap<String, u8>, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) {
        // SAFETY: child listbox for per-app profiles; zero `APP` borrow held.
        let lb = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("LISTBOX"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
                x,
                y,
                w_px,
                h_px,
                Some(self.pane),
                Some(HMENU(id as *mut c_void)),
                Some(self.hinst),
                None,
            )
            .unwrap_or_default()
        };
        if !lb.0.is_null() {
            // SAFETY: live listbox.
            unsafe {
                let _ = SendMessageW(lb, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                win_paint::apply_control_theme(lb, self.dark, false);
                for (app, mode) in entries {
                    let tag = if *mode == 0 { "聊天" } else { "書面" };
                    let line = wide_nul(&format!("{app}\t({tag})"));
                    let _ = SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(line.as_ptr() as isize)));
                }
            }
            attach_opaque_gdi_subclass(lb, SUBCLASS_KIND_OPAQUE_INPUT);
            self.children.push((id, ControlKind::ListBox, lb));
        }
    }
}

// ---- Borrow-safe UI operations (every Win32 call executes AFTER dropping `APP` borrow) ----

fn find_ctrl(id: usize) -> Option<HWND> {
    APP.with(|cell| cell.borrow().as_ref()?.pane_children.iter().find(|(cid, _, _)| *cid == id).map(|(_, _, h)| *h))
}

fn is_checked(id: usize) -> bool {
    find_ctrl(id).is_some_and(|h| {
        // SAFETY: live checkbox control; zero `APP` borrow held.
        unsafe { SendMessageW(h, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 as u32 == BST_CHECKED.0 }
    })
}

fn combo_sel(id: usize) -> Option<usize> {
    let h = find_ctrl(id)?;
    // SAFETY: live combobox control; zero `APP` borrow held.
    let r = unsafe { SendMessageW(h, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 };
    usize::try_from(r).ok()
}

fn update_dynamic_controls() {
    let plan = APP.with(|cell| {
        let g = cell.borrow();
        let st = g.as_ref()?;
        let s = &st.settings;
        let mut enables: Vec<(HWND, bool)> = Vec::new();
        let mut push = |id: usize, on: bool| {
            if let Some((_, _, h)) = st.pane_children.iter().find(|(cid, _, _)| *cid == id) {
                enables.push((*h, on));
            }
        };
        // Page 0: General
        push(ID_HALF_PUNCT_RESET, s.half_punct);
        for (idx, (bit, _)) in HALF_PUNCT_ITEMS.iter().enumerate() {
            let eten_blocked = s.layout == 1 && (*bit == 22 || *bit == 26);
            push(ID_HALF_PUNCT_BIT_BASE + idx, s.half_punct && !eten_blocked);
        }
        let eten_note = st.pane_children.iter().find(|(cid, _, _)| *cid == ID_HALF_PUNCT_ETEN_NOTE).map(|(_, _, h)| (*h, s.layout == 1));
        push(ID_APP_PROFILES_TOGGLE, !s.app_profiles.is_empty());
        push(ID_APP_PROFILES_REMOVE, !s.app_profiles.is_empty());
        // Page 1: Candidates
        push(ID_BROWSER_FIRST, s.prediction);
        push(ID_ABBREVIATION, s.prediction);
        let std_layout = s.layout == 0;
        push(ID_ENGLISH, std_layout);
        push(ID_ENGLISH_KEY_ORDER, std_layout && s.english);
        push(ID_ENGLISH_REV_GUARD, std_layout && s.english && s.english_key_order);
        push(ID_ENGLISH_OVERWRITE, std_layout && s.english);
        push(ID_SHIFT_SIDE, s.shift_toggle);
        push(ID_RERANK, s.demote_sensitive);
        push(ID_RERANK_LEVEL, rerank_level_control_enabled(s.demote_sensitive, s.rerank, st.host_cfg));
        push(ID_FUZZY_BASE + 4, std_layout);
        // Page 3: Memory
        let mem_label = st.pane_children.iter().find(|(cid, _, _)| *cid == ID_MEMORY_STATUS).map(|(_, _, h)| (*h, memory_status_text(st.host_cfg)));
        // Page 4: Diagnostics
        push(ID_DIAG_COPY, s.diag_log && !st.diag_empty);
        // Page 5: About / Updates
        push(ID_ABOUT_NOTIFY, st.update_state.auto_check);
        push(ID_ABOUT_CHECK_NOW, !st.checking_update);
        let upd_label = st
            .pane_children
            .iter()
            .find(|(cid, _, _)| *cid == ID_ABOUT_UPDATE_STATUS)
            .map(|(_, _, h)| (*h, update_status_text(&st.update_state, st.checking_update)));
        let dl_btn = st
            .pane_children
            .iter()
            .find(|(cid, _, _)| *cid == ID_ABOUT_DOWNLOAD)
            .map(|(_, _, h)| (*h, download_button_text(&st.update_state)));
        Some((enables, mem_label, eten_note, upd_label, dl_btn))
    });
    let Some((enables, mem_label, eten_note, upd_label, dl_btn)) = plan else { return };
    // SAFETY: live child controls; zero `APP` borrow held.
    unsafe {
        for (h, on) in enables {
            let _ = EnableWindow(h, on);
        }
        if let Some((h, show)) = eten_note {
            let _ = ShowWindow(h, if show { SW_SHOW } else { SW_HIDE });
        }
        if let Some((h, text)) = mem_label {
            let w = wide_nul(text);
            let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
        }
        if let Some((h, text)) = upd_label {
            let w = wide_nul(&text);
            let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
        }
        if let Some((h, maybe_label)) = dl_btn {
            match maybe_label {
                Some(label) => {
                    let w = wide_nul(&label);
                    let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
                    let _ = ShowWindow(h, SW_SHOW);
                    let _ = EnableWindow(h, true);
                }
                None => {
                    let _ = ShowWindow(h, SW_HIDE);
                    let _ = EnableWindow(h, false);
                }
            }
        }
    }
}

fn refresh_external() {
    let Some(me) = APP.with(|cell| cell.borrow().as_ref().map(|s| Rc::clone(&s.me))) else {
        return;
    };
    let host_cfg = pipe::get_config(&me);
    let diag_empty = match pipe::get_diag(&me) {
        Some(s) => s.empty,
        None => true,
    };
    let update_state = reg::read_update_state();
    APP.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.host_cfg = host_cfg;
            s.diag_empty = diag_empty;
            if !s.checking_update {
                s.update_state = update_state;
            }
        }
    });
    update_dynamic_controls();
}

fn update_pane_scroll() {
    let Some((pane, content_h, scroll_y)) = APP.with(|cell| {
        let g = cell.borrow();
        let s = g.as_ref()?;
        if s.pane.0.is_null() {
            return None;
        }
        Some((s.pane, s.content_h, s.scroll_y))
    }) else {
        return;
    };
    let mut rc = RECT::default();
    // SAFETY: live pane window; zero `APP` borrow held.
    if unsafe { GetClientRect(pane, &mut rc) }.is_err() {
        return;
    }
    let view_h = (rc.bottom - rc.top).max(1);
    let max_scroll = (content_h - view_h).max(0);
    let clamped = scroll_y.clamp(0, max_scroll);
    APP.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.pane == pane) {
            s.scroll_y = clamped;
        }
    });
    let si = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        nMin: 0,
        nMax: content_h.max(view_h) - 1,
        nPage: view_h as u32,
        nPos: clamped,
        nTrackPos: 0,
    };
    // SAFETY: live pane window; zero `APP` borrow held.
    unsafe {
        SetScrollInfo(pane, SB_VERT, &si, true);
    }
}

fn scroll_pane_to(new_pos: i32) {
    let Some((pane, content_h, old_scroll_y)) = APP.with(|cell| {
        let g = cell.borrow();
        let s = g.as_ref()?;
        if s.pane.0.is_null() {
            return None;
        }
        Some((s.pane, s.content_h, s.scroll_y))
    }) else {
        return;
    };
    let mut rc = RECT::default();
    // SAFETY: live pane window; zero `APP` borrow held.
    if unsafe { GetClientRect(pane, &mut rc) }.is_err() {
        return;
    }
    let view_h = (rc.bottom - rc.top).max(1);
    let max_scroll = (content_h - view_h).max(0);
    let clamped = new_pos.clamp(0, max_scroll);
    let dy = old_scroll_y - clamped;
    if dy != 0 {
        APP.with(|cell| {
            if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.pane == pane) {
                s.scroll_y = clamped;
            }
        });
        let si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_POS, nPos: clamped, ..Default::default() };
        // SAFETY: live pane window; zero `APP` borrow held.
        unsafe {
            let _ = ScrollWindowEx(pane, 0, dy, None, None, None, None, SW_INVALIDATE | SW_SCROLLCHILDREN);
            SetScrollInfo(pane, SB_VERT, &si, true);
            let _ = RedrawWindow(Some(pane), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
    }
}

fn pane_client_width_dip(pane: HWND, dpi: u32) -> i32 {
    let mut rc = RECT::default();
    // SAFETY: live pane window.
    if unsafe { GetClientRect(pane, &mut rc) }.is_ok() {
        let w_px = (rc.right - rc.left).max(1);
        px_to_dip(w_px, dpi).max(460)
    } else {
        DEFAULT_WIN_W_DIP - NAV_PANE_W_DIP
    }
}

fn relayout_pane_controls() {
    let pane_opt = APP.with(|cell| cell.borrow().as_ref().map(|st| (st.pane, st.dpi)).filter(|(p, _)| !p.0.is_null()));
    let Some((pane, dpi)) = pane_opt else { return };
    let mut rc = RECT::default();
    // SAFETY: live pane window; zero `APP` borrow held.
    if unsafe { GetClientRect(pane, &mut rc) }.is_err() {
        return;
    }
    let view_w = (rc.right - rc.left).max(1);
    let view_h = (rc.bottom - rc.top).max(1);
    let pane_w_dip = px_to_dip(view_w, dpi).max(460);

    let plan = APP.with(|cell| {
        let mut g = cell.borrow_mut();
        let st = g.as_mut().filter(|s| s.pane == pane)?;
        let new_layout = build_page_layout(&PageLayoutInput {
            page: st.page,
            pane_w_dip,
            acg_data_date: st.acg_data_date.as_deref(),
            models: &st.models,
            product_name: product_name(),
            version_str: shanjie_win_proto::APP_VERSION_STR,
        });
        let new_content_h = scale(new_layout.content_h_dip, dpi);
        let max_scroll = (new_content_h - view_h).max(0);
        st.scroll_y = st.scroll_y.clamp(0, max_scroll);
        let scroll_y = st.scroll_y;
        let mut moves: Vec<(HWND, i32, i32, i32, i32)> = Vec::with_capacity(st.pane_children.len());
        for (cid, kind, h) in &st.pane_children {
            if let Some(slot) = new_layout.controls.iter().find(|c| c.id == *cid) {
                let h_px = match kind {
                    ControlKind::ComboBox => scale(140, dpi),
                    ControlKind::EditableComboBox => scale(160, dpi),
                    _ => scale(slot.rect.h, dpi),
                };
                moves.push((*h, scale(slot.rect.x, dpi), scale(slot.rect.y, dpi) - scroll_y, scale(slot.rect.w, dpi), h_px));
            }
        }
        st.content_h = new_content_h;
        st.layout = new_layout;
        Some(moves)
    });
    let Some(moves) = plan else { return };
    // SAFETY: live child controls; zero `APP` borrow held across MoveWindow.
    unsafe {
        for (h, x, y, w, h_px) in moves {
            let _ = MoveWindow(h, x, y, w, h_px, false);
        }
        let _ = RedrawWindow(Some(pane), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME);
    }
    update_pane_scroll();
}

fn rebuild_pane() {
    let Some((me, hwnd, pane, hinst, font, dark, page, s, update_state, models_list, acg_data_date, old_children)) = APP.with(|cell| {
        let mut g = cell.borrow_mut();
        let st = g.as_mut()?;
        if st.hwnd.0.is_null() || st.pane.0.is_null() {
            return None;
        }
        st.scroll_y = 0;
        let old = std::mem::take(&mut st.pane_children);
        Some((
            Rc::clone(&st.me),
            st.hwnd,
            st.pane,
            st.hinst,
            st.font,
            st.dark,
            st.page,
            st.settings.clone(),
            st.update_state.clone(),
            st.models.clone(),
            st.acg_data_date.clone(),
            old,
        ))
    }) else {
        return;
    };

    // Destroy old child controls with zero `APP` borrow held.
    for (_, _, h) in old_children {
        // SAFETY: child window created on `pane`.
        unsafe {
            let _ = DestroyWindow(h);
        }
    }

    // SAFETY: live window.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let pane_w_dip = pane_client_width_dip(pane, dpi);
    let layout = build_page_layout(&PageLayoutInput {
        page,
        pane_w_dip,
        acg_data_date: acg_data_date.as_deref(),
        models: &models_list,
        product_name: product_name(),
        version_str: shanjie_win_proto::APP_VERSION_STR,
    });

    let mut b = PaneBuilder { pane, hinst, font, dark, children: Vec::new() };
    let running = if page == 0 { enumerate_same_user_running_apps(&me) } else { Vec::new() };

    for slot in &layout.controls {
        let x = scale(slot.rect.x, dpi);
        let y = scale(slot.rect.y, dpi);
        let w_px = scale(slot.rect.w, dpi);
        let h_px = scale(slot.rect.h, dpi);
        let combo_h = scale(140, dpi);

        match slot.id {
            ID_KEY_SCHEME => b.add_combo(&["Mac", "微軟注音"], usize::from(s.key_scheme.min(1)), x, y, w_px, combo_h, slot.id),
            ID_LAYOUT => b.add_combo(&["標準", "倚天"], usize::from(s.layout.min(1)), x, y, w_px, combo_h, slot.id),
            ID_PUNCT_LAYOUT => b.add_combo(&["蘋果", "小麥"], usize::from(s.punct_layout.min(1)), x, y, w_px, combo_h, slot.id),
            ID_HALF_PUNCT => b.add_checkbox_or_toggle("部分符號使用半形", x, y, w_px, h_px, slot.id, s.half_punct, true),
            ID_HALF_PUNCT_RESET => b.add_button("恢復預設", x, y, w_px, h_px, slot.id, false),
            id if (ID_HALF_PUNCT_BIT_BASE..ID_HALF_PUNCT_BIT_BASE + HALF_PUNCT_ITEMS.len()).contains(&id) => {
                let idx = id - ID_HALF_PUNCT_BIT_BASE;
                let (bit, label) = HALF_PUNCT_ITEMS[idx];
                let on = (s.half_punct_mask >> u32::from(bit)) & 1 == 1;
                b.add_checkbox_or_toggle(label, x, y, w_px, h_px, id, on, false);
            }
            ID_HALF_PUNCT_ETEN_NOTE => b.add_dynamic_label("倚天排列下 '、= 為注音鍵，維持注音。", x, y, w_px, h_px, slot.id, false),
            ID_PROFILE_MODE => b.add_combo(&["依 App 自動", "一律聊天", "一律書面"], usize::from(s.profile_mode.min(2)), x, y, w_px, combo_h, slot.id),
            ID_APP_PROFILES_INPUT => b.add_editable_combo(&running, x, y, w_px, scale(160, dpi), slot.id),
            ID_APP_PROFILES_ADD_MODE => b.add_combo(&["聊天", "書面"], 0, x, y, w_px, combo_h, slot.id),
            ID_APP_PROFILES_ADD => b.add_button("加入", x, y, w_px, h_px, slot.id, true),
            ID_APP_PROFILES_REFRESH => b.add_button("重整", x, y, w_px, h_px, slot.id, false),
            ID_APP_PROFILES_HINT => b.add_dynamic_label("", x, y, w_px, h_px, slot.id, false),
            ID_APP_PROFILES_LIST => b.add_listbox(&s.app_profiles, x, y, w_px, h_px, slot.id),
            ID_APP_PROFILES_TOGGLE => b.add_button("切換聊天／書面", x, y, w_px, h_px, slot.id, false),
            ID_APP_PROFILES_REMOVE => b.add_button("移除選取的 App", x, y, w_px, h_px, slot.id, false),

            ID_PREDICTION => b.add_checkbox_or_toggle("即時預測", x, y, w_px, h_px, slot.id, s.prediction, true),
            ID_BROWSER_FIRST => b.add_checkbox_or_toggle("在瀏覽器裡，第一個字不顯示預測", x, y, w_px, h_px, slot.id, s.browser_first_syllable, true),
            ID_ABBREVIATION => b.add_checkbox_or_toggle("可省略韻母", x, y, w_px, h_px, slot.id, s.abbreviation, true),
            ID_ABBREVIATION_TRY => b.add_edit("在這裡試打", x, y, w_px, h_px, slot.id),
            ID_ENGLISH => b.add_checkbox_or_toggle("中英混打", x, y, w_px, h_px, slot.id, s.english, true),
            ID_ENGLISH_REV_GUARD => b.add_checkbox_or_toggle("快打時鍵序顛倒不當英文", x, y, w_px, h_px, slot.id, s.english_reversal_guard, true),
            ID_ENGLISH_KEY_ORDER => b.add_checkbox_or_toggle("依按鍵順序判斷英文", x, y, w_px, h_px, slot.id, s.english_key_order, true),
            ID_ENGLISH_OVERWRITE => b.add_checkbox_or_toggle("重打同一個位置算英文", x, y, w_px, h_px, slot.id, s.english_overwrite, true),
            ID_SHIFT_TOGGLE => b.add_checkbox_or_toggle("單按 Shift 切換中英", x, y, w_px, h_px, slot.id, s.shift_toggle, true),
            ID_SHIFT_SIDE => b.add_combo(&["兩側皆可", "右 Shift", "左 Shift"], usize::from(s.shift_side.min(2)), x, y, w_px, combo_h, slot.id),
            ID_CJK_SPACING => b.add_checkbox_or_toggle("中英文之間自動加空格", x, y, w_px, h_px, slot.id, s.cjk_spacing, true),
            ID_DEMOTE_SENSITIVE => b.add_checkbox_or_toggle("避免把敏感字詞排在前面", x, y, w_px, h_px, slot.id, s.demote_sensitive, true),
            ID_RERANK => b.add_checkbox_or_toggle("語意校正", x, y, w_px, h_px, slot.id, s.rerank, true),
            ID_RERANK_LEVEL => b.add_combo(&["保守", "標準", "積極"], usize::from(s.rerank_level.min(2)), x, y, w_px, combo_h, slot.id),
            ID_PACK_ACG => b.add_checkbox_or_toggle("動漫與遊戲詞", x, y, w_px, h_px, slot.id, s.pack_acg, true),
            ID_PACK_ACG_DATE => {
                if let Some(date) = &acg_data_date {
                    b.add_dynamic_label(&format!("資料更新至 {date}（維基百科）"), x, y, w_px, h_px, slot.id, false);
                }
            }
            ID_PACK_QUOTES => b.add_checkbox_or_toggle("經典台詞", x, y, w_px, h_px, slot.id, s.pack_quotes, true),
            ID_PACK_IT => b.add_checkbox_or_toggle("資訊與 AI 詞", x, y, w_px, h_px, slot.id, s.pack_it, true),
            ID_PACK_MEME => b.add_checkbox_or_toggle("迷因與實況用語", x, y, w_px, h_px, slot.id, s.pack_meme, true),
            ID_PACK_BEAUTY => b.add_checkbox_or_toggle("美妝與保養詞", x, y, w_px, h_px, slot.id, s.pack_beauty, true),
            id if (ID_FUZZY_BASE..ID_FUZZY_BASE + 6).contains(&id) => {
                let bit = (id - ID_FUZZY_BASE) as u32;
                let label = match bit {
                    0 => "ㄣ／ㄥ",
                    1 => "ㄓ／ㄗ",
                    2 => "ㄔ／ㄘ",
                    3 => "ㄕ／ㄙ",
                    4 => "鄰鍵打錯",
                    _ => "單一注音打錯",
                };
                let on = (s.fuzzy_flags >> bit) & 1 == 1;
                b.add_checkbox_or_toggle(label, x, y, w_px, h_px, id, on, false);
            }
            ID_TONE3_SANDHI => b.add_checkbox_or_toggle("變調與口語讀音", x, y, w_px, h_px, slot.id, s.tone3_sandhi, true),

            ID_CAND_VERTICAL => b.add_combo(&["橫排", "直排"], usize::from(s.candidate_vertical), x, y, w_px, combo_h, slot.id),

            ID_MEMORY_STATUS => b.add_dynamic_label("", x, y, w_px, h_px, slot.id, false),
            ID_MEMORY_CLEAR => b.add_button("清除選字記憶…", x, y, w_px, h_px, slot.id, false),

            ID_DIAG_LOG => b.add_checkbox_or_toggle("記錄偶發問題的診斷資料", x, y, w_px, h_px, slot.id, s.diag_log, true),
            ID_DIAG_COPY => b.add_button("複製診斷紀錄…", x, y, w_px, h_px, slot.id, false),

            ID_ABOUT_WEBSITE => b.add_button("開啟網站（bopomola.dev）", x, y, w_px, h_px, slot.id, false),
            ID_ABOUT_AUTO_CHECK => b.add_checkbox_or_toggle("自動檢查更新", x, y, w_px, h_px, slot.id, update_state.auto_check, true),
            ID_ABOUT_NOTIFY => b.add_checkbox_or_toggle("有新版本時顯示系統通知", x, y, w_px, h_px, slot.id, update_state.notify, true),
            ID_ABOUT_UPDATE_STATUS => b.add_dynamic_label("", x, y, w_px, h_px, slot.id, true),
            ID_ABOUT_CHECK_NOW => b.add_button("立即檢查更新", x, y, w_px, h_px, slot.id, true),
            ID_ABOUT_DOWNLOAD => {
                let dl_text = download_button_text(&update_state).unwrap_or_else(|| "前往下載".to_owned());
                b.add_button(&dl_text, x, y, w_px, h_px, slot.id, true);
            }
            _ => {}
        }
    }

    let content_h = scale(layout.content_h_dip, dpi);
    let new_children = b.children;
    APP.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut().filter(|st| st.hwnd == hwnd && st.pane == pane) {
            st.dpi = dpi;
            st.pane_children = new_children;
            st.layout = layout;
            st.content_h = content_h;
        }
    });
    update_pane_scroll();
    update_dynamic_controls();
    // SAFETY: live pane window.
    unsafe {
        let _ = InvalidateRect(Some(pane), None, false);
    }
}

fn set_app_profile_hint(text: &str) {
    if let Some(h) = find_ctrl(ID_APP_PROFILES_HINT) {
        let w = wide_nul(text);
        // SAFETY: live static label; zero `APP` borrow held.
        unsafe {
            let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
        }
    }
}

fn read_selected_app_profile(lb: HWND) -> Option<String> {
    // SAFETY: live listbox queries with zero `APP` borrow held.
    unsafe {
        let sel = SendMessageW(lb, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0;
        if sel < 0 {
            return None;
        }
        let len = SendMessageW(lb, LB_GETTEXTLEN, Some(WPARAM(sel as usize)), Some(LPARAM(0))).0;
        if len <= 0 || len >= 512 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let _ = SendMessageW(lb, LB_GETTEXT, Some(WPARAM(sel as usize)), Some(LPARAM(buf.as_mut_ptr() as isize)));
        let s = String::from_utf16_lossy(&buf[..len as usize]);
        s.split('\t').next().map(str::to_owned)
    }
}

fn repopulate_app_profiles_listbox(lb: HWND, entries: &[(String, u8)], select_app: Option<&str>) {
    // SAFETY: live listbox; zero `APP` borrow held.
    unsafe {
        let _ = SendMessageW(lb, LB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
        let mut select_idx: Option<usize> = None;
        for (idx, (a, mode)) in entries.iter().enumerate() {
            let tag = if *mode == 0 { "聊天" } else { "書面" };
            let line = wide_nul(&format!("{a}\t({tag})"));
            let _ = SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(line.as_ptr() as isize)));
            if select_app == Some(a.as_str()) {
                select_idx = Some(idx);
            }
        }
        if let Some(idx) = select_idx {
            let _ = SendMessageW(lb, LB_SETCURSEL, Some(WPARAM(idx)), Some(LPARAM(0)));
        }
    }
}

fn toggle_selected_app_profile() {
    let Some(lb) = find_ctrl(ID_APP_PROFILES_LIST) else { return };
    let Some(app) = read_selected_app_profile(lb) else { return };
    let next_mode = APP.with(|cell| {
        let g = cell.borrow();
        let cur = g.as_ref()?.settings.app_profiles.get(&app).copied()?;
        Some(if cur == 0 { 1u8 } else { 0u8 })
    });
    let Some(mode) = next_mode else { return };
    if reg::write_app_profile(&app, mode).is_err() {
        set_app_profile_hint("寫入設定失敗。");
        return;
    }
    let updated: Vec<(String, u8)> = APP.with(|cell| {
        let mut g = cell.borrow_mut();
        let Some(st) = g.as_mut() else { return Vec::new() };
        st.settings.app_profiles.insert(app.clone(), mode);
        st.settings.app_profiles.iter().map(|(a, m)| (a.clone(), *m)).collect()
    });
    repopulate_app_profiles_listbox(lb, &updated, Some(&app));
    set_app_profile_hint("");
}

fn handle_pane_command(id: usize, code: u32) {
    if id == ID_APP_PROFILES_LIST && code == LBN_DBLCLK {
        toggle_selected_app_profile();
        update_dynamic_controls();
        return;
    }
    if code == CBN_SELCHANGE {
        let Some(sel) = combo_sel(id) else { return };
        let write_pair = APP.with(|cell| {
            let mut g = cell.borrow_mut();
            let st = g.as_mut()?;
            let pair = match id {
                ID_KEY_SCHEME => {
                    st.settings.key_scheme = (sel as u8).min(1);
                    (settings::VAL_KEY_SCHEME, u32::from(st.settings.key_scheme))
                }
                ID_LAYOUT => {
                    st.settings.layout = (sel as u8).min(1);
                    (settings::VAL_LAYOUT, u32::from(st.settings.layout))
                }
                ID_PUNCT_LAYOUT => {
                    st.settings.punct_layout = (sel as u8).min(1);
                    (settings::VAL_PUNCT_LAYOUT, u32::from(st.settings.punct_layout))
                }
                ID_PROFILE_MODE => {
                    st.settings.profile_mode = (sel as u8).min(2);
                    (settings::VAL_PROFILE_MODE, u32::from(st.settings.profile_mode))
                }
                ID_SHIFT_SIDE => {
                    st.settings.shift_side = (sel as u8).min(2);
                    (settings::VAL_SHIFT_SIDE, u32::from(st.settings.shift_side))
                }
                ID_RERANK_LEVEL => {
                    st.settings.rerank_level = (sel as u8).min(2);
                    (settings::VAL_RERANK_LEVEL, u32::from(st.settings.rerank_level))
                }
                ID_CAND_VERTICAL => {
                    st.settings.candidate_vertical = sel == 1;
                    (settings::VAL_CANDIDATE_VERTICAL, u32::from(st.settings.candidate_vertical))
                }
                _ => return None,
            };
            Some(pair)
        });
        if let Some((val_name, val)) = write_pair {
            let _ = reg::write_dword(val_name, val);
        }
        update_dynamic_controls();
        return;
    }
    if code != BN_CLICKED {
        return;
    }
    match id {
        ID_HALF_PUNCT => {
            let on = is_checked(id);
            APP.with(|c| {
                if let Some(st) = c.borrow_mut().as_mut() {
                    st.settings.half_punct = on;
                }
            });
            let _ = reg::write_dword(settings::VAL_HALF_PUNCT, u32::from(on));
        }
        ID_HALF_PUNCT_RESET => {
            let checks: Vec<(HWND, bool)> = APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let Some(st) = g.as_mut() else { return Vec::new() };
                st.settings.half_punct_mask = HALF_PUNCT_DEFAULT_MASK;
                HALF_PUNCT_ITEMS
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, (bit, _))| {
                        let h = st.pane_children.iter().find(|(cid, _, _)| *cid == ID_HALF_PUNCT_BIT_BASE + idx)?.2;
                        Some((h, (HALF_PUNCT_DEFAULT_MASK >> u32::from(*bit)) & 1 == 1))
                    })
                    .collect()
            });
            let _ = reg::write_dword(settings::VAL_HALF_PUNCT_MASK, HALF_PUNCT_DEFAULT_MASK);
            // SAFETY: live checkbox controls; zero `APP` borrow held.
            unsafe {
                for (h, on) in checks {
                    let _ = SendMessageW(h, BM_SETCHECK, Some(WPARAM(if on { BST_CHECKED.0 as usize } else { 0 })), Some(LPARAM(0)));
                }
            }
        }
        id if (ID_HALF_PUNCT_BIT_BASE..ID_HALF_PUNCT_BIT_BASE + HALF_PUNCT_ITEMS.len()).contains(&id) => {
            let idx = id - ID_HALF_PUNCT_BIT_BASE;
            let bit = HALF_PUNCT_ITEMS[idx].0;
            let on = is_checked(id);
            let mask = APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut()?;
                if on {
                    st.settings.half_punct_mask |= 1u32 << u32::from(bit);
                } else {
                    st.settings.half_punct_mask &= !(1u32 << u32::from(bit));
                }
                Some(st.settings.half_punct_mask)
            });
            if let Some(m) = mask {
                let _ = reg::write_dword(settings::VAL_HALF_PUNCT_MASK, m);
            }
        }
        ID_APP_PROFILES_ADD => {
            let Some(input_h) = find_ctrl(ID_APP_PROFILES_INPUT) else { return };
            let raw = read_hwnd_text(input_h);
            let mode = combo_sel(ID_APP_PROFILES_ADD_MODE).map_or(0u8, |v| (v as u8).min(1));
            let checked = APP.with(|cell| {
                let g = cell.borrow();
                let st = g.as_ref()?;
                let mut probe = st.settings.app_profiles.clone();
                Some(validate_and_upsert_app_profile(&mut probe, &raw, mode))
            });
            match checked {
                Some(Ok(clean)) => {
                    if reg::write_app_profile(&clean, mode).is_err() {
                        set_app_profile_hint("寫入設定失敗。");
                        return;
                    }
                    let updated: Vec<(String, u8)> = APP.with(|cell| {
                        let mut g = cell.borrow_mut();
                        let Some(st) = g.as_mut() else { return Vec::new() };
                        let _ = validate_and_upsert_app_profile(&mut st.settings.app_profiles, &clean, mode);
                        st.settings.app_profiles.iter().map(|(a, m)| (a.clone(), *m)).collect()
                    });
                    if let Some(lb) = find_ctrl(ID_APP_PROFILES_LIST) {
                        repopulate_app_profiles_listbox(lb, &updated, Some(&clean));
                    }
                    let empty = wide_nul("");
                    // SAFETY: live combobox; zero `APP` borrow held.
                    unsafe {
                        let _ = SetWindowTextW(input_h, PCWSTR(empty.as_ptr()));
                    }
                    set_app_profile_hint("");
                }
                Some(Err(msg)) => set_app_profile_hint(msg),
                None => {}
            }
        }
        ID_APP_PROFILES_TOGGLE => {
            toggle_selected_app_profile();
        }
        ID_APP_PROFILES_REFRESH => {
            let Some((me, input_h)) = APP.with(|cell| {
                let g = cell.borrow();
                let st = g.as_ref()?;
                let h = st.pane_children.iter().find(|(cid, _, _)| *cid == ID_APP_PROFILES_INPUT)?.2;
                Some((Rc::clone(&st.me), h))
            }) else {
                return;
            };
            let running = enumerate_same_user_running_apps(&me);
            // SAFETY: live combobox; zero `APP` borrow held.
            unsafe {
                let _ = SendMessageW(input_h, CB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
                for item in running {
                    let w = wide_nul(&item);
                    let _ = SendMessageW(input_h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
                }
            }
        }
        ID_APP_PROFILES_REMOVE => {
            if let Some(lb) = find_ctrl(ID_APP_PROFILES_LIST) {
                if let Some(app) = read_selected_app_profile(lb) {
                    let _ = reg::delete_app_profile(&app);
                    let remaining: Vec<(String, u8)> = APP.with(|cell| {
                        let mut g = cell.borrow_mut();
                        let Some(st) = g.as_mut() else { return Vec::new() };
                        st.settings.app_profiles.remove(&app);
                        st.settings.app_profiles.iter().map(|(a, m)| (a.clone(), *m)).collect()
                    });
                    repopulate_app_profiles_listbox(lb, &remaining, None);
                    set_app_profile_hint("");
                }
            }
        }
        ID_PREDICTION
        | ID_BROWSER_FIRST
        | ID_ABBREVIATION
        | ID_ENGLISH
        | ID_ENGLISH_REV_GUARD
        | ID_ENGLISH_KEY_ORDER
        | ID_ENGLISH_OVERWRITE
        | ID_SHIFT_TOGGLE
        | ID_CJK_SPACING
        | ID_DEMOTE_SENSITIVE
        | ID_RERANK
        | ID_PACK_ACG
        | ID_PACK_QUOTES
        | ID_PACK_IT
        | ID_PACK_MEME
        | ID_PACK_BEAUTY
        | ID_TONE3_SANDHI => {
            let on = is_checked(id);
            let val_name = APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut()?;
                let name = match id {
                    ID_PREDICTION => {
                        st.settings.prediction = on;
                        settings::VAL_PREDICTION
                    }
                    ID_BROWSER_FIRST => {
                        st.settings.browser_first_syllable = on;
                        settings::VAL_BROWSER_FIRST_SYLLABLE
                    }
                    ID_ABBREVIATION => {
                        st.settings.abbreviation = on;
                        settings::VAL_ABBREVIATION
                    }
                    ID_ENGLISH => {
                        st.settings.english = on;
                        settings::VAL_ENGLISH
                    }
                    ID_ENGLISH_REV_GUARD => {
                        st.settings.english_reversal_guard = on;
                        settings::VAL_ENGLISH_REVERSAL_GUARD
                    }
                    ID_ENGLISH_KEY_ORDER => {
                        st.settings.english_key_order = on;
                        settings::VAL_ENGLISH_KEY_ORDER
                    }
                    ID_ENGLISH_OVERWRITE => {
                        st.settings.english_overwrite = on;
                        settings::VAL_ENGLISH_OVERWRITE
                    }
                    ID_SHIFT_TOGGLE => {
                        st.settings.shift_toggle = on;
                        settings::VAL_SHIFT_TOGGLE
                    }
                    ID_CJK_SPACING => {
                        st.settings.cjk_spacing = on;
                        settings::VAL_CJK_SPACING
                    }
                    ID_DEMOTE_SENSITIVE => {
                        st.settings.demote_sensitive = on;
                        settings::VAL_DEMOTE_SENSITIVE
                    }
                    ID_RERANK => {
                        st.settings.rerank = on;
                        settings::VAL_RERANK
                    }
                    ID_PACK_ACG => {
                        st.settings.pack_acg = on;
                        settings::VAL_PACK_ACG
                    }
                    ID_PACK_QUOTES => {
                        st.settings.pack_quotes = on;
                        settings::VAL_PACK_QUOTES
                    }
                    ID_PACK_IT => {
                        st.settings.pack_it = on;
                        settings::VAL_PACK_IT
                    }
                    ID_PACK_MEME => {
                        st.settings.pack_meme = on;
                        settings::VAL_PACK_MEME
                    }
                    ID_PACK_BEAUTY => {
                        st.settings.pack_beauty = on;
                        settings::VAL_PACK_BEAUTY
                    }
                    ID_TONE3_SANDHI => {
                        st.settings.tone3_sandhi = on;
                        settings::VAL_TONE3_SANDHI
                    }
                    _ => return None,
                };
                Some(name)
            });
            if let Some(name) = val_name {
                let _ = reg::write_dword(name, u32::from(on));
            }
        }
        id if (ID_FUZZY_BASE..ID_FUZZY_BASE + 6).contains(&id) => {
            let bit = (id - ID_FUZZY_BASE) as u32;
            let on = is_checked(id);
            let flags = APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut()?;
                if on {
                    st.settings.fuzzy_flags |= 1u32 << bit;
                } else {
                    st.settings.fuzzy_flags &= !(1u32 << bit);
                }
                Some(st.settings.fuzzy_flags)
            });
            if let Some(f) = flags {
                let _ = reg::write_dword(settings::VAL_FUZZY_FLAGS, f);
            }
        }
        ID_MEMORY_CLEAR => {
            let Some((hwnd, me)) = APP.with(|cell| cell.borrow().as_ref().map(|s| (s.hwnd, Rc::clone(&s.me)))) else {
                return;
            };
            if run_clear_learning_dialog(Some(hwnd), &me) {
                refresh_external();
            }
        }
        ID_DIAG_LOG => {
            let on = is_checked(id);
            APP.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.settings.diag_log = on;
                    // Host clears buffers upon toggle; update button state immediately.
                    st.diag_empty = true;
                }
            });
            let _ = reg::write_dword(settings::VAL_DIAG_LOG, u32::from(on));
        }
        ID_DIAG_COPY => {
            let Some((hwnd, me, font, dark)) = APP.with(|cell| cell.borrow().as_ref().map(|s| (s.hwnd, Rc::clone(&s.me), s.font, s.dark))) else {
                return;
            };
            if let Some(snap) = pipe::get_diag(&me) {
                if !snap.empty {
                    // Zero `APP` borrow held across modal preview loop (WM_ACTIVATE / WM_PAINT re-entry safe).
                    diag_ui::show_diag_preview(hwnd, me, snap, font, dark);
                }
                refresh_external();
            }
        }
        ID_ABOUT_AUTO_CHECK => {
            let on = is_checked(id);
            APP.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.update_state.auto_check = on;
                }
            });
            let _ = reg::write_update_auto_check(on);
        }
        ID_ABOUT_NOTIFY => {
            let on = is_checked(id);
            APP.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.update_state.notify = on;
                }
            });
            let _ = reg::write_update_notify(on);
        }
        ID_ABOUT_CHECK_NOW => {
            let target_hwnd = APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut()?;
                if st.checking_update || st.hwnd.0.is_null() {
                    return None;
                }
                st.checking_update = true;
                Some(st.hwnd.0 as usize)
            });
            if let Some(raw_hwnd) = target_hwnd {
                let spawned = std::thread::Builder::new().spawn(move || {
                    guard::run((), || {
                        let res = updater::check_now();
                        {
                            let mut slot = PENDING_UPDATE_RESULT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            *slot = Some(res);
                        }
                        // SAFETY: posting custom message to main settings HWND; if window already closed, OS ignores it safely.
                        unsafe {
                            let _ = PostMessageW(Some(HWND(raw_hwnd as *mut c_void)), WM_APP_UPDATE_DONE, WPARAM(0), LPARAM(0));
                        }
                    });
                });
                if spawned.is_err() {
                    APP.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            st.checking_update = false;
                        }
                    });
                }
            }
        }
        ID_ABOUT_DOWNLOAD => {
            let target = APP.with(|cell| {
                let g = cell.borrow();
                let st = g.as_ref()?;
                (st.update_state.status == UpdateStatus::Available)
                    .then_some(st.update_state.available_version)
                    .flatten()
                    .map(|v| (st.hwnd, v))
            });
            if let Some((hwnd, ver)) = target {
                // Zero `APP` borrow held across `ShellExecuteW`.
                updater::open_download_page(Some(hwnd), ver);
            }
        }
        ID_ABOUT_WEBSITE => {
            let Some(hwnd) = APP.with(|cell| cell.borrow().as_ref().map(|s| s.hwnd)) else {
                return;
            };
            // SAFETY: hardcoded constant HTTPS URL, no user-controlled path or argument; zero `APP` borrow held.
            unsafe {
                let _ = ShellExecuteW(Some(hwnd), w!("open"), w!("https://bopomola.dev/"), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
            }
        }
        _ => {}
    }
    update_dynamic_controls();
}

unsafe extern "system" fn pane_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        let ours = APP.with(|cell| cell.borrow().as_ref().is_some_and(|s| s.pane == hwnd));
        if !ours {
            // SAFETY: non-matching or not-yet-registered window falls through to DefWindowProcW.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let snap = APP.with(|cell| {
                    let g = cell.borrow();
                    let st = g.as_ref().filter(|s| s.pane == hwnd)?;
                    Some((st.dpi, st.dark, st.mica_active, st.scroll_y, st.layout.clone()))
                });
                let Some((dpi, dark, mica_active, scroll_y, layout)) = snap else {
                    return LRESULT(0);
                };
                let mut ps = PAINTSTRUCT::default();
                let mut rc = RECT::default();
                // SAFETY: standard BeginPaint/EndPaint pair; zero `APP` borrow held.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if GetClientRect(hwnd, &mut rc).is_ok() {
                        win_paint::draw_pane(hdc, rc, dpi, dark, mica_active, scroll_y, &layout);
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut c_void);
                let ctl = HWND(lparam.0 as *mut c_void);
                let Some((dark, brush)) = APP.with(|cell| cell.borrow().as_ref().filter(|s| s.pane == hwnd).map(|s| (s.dark, s.input_brush))) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                };
                let pal = palette(dark);
                // SAFETY: standard edit/listbox/disabled-control color styling; zero `APP` borrow held.
                unsafe {
                    let enabled = ctl.0.is_null() || IsWindowEnabled(ctl).as_bool();
                    let fg = if enabled { pal.text_primary } else { pal.text_disabled };
                    SetTextColor(hdc, win_paint::colorref_from_rgb(fg));
                    SetBkColor(hdc, win_paint::colorref_from_rgb(pal.input_bg));
                }
                LRESULT(brush.0 as isize)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                handle_pane_command(id, code);
                LRESULT(0)
            }
            WM_VSCROLL => {
                let mut si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
                // SAFETY: live scrollbar query; zero `APP` borrow held.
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
                    scroll_pane_to(pos);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as i32;
                if let Some(cur_y) = APP.with(|cell| cell.borrow().as_ref().filter(|s| s.pane == hwnd).map(|s| s.scroll_y)) {
                    scroll_pane_to(cur_y - (delta / 120) * 48);
                }
                LRESULT(0)
            }
            WM_SIZE => {
                relayout_pane_controls();
                LRESULT(0)
            }
            WM_NCDESTROY => {
                APP.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.pane == hwnd) {
                        s.pane = HWND::default();
                        s.pane_children.clear();
                    }
                });
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

fn apply_theme_change(hwnd: HWND) {
    let new_dark = reg::is_dark_mode();
    let plan = APP.with(|cell| {
        let mut g = cell.borrow_mut();
        let st = g.as_mut().filter(|s| s.hwnd == hwnd)?;
        if st.dark == new_dark {
            return None;
        }
        st.dark = new_dark;
        let old_brush = st.input_brush;
        let old_nav_brush = st.nav_bg_brush;
        st.input_brush = win_paint::solid_brush(palette(new_dark).input_bg);
        st.nav_bg_brush = win_paint::solid_brush(palette(new_dark).window_fallback);
        let children: Vec<(ControlKind, HWND)> = st.pane_children.iter().map(|(_, k, h)| (*k, *h)).collect();
        Some((st.sidebar, st.pane, st.mica_active, old_brush, old_nav_brush, children))
    });
    let Some((sidebar, pane, mica_active, old_brush, old_nav_brush, children)) = plan else { return };
    SUBCLASS_UI.with(|c| {
        let mut u = c.get();
        u.dark = new_dark;
        u.mica_active = mica_active;
        c.set(u);
    });
    // SAFETY: live window & child controls; zero `APP` borrow held.
    unsafe {
        if !old_brush.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(old_brush.0));
        }
        if !old_nav_brush.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(old_nav_brush.0));
        }
        win_paint::set_immersive_dark_mode(hwnd, new_dark);
        win_paint::apply_control_theme(sidebar, new_dark, false);
        win_paint::apply_control_theme(pane, new_dark, false);
        for (kind, h) in children {
            match kind {
                ControlKind::ComboBox => win_paint::apply_control_theme(h, new_dark, true),
                ControlKind::EditableComboBox => {
                    win_paint::apply_control_theme(h, new_dark, true);
                    let mut cbi = COMBOBOXINFO { cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32, ..Default::default() };
                    if GetComboBoxInfo(h, &mut cbi).is_ok() && !cbi.hwndItem.0.is_null() {
                        win_paint::apply_control_theme(cbi.hwndItem, new_dark, false);
                    }
                }
                ControlKind::EditBox | ControlKind::ListBox => win_paint::apply_control_theme(h, new_dark, false),
                _ => {}
            }
        }
        let _ = RedrawWindow(Some(sidebar), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_FRAME);
        let _ = RedrawWindow(Some(pane), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME);
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_FRAME);
    }
}

fn apply_dpi_change(hwnd: HWND, new_dpi: u32, suggested: Option<RECT>) {
    let new_dpi = new_dpi.max(96);
    APP.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut().filter(|s| s.hwnd == hwnd) {
            st.dpi = new_dpi;
        }
    });
    if let Some(rc) = suggested {
        // SAFETY: apply suggested PerMonitorV2 window rect with `st.dpi` already updated so synchronous WM_SIZE lays out at `new_dpi`.
        unsafe {
            let _ = SetWindowPos(hwnd, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    let new_font = create_ui_font(new_dpi);
    let plan = APP.with(|cell| {
        let mut g = cell.borrow_mut();
        let st = g.as_mut().filter(|s| s.hwnd == hwnd)?;
        let old_font = st.font;
        if !new_font.0.is_null() {
            st.font = new_font;
        }
        let active_font = st.font;
        let children: Vec<HWND> = st.pane_children.iter().map(|(_, _, h)| *h).collect();
        Some((st.sidebar, st.pane, active_font, old_font, children))
    });
    let Some((sidebar, pane, active_font, old_font, children)) = plan else {
        if !new_font.0.is_null() {
            // SAFETY: unused font on non-matching window.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(new_font.0));
            }
        }
        return;
    };
    let mut rc = RECT::default();
    // SAFETY: live window and children; zero `APP` borrow held.
    unsafe {
        let _ = SendMessageW(sidebar, WM_SETFONT, Some(WPARAM(active_font.0 as usize)), Some(LPARAM(0)));
        let _ = SendMessageW(sidebar, LB_SETITEMHEIGHT, Some(WPARAM(0)), Some(LPARAM(scale(NAV_ITEM_PITCH_DIP, new_dpi) as isize)));
        for h in children {
            let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(active_font.0 as usize)), Some(LPARAM(0)));
        }
        if !new_font.0.is_null() && !old_font.0.is_null() && old_font != active_font {
            let _ = DeleteObject(HGDIOBJ(old_font.0));
        }
        if GetClientRect(hwnd, &mut rc).is_ok() {
            let side_w = scale(NAV_PANE_W_DIP, new_dpi);
            let top_pad = scale(NAV_TOP_PAD_DIP, new_dpi);
            let _ = MoveWindow(sidebar, 0, top_pad, side_w, (rc.bottom - top_pad).max(1), true);
            let _ = MoveWindow(pane, side_w, 0, (rc.right - side_w).max(100), rc.bottom, true);
        }
    }
    relayout_pane_controls();
}

unsafe extern "system" fn main_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        // Handle WM_GETMINMAXINFO and WM_MEASUREITEM even before APP is populated during CreateWindowExW.
        match msg {
            WM_GETMINMAXINFO => {
                if lparam.0 != 0 {
                    // SAFETY: `lparam` points to Windows-owned `MINMAXINFO`, live for this message.
                    unsafe {
                        let dpi = GetDpiForWindow(hwnd).max(96);
                        let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                        mmi.ptMinTrackSize.x = scale(MIN_WIN_W_DIP, dpi);
                        mmi.ptMinTrackSize.y = scale(MIN_WIN_H_DIP, dpi);
                    }
                    return LRESULT(0);
                }
            }
            WM_MEASUREITEM => {
                if lparam.0 != 0 {
                    // SAFETY: `lparam` points to Windows-owned `MEASUREITEMSTRUCT`.
                    unsafe {
                        let mis = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
                        if mis.CtlID == ID_SIDEBAR as u32 {
                            let dpi = GetDpiForWindow(hwnd).max(96);
                            mis.itemHeight = scale(NAV_ITEM_PITCH_DIP, dpi) as u32;
                            return LRESULT(1);
                        }
                    }
                }
            }
            _ => {}
        }

        let ours = APP.with(|cell| cell.borrow().as_ref().is_some_and(|s| s.hwnd == hwnd));
        if !ours {
            // SAFETY: non-matching or not-yet-registered window falls through to DefWindowProcW.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_CTLCOLORLISTBOX => {
                let snap = APP.with(|cell| {
                    let g = cell.borrow();
                    let st = g.as_ref().filter(|s| s.hwnd == hwnd)?;
                    Some((st.mica_active, st.nav_bg_brush))
                });
                let Some((mica_active, nav_bg_brush)) = snap else {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                };
                if mica_active {
                    // SAFETY: stock BLACK_BRUSH writes 0x00000000 (alpha=0) so Mica shows through below nav items.
                    return LRESULT(unsafe { GetStockObject(BLACK_BRUSH) }.0 as isize);
                }
                LRESULT(nav_bg_brush.0 as isize)
            }
            WM_PAINT => {
                let snap = APP.with(|cell| {
                    let g = cell.borrow();
                    let st = g.as_ref().filter(|s| s.hwnd == hwnd)?;
                    Some((st.dpi, st.dark, st.mica_active))
                });
                let Some((dpi, dark, mica_active)) = snap else {
                    return LRESULT(0);
                };
                let mut ps = PAINTSTRUCT::default();
                let mut rc = RECT::default();
                // SAFETY: standard BeginPaint/EndPaint pair; zero `APP` borrow held.
                unsafe {
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if GetClientRect(hwnd, &mut rc).is_ok() {
                        let clear = (!mica_active).then_some(palette(dark).window_fallback);
                        win_paint::paint_d2d(hdc, 0, 0, rc.right - rc.left, rc.bottom - rc.top, dpi, clear, |_, _, _| {});
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_DRAWITEM => {
                if lparam.0 != 0 {
                    // SAFETY: `lparam` points to Windows-owned `DRAWITEMSTRUCT`.
                    let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
                    if dis.CtlID == ID_SIDEBAR as u32 && (dis.itemID as usize) < PAGES.len() {
                        let idx = dis.itemID as usize;
                        let snap = APP.with(|cell| {
                            let g = cell.borrow();
                            let st = g.as_ref().filter(|s| s.hwnd == hwnd)?;
                            Some((st.dpi, st.dark, st.mica_active))
                        });
                        if let Some((dpi, dark, mica_active)) = snap {
                            let selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
                            let focused = (dis.itemState.0 & ODS_FOCUS.0) != 0 && (dis.itemState.0 & ODS_NOFOCUSRECT.0) == 0;
                            let hovered = SUBCLASS_UI.with(|c| c.get().nav_hover_idx == Some(idx));
                            win_paint::draw_nav_item(
                                dis.hDC,
                                dis.rcItem,
                                dpi,
                                dark,
                                mica_active,
                                selected,
                                hovered,
                                focused,
                                PAGE_ICONS[idx],
                                PAGES[idx],
                            );
                        }
                        return LRESULT(1);
                    }
                }
                LRESULT(0)
            }
            WM_SIZE => {
                let Some((sidebar, pane, dpi)) = APP.with(|cell| {
                    let g = cell.borrow();
                    let s = g.as_ref().filter(|s| s.hwnd == hwnd)?;
                    Some((s.sidebar, s.pane, s.dpi))
                }) else {
                    return LRESULT(0);
                };
                let mut rc = RECT::default();
                // SAFETY: live main window and children; zero `APP` borrow held across MoveWindow (pane WM_SIZE re-entry safe).
                unsafe {
                    let _ = GetClientRect(hwnd, &mut rc);
                    let side_w = scale(NAV_PANE_W_DIP, dpi);
                    let top_pad = scale(NAV_TOP_PAD_DIP, dpi);
                    let _ = MoveWindow(sidebar, 0, top_pad, side_w, (rc.bottom - top_pad).max(1), true);
                    let _ = MoveWindow(pane, side_w, 0, (rc.right - side_w).max(100), rc.bottom, true);
                }
                relayout_pane_controls();
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                apply_theme_change(hwnd);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam.0 & 0xFFFF) as u32;
                let suggested = if lparam.0 != 0 {
                    // SAFETY: Windows passes `*const RECT` in `lparam` for `WM_DPICHANGED`.
                    Some(unsafe { *(lparam.0 as *const RECT) })
                } else {
                    None
                };
                apply_dpi_change(hwnd, new_dpi, suggested);
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) != 0 {
                    refresh_external();
                }
                LRESULT(0)
            }
            WM_APP_UPDATE_DONE => {
                let res = PENDING_UPDATE_RESULT
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                APP.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut().filter(|s| s.hwnd == hwnd) {
                        st.checking_update = false;
                        if let Some(u) = res {
                            st.update_state = u;
                        }
                    }
                });
                update_dynamic_controls();
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if id == ID_SIDEBAR && code == LBN_SELCHANGE {
                    let Some(sidebar) = APP.with(|cell| cell.borrow().as_ref().filter(|s| s.hwnd == hwnd).map(|s| s.sidebar)) else {
                        return LRESULT(0);
                    };
                    // SAFETY: live sidebar listbox; zero `APP` borrow held.
                    let sel = unsafe { SendMessageW(sidebar, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 };
                    if let Ok(idx) = usize::try_from(sel) {
                        let changed = APP.with(|cell| {
                            let mut g = cell.borrow_mut();
                            let st = g.as_mut().filter(|s| s.hwnd == hwnd)?;
                            if idx < PAGES.len() && idx != st.page {
                                st.page = idx;
                                Some(())
                            } else {
                                None
                            }
                        });
                        if changed.is_some() {
                            rebuild_pane();
                            refresh_external();
                        }
                    }
                    return LRESULT(0);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                // SAFETY: destroys main window; zero `APP` borrow held so WM_DESTROY/WM_NCDESTROY re-entry is safe.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                // SAFETY: exits message loop; zero `APP` borrow held.
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let old_brushes = APP.with(|cell| {
                    let mut g = cell.borrow_mut();
                    let s = g.as_mut().filter(|s| s.hwnd == hwnd)?;
                    s.hwnd = HWND::default();
                    s.sidebar = HWND::default();
                    Some((
                        std::mem::replace(&mut s.input_brush, HBRUSH::default()),
                        std::mem::replace(&mut s.nav_bg_brush, HBRUSH::default()),
                    ))
                });
                if let Some((b1, b2)) = old_brushes {
                    // SAFETY: brushes owned by AppState.
                    unsafe {
                        if !b1.0.is_null() {
                            let _ = DeleteObject(HGDIOBJ(b1.0));
                        }
                        if !b2.0.is_null() {
                            let _ = DeleteObject(HGDIOBJ(b2.0));
                        }
                    }
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

/// Creates the main settings window, owner-drawn sidebar, and scrollable pane without showing them or touching `GWLP_USERDATA`.
fn create_main_windows(hinst: HINSTANCE, dark: bool) -> Option<(HWND, HWND, HWND, HFONT, u32, bool)> {
    register_classes(hinst);
    // SAFETY: Win32 window and child control creation; zero `APP` borrow held.
    unsafe {
        let hwnd = CreateWindowExW(
            Default::default(),
            window_class_name(),
            window_title(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            100,
            100,
            DEFAULT_WIN_W_DIP,
            DEFAULT_WIN_H_DIP,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let _ = MoveWindow(hwnd, scale(100, dpi), scale(100, dpi), scale(DEFAULT_WIN_W_DIP, dpi), scale(DEFAULT_WIN_H_DIP, dpi), false);

        win_paint::set_immersive_dark_mode(hwnd, dark);
        let mica_active = win_paint::enable_mica(hwnd);

        SUBCLASS_UI.with(|c| {
            let mut u = c.get();
            u.dark = dark;
            u.mica_active = mica_active;
            c.set(u);
        });

        let font = create_ui_font(dpi);
        let side_w = scale(NAV_PANE_W_DIP, dpi);
        let top_pad = scale(NAV_TOP_PAD_DIP, dpi);
        let win_h = scale(DEFAULT_WIN_H_DIP, dpi);

        let sidebar = CreateWindowExW(
            Default::default(),
            w!("LISTBOX"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE((LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT | LBS_NOTIFY) as u32),
            0,
            top_pad,
            side_w,
            (win_h - top_pad).max(1),
            Some(hwnd),
            Some(HMENU(ID_SIDEBAR as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !sidebar.0.is_null() {
            let _ = SendMessageW(sidebar, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            let _ = SendMessageW(sidebar, LB_SETITEMHEIGHT, Some(WPARAM(0)), Some(LPARAM(scale(NAV_ITEM_PITCH_DIP, dpi) as isize)));
            let _ = SetWindowSubclass(sidebar, Some(sidebar_subclass_proc), SUBCLASS_ID_SIDEBAR, 0);
            for name in PAGES {
                let w = wide_nul(name);
                let _ = SendMessageW(sidebar, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
            }
            let _ = SendMessageW(sidebar, LB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
        }

        let pane = CreateWindowExW(
            Default::default(),
            w!("ShanjieSettingsPane"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_CLIPCHILDREN,
            side_w,
            0,
            scale(DEFAULT_WIN_W_DIP - NAV_PANE_W_DIP, dpi),
            win_h,
            Some(hwnd),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !pane.0.is_null() {
            win_paint::apply_control_theme(pane, dark, false);
        }
        if !sidebar.0.is_null() {
            win_paint::apply_control_theme(sidebar, dark, false);
        }

        Some((hwnd, sidebar, pane, font, dpi, mica_active))
    }
}

/// Runs the native Win32 ComCtl v6 + Direct2D/Mica six-page settings UI until the window closes.
pub fn run(me: &Facts) {
    // SAFETY: standard Win32 GUI initialization and message loop; all GDI/D2D objects and TLS state cleaned up on exit.
    unsafe {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES | ICC_LINK_CLASS };
        let _ = InitCommonControlsEx(&icc);
        let bp_init = BufferedPaintInit().is_ok();

        let Ok(hmod) = GetModuleHandleW(None) else {
            if bp_init {
                let _ = BufferedPaintUnInit();
            }
            return;
        };
        let hinst = HINSTANCE(hmod.0);
        let dark = reg::is_dark_mode();

        let Some((hwnd, sidebar, pane, font, dpi, mica_active)) = create_main_windows(hinst, dark) else {
            if bp_init {
                let _ = BufferedPaintUnInit();
            }
            return;
        };

        let acg_data_date = read_acg_data_date();
        let models = models::load_installed_models();
        let initial_layout = build_page_layout(&PageLayoutInput {
            page: 0,
            pane_w_dip: DEFAULT_WIN_W_DIP - NAV_PANE_W_DIP,
            acg_data_date: acg_data_date.as_deref(),
            models: &models,
            product_name: product_name(),
            version_str: shanjie_win_proto::APP_VERSION_STR,
        });
        let input_brush = win_paint::solid_brush(palette(dark).input_bg);
        let nav_bg_brush = win_paint::solid_brush(palette(dark).window_fallback);

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                me: rc_facts(me),
                hinst,
                hwnd,
                sidebar,
                pane,
                font,
                dpi,
                dark,
                mica_active,
                page: 0,
                settings: reg::read_settings(),
                update_state: reg::read_update_state(),
                checking_update: false,
                models,
                host_cfg: None,
                diag_empty: true,
                acg_data_date,
                layout: initial_layout,
                pane_children: Vec::new(),
                scroll_y: 0,
                content_h: 0,
                input_brush,
                nav_bg_brush,
            });
        });

        rebuild_pane();
        refresh_external();

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = InvalidateRect(Some(hwnd), None, false);

        let mut msg = MSG::default();
        // `GetMessageW` returns > 0 on message, 0 on WM_QUIT, and -1 on error (never `.as_bool()`!).
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let live_hwnd = APP.with(|cell| cell.borrow().as_ref().map(|s| s.hwnd).filter(|h| !h.0.is_null()));
        if let Some(h) = live_hwnd {
            if IsWindow(Some(h)).as_bool() {
                let _ = DestroyWindow(h);
            }
        }
        let leftover = APP.with(|cell| cell.borrow_mut().take().map(|s| (s.input_brush, s.nav_bg_brush, s.font)));
        if let Some((b1, b2, live_font)) = leftover {
            if !b1.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(b1.0));
            }
            if !b2.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(b2.0));
            }
            if !live_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(live_font.0));
            }
        }
        if bp_init {
            let _ = BufferedPaintUnInit();
        }
        win_paint::shutdown_d2d();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, PeekMessageW, GWLP_USERDATA, PM_REMOVE, WM_QUIT};

    fn make_test_state(me: &Facts, hinst: HINSTANCE, hwnd: HWND, sidebar: HWND, pane: HWND, font: HFONT, dpi: u32, mica_active: bool, settings: Settings) -> AppState {
        let layout = build_page_layout(&PageLayoutInput {
            page: 0,
            pane_w_dip: DEFAULT_WIN_W_DIP - NAV_PANE_W_DIP,
            acg_data_date: None,
            models: &[],
            product_name: product_name(),
            version_str: shanjie_win_proto::APP_VERSION_STR,
        });
        AppState {
            me: rc_facts(me),
            hinst,
            hwnd,
            sidebar,
            pane,
            font,
            dpi,
            dark: false,
            mica_active,
            page: 0,
            settings,
            update_state: UpdateState::default(),
            checking_update: false,
            models: Vec::new(),
            host_cfg: None,
            diag_empty: true,
            acg_data_date: None,
            layout,
            pane_children: Vec::new(),
            scroll_y: 0,
            content_h: 0,
            input_brush: HBRUSH::default(),
            nav_bg_brush: HBRUSH::default(),
        }
    }

    /// Finding 1 regression: main settings window and pane NEVER store pointers in `GWLP_USERDATA`,
    /// and re-entrant `WM_SIZE` (`main_wnd_proc` -> `MoveWindow(pane)` -> `pane_wnd_proc`),
    /// rebuilding all 6 pages, and `WM_CLOSE` -> `DestroyWindow` -> `WM_DESTROY`/`WM_NCDESTROY`
    /// never alias or panic.
    #[test]
    fn settings_windows_use_thread_local_and_leave_gwlp_userdata_zero() {
        let me = token::process_facts().expect("own token");
        // SAFETY: hidden test windows created and destroyed cleanly on this thread.
        unsafe {
            let hinst = HINSTANCE(GetModuleHandleW(None).expect("hmod").0);
            let (hwnd, sidebar, pane, font, dpi, mica_active) = create_main_windows(hinst, false).expect("create hidden settings windows");
            APP.with(|cell| {
                *cell.borrow_mut() = Some(make_test_state(&me, hinst, hwnd, sidebar, pane, font, dpi, mica_active, Settings::default()));
            });

            assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), 0, "main window GWLP_USERDATA must be 0");
            assert_eq!(GetWindowLongPtrW(pane, GWLP_USERDATA), 0, "pane window GWLP_USERDATA must be 0");
            assert_eq!(GetWindowLongPtrW(sidebar, GWLP_USERDATA), 0, "sidebar GWLP_USERDATA must be 0");

            // Exercise re-entrant layout (`main_wnd_proc` WM_SIZE -> MoveWindow(pane) -> `pane_wnd_proc` WM_SIZE).
            let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));

            // Exercise rebuilding all 6 pages (DestroyWindow on old controls + CreateWindowExW on new controls).
            for page in 0..PAGES.len() {
                APP.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.page = page;
                    }
                });
                rebuild_pane();
            }

            // When acg_data_date is None, ID_PACK_ACG_DATE is hidden on page 1 (while ID_PACK_ACG is present).
            APP.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.page = 1;
                }
            });
            rebuild_pane();
            assert!(find_ctrl(ID_PACK_ACG).is_some(), "PackAcg checkbox exists on page 1");
            assert!(find_ctrl(ID_PACK_ACG_DATE).is_none(), "ACG date label hidden when acg_data_date is None");

            // When acg_data_date is Some AND pack_acg is unchecked, ID_PACK_ACG_DATE is still shown and GWLP_USERDATA stays 0.
            APP.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.page = 1;
                    st.settings.pack_acg = false;
                    st.acg_data_date = Some("2026-10-22".to_string());
                }
            });
            rebuild_pane();
            assert!(find_ctrl(ID_PACK_ACG_DATE).is_some(), "ACG date label shown even when PackAcg is unchecked");
            assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), 0);
            assert_eq!(GetWindowLongPtrW(pane, GWLP_USERDATA), 0);

            // Subclassed ToggleSwitch (ID_PREDICTION) still responds to BM_SETCHECK / BM_GETCHECK and leaves GWLP_USERDATA 0.
            let pred_h = find_ctrl(ID_PREDICTION).expect("ID_PREDICTION toggle");
            assert_eq!(GetWindowLongPtrW(pred_h, GWLP_USERDATA), 0);
            let _ = SendMessageW(pred_h, BM_SETCHECK, Some(WPARAM(BST_CHECKED.0 as usize)), Some(LPARAM(0)));
            assert!(is_checked(ID_PREDICTION));
            let _ = SendMessageW(pred_h, BM_SETCHECK, Some(WPARAM(0)), Some(LPARAM(0)));
            assert!(!is_checked(ID_PREDICTION));

            // Sidebar LISTBOX responds to LB_SETCURSEL and notifies main window via LBN_SELCHANGE.
            let _ = SendMessageW(sidebar, LB_SETCURSEL, Some(WPARAM(5)), Some(LPARAM(0)));
            let _ = SendMessageW(hwnd, WM_COMMAND, Some(WPARAM((ID_SIDEBAR) | ((LBN_SELCHANGE as usize) << 16))), Some(LPARAM(sidebar.0 as isize)));
            assert_eq!(APP.with(|cell| cell.borrow().as_ref().map(|s| s.page)), Some(5));
            assert!(find_ctrl(ID_ABOUT_CHECK_NOW).is_some());

            // Exercise WM_PAINT, WM_SETTINGCHANGE, and WM_DPICHANGED (144 dpi) cleanly with zero panic or GWLP_USERDATA leak.
            let _ = SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
            let _ = SendMessageW(pane, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
            let _ = SendMessageW(hwnd, WM_SETTINGCHANGE, Some(WPARAM(0)), Some(LPARAM(0)));
            let dpi_rc = RECT { left: 100, top: 100, right: 100 + scale(DEFAULT_WIN_W_DIP, 144), bottom: 100 + scale(DEFAULT_WIN_H_DIP, 144) };
            let _ = SendMessageW(hwnd, WM_DPICHANGED, Some(WPARAM((144 << 16) | 144)), Some(LPARAM(&dpi_rc as *const RECT as isize)));
            assert_eq!(APP.with(|cell| cell.borrow().as_ref().map(|s| s.dpi)), Some(144));

            // Exercise re-entrant teardown (`WM_CLOSE` -> `DestroyWindow` -> `WM_DESTROY` / `WM_NCDESTROY`).
            let _ = SendMessageW(hwnd, WM_CLOSE, Some(WPARAM(0)), Some(LPARAM(0)));
            // Drain the WM_QUIT posted by WM_DESTROY so other tests on this thread see a clean queue.
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}

            let final_font = APP.with(|cell| {
                let g = cell.borrow();
                assert!(g.as_ref().is_some_and(|s| s.hwnd.0.is_null() && s.pane.0.is_null()));
                g.as_ref().map(|s| s.font).unwrap_or_default()
            });
            APP.with(|cell| {
                *cell.borrow_mut() = None;
            });
            if !final_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(final_font.0));
            }
            win_paint::shutdown_d2d();
        }
    }

    #[test]
    fn acg_manifest_parser_reads_real_file_and_rejects_invalid_inputs() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        let real_acg = repo_root.join("data").join("packs").join("acg.json");
        assert_eq!(read_acg_data_date_from_path(&real_acg).as_deref(), Some("2026-10-22"));

        // Temp directory for bounded-read & missing-file checks.
        let dir = std::env::temp_dir().join(format!("shanjie-settings-acg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test temp dir");

        // 1. Missing file -> None.
        assert_eq!(read_acg_data_date_from_path(&dir.join("missing.json")), None);

        // 2. Directory instead of file -> None.
        let subdir = dir.join("dir.json");
        std::fs::create_dir_all(&subdir).expect("create subdir");
        assert_eq!(read_acg_data_date_from_path(&subdir), None);

        // 3. File strictly > 64 KiB -> None; exact 64 KiB valid JSON -> Some.
        let prefix = r#"{"latest_source_revision":"2026-10-22T12:39:22Z","pad":""#;
        let suffix = r#""}"#;
        let over_path = dir.join("over64k.json");
        let over_pad = "a".repeat(ACG_JSON_MAX_BYTES + 1 - prefix.len() - suffix.len());
        std::fs::write(&over_path, format!("{prefix}{over_pad}{suffix}")).expect("write >64 KiB");
        assert_eq!(read_acg_data_date_from_path(&over_path), None);

        let exact_path = dir.join("exact64k.json");
        let exact_pad = "a".repeat(ACG_JSON_MAX_BYTES - prefix.len() - suffix.len());
        std::fs::write(&exact_path, format!("{prefix}{exact_pad}{suffix}")).expect("write 64 KiB");
        assert_eq!(read_acg_data_date_from_path(&exact_path).as_deref(), Some("2026-10-22"));

        let _ = std::fs::remove_dir_all(&dir);

        // 4. Malformed JSON & nested/string-literal decoys -> None.
        for bad_json in [
            "",
            "not json",
            "[]",
            r#"{"latest_source_revision": "2026-10-22T12:39:22Z""#,
            r#"{"latest_source_revision": "2026-10-22T12:39:22Z",}"#,
            r#"{"latest_source_revision": "2026-10-22T12:39:22Z"} trailing"#,
            r#"{"nested": {"latest_source_revision": "2026-10-22T12:39:22Z"}}"#,
            r#"{"note": "\"latest_source_revision\": \"2026-10-22T12:39:22Z\""}"#,
            r#"{"latest_source_revision": 20261022}"#,
            r#"{"latest_source_revision": null}"#,
        ] {
            assert_eq!(parse_acg_data_date_from_json(bad_json), None, "bad JSON must return None: {bad_json}");
        }

        // 5. Invalid calendar dates, non-UTC, and missing time -> None.
        for bad_ts in [
            "2026-02-30T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-00-10T00:00:00Z",
            "2026-01-00T00:00:00Z",
            "2026-10-22T24:00:00Z",
            "2026-10-22T00:60:00Z",
            "2026-10-22T00:00:60Z",
            "2026-10-22T12:39:22+08:00",
            "2026-10-22T12:39:22-05:00",
            "2026-10-22",
            "2026-10-22 12:39:22Z",
            "2026-10-22T12:39:22z",
        ] {
            let doc = format!(r#"{{"latest_source_revision":"{bad_ts}"}}"#);
            assert_eq!(parse_acg_data_date_from_json(&doc), None, "invalid timestamp must return None: {bad_ts}");
        }

        // 6. Valid UTC boundaries including leap years (2024, 2000) and 23:59:59Z -> YYYY-MM-DD.
        for (ts, want) in [
            ("2024-02-29T23:59:59Z", "2024-02-29"),
            ("2000-02-29T00:00:00Z", "2000-02-29"),
            ("2026-10-06T23:59:59Z", "2026-10-06"),
        ] {
            let doc = format!(r#"{{"latest_source_revision":"{ts}"}}"#);
            assert_eq!(parse_acg_data_date_from_json(&doc).as_deref(), Some(want));
        }
    }

    #[test]
    fn settings_w7_grey_out_half_punct_reset_and_try_box() {
        use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, GWL_STYLE};

        let me = token::process_facts().expect("own token");
        // SAFETY: hidden test windows created and destroyed cleanly on this thread.
        unsafe {
            let hinst = HINSTANCE(GetModuleHandleW(None).expect("hmod").0);
            let (hwnd, sidebar, pane, font, dpi, mica_active) = create_main_windows(hinst, false).expect("create hidden settings windows");
            let mut s = Settings::default();
            s.half_punct = false;
            s.half_punct_mask = 0x07FF_FFFF;
            s.abbreviation = true;
            s.english = true;
            s.rerank = true;
            APP.with(|cell| {
                *cell.borrow_mut() = Some(make_test_state(&me, hinst, hwnd, sidebar, pane, font, dpi, mica_active, s));
            });
            rebuild_pane();

            // Page 0: HalfPunct=0 greys out all 27 checkboxes + reset button; ETen note hidden on Standard.
            assert!(!IsWindowEnabled(find_ctrl(ID_HALF_PUNCT_RESET).unwrap()).as_bool());
            for idx in 0..HALF_PUNCT_ITEMS.len() {
                assert!(!IsWindowEnabled(find_ctrl(ID_HALF_PUNCT_BIT_BASE + idx).unwrap()).as_bool());
            }
            // Bit 7 (`&（Shift+7）`) must have `&` escaped to `&&` so Win32 BUTTON renders `&` literally.
            let amp_idx = HALF_PUNCT_ITEMS.iter().position(|(b, _)| *b == 7).unwrap();
            let amp_h = find_ctrl(ID_HALF_PUNCT_BIT_BASE + amp_idx).unwrap();
            let mut amp_buf = [0u16; 64];
            let amp_len = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(amp_h, &mut amp_buf) as usize;
            assert_eq!(String::from_utf16_lossy(&amp_buf[..amp_len]), "&&（Shift+7）");
            let note_h = find_ctrl(ID_HALF_PUNCT_ETEN_NOTE).unwrap();
            assert_eq!(GetWindowLongPtrW(note_h, GWL_STYLE) as u32 & WS_VISIBLE.0, 0, "ETen note hidden on Standard");

            // Turn HalfPunct on + switch to ETen: bits 22 ('=') and 26 ('\'') greyed, other 25 enabled, ETen note shown, mask preserved.
            APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut().unwrap();
                st.settings.half_punct = true;
                st.settings.layout = 1;
            });
            update_dynamic_controls();
            assert!(IsWindowEnabled(find_ctrl(ID_HALF_PUNCT_RESET).unwrap()).as_bool());
            assert_ne!(GetWindowLongPtrW(note_h, GWL_STYLE) as u32 & WS_VISIBLE.0, 0, "ETen note shown on ETen");
            for (idx, (bit, _)) in HALF_PUNCT_ITEMS.iter().enumerate() {
                let en = IsWindowEnabled(find_ctrl(ID_HALF_PUNCT_BIT_BASE + idx).unwrap()).as_bool();
                assert_eq!(en, *bit != 22 && *bit != 26, "bit {bit} enable on ETen");
            }

            // Reset button restores HALF_PUNCT_DEFAULT_MASK (0x006099FF) and updates checkbox checks.
            let (checks, restored_mask) = APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut().unwrap();
                st.settings.half_punct_mask = HALF_PUNCT_DEFAULT_MASK;
                let checks: Vec<(HWND, bool)> = HALF_PUNCT_ITEMS
                    .iter()
                    .enumerate()
                    .map(|(idx, (bit, _))| {
                        let h = st.pane_children.iter().find(|(cid, _, _)| *cid == ID_HALF_PUNCT_BIT_BASE + idx).unwrap().2;
                        (h, (HALF_PUNCT_DEFAULT_MASK >> u32::from(*bit)) & 1 == 1)
                    })
                    .collect();
                (checks, st.settings.half_punct_mask)
            });
            assert_eq!(restored_mask, 0x0060_99FF);
            for (h, want) in checks {
                let _ = SendMessageW(h, BM_SETCHECK, Some(WPARAM(if want { BST_CHECKED.0 as usize } else { 0 })), Some(LPARAM(0)));
            }
            for (idx, (bit, _)) in HALF_PUNCT_ITEMS.iter().enumerate() {
                assert_eq!(is_checked(ID_HALF_PUNCT_BIT_BASE + idx), (0x0060_99FFu32 >> u32::from(*bit)) & 1 == 1);
            }

            // Page 1: ETen greys fuzzy bit 4 & English group; Prediction=0 greys Abbreviation (preserving value); Demote=0 greys Rerank/RerankLevel; try-box exists.
            APP.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut().unwrap();
                st.page = 1;
                st.settings.prediction = false;
                st.settings.demote_sensitive = false;
                st.settings.layout = 1;
            });
            rebuild_pane();

            assert!(!IsWindowEnabled(find_ctrl(ID_ABBREVIATION).unwrap()).as_bool(), "Prediction=0 greys Abbreviation");
            assert!(is_checked(ID_ABBREVIATION), "Abbreviation value preserved while greyed");
            assert!(!IsWindowEnabled(find_ctrl(ID_FUZZY_BASE + 4).unwrap()).as_bool(), "ETen greys fuzzy bit 4");
            for bit in [0usize, 1, 2, 3, 5] {
                assert!(IsWindowEnabled(find_ctrl(ID_FUZZY_BASE + bit).unwrap()).as_bool(), "fuzzy bit {bit} stays enabled on ETen");
            }
            for id in [ID_ENGLISH, ID_ENGLISH_KEY_ORDER, ID_ENGLISH_REV_GUARD, ID_ENGLISH_OVERWRITE] {
                assert!(!IsWindowEnabled(find_ctrl(id).unwrap()).as_bool(), "ETen greys English control {id}");
            }
            assert!(!IsWindowEnabled(find_ctrl(ID_RERANK).unwrap()).as_bool(), "DemoteSensitive=0 greys Rerank");
            assert!(!IsWindowEnabled(find_ctrl(ID_RERANK_LEVEL).unwrap()).as_bool(), "DemoteSensitive=0 greys RerankLevel");
            assert!(find_ctrl(ID_ABBREVIATION_TRY).is_some(), "Abbreviation try-box EDIT control exists");
            assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), 0);
            assert_eq!(GetWindowLongPtrW(pane, GWLP_USERDATA), 0);

            let _ = SendMessageW(hwnd, WM_CLOSE, Some(WPARAM(0)), Some(LPARAM(0)));
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}
            APP.with(|cell| {
                *cell.borrow_mut() = None;
            });
            if !font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            win_paint::shutdown_d2d();
        }
    }

    #[test]
    fn rerank_level_control_respects_rerank_levels_mask() {
        let cfg_with = |mask: u8| Some(ClientConfig { rerank_levels_mask: mask, ..ClientConfig::default() });
        // Disabled when host not connected, mask == 0 (no small model), or mask == 2 (v1/v2 standard only).
        assert!(!rerank_level_control_enabled(true, true, None));
        assert!(!rerank_level_control_enabled(true, true, cfg_with(0)));
        assert!(!rerank_level_control_enabled(true, true, cfg_with(2)));
        // Enabled when mask == 7 (all 3 levels) and both DemoteSensitive and Rerank are on.
        assert!(rerank_level_control_enabled(true, true, cfg_with(7)));
        assert!(!rerank_level_control_enabled(false, true, cfg_with(7)));
        assert!(!rerank_level_control_enabled(true, false, cfg_with(7)));
    }

    #[test]
    fn app_profiles_upsert_validates_ascii_and_enforces_256_cap() {
        let mut map = BTreeMap::new();
        assert_eq!(validate_and_upsert_app_profile(&mut map, "  Notepad.EXE  ", 0).as_deref(), Ok("notepad.exe"));
        assert_eq!(map.get("notepad.exe"), Some(&0));
        // Updating existing entry works.
        assert_eq!(validate_and_upsert_app_profile(&mut map, "notepad.exe", 1).as_deref(), Ok("notepad.exe"));
        assert_eq!(map.get("notepad.exe"), Some(&1));
        // Invalid names rejected.
        for bad in ["", " ", "..", ".", "a b.exe", r"C:\notepad.exe", "中文.exe", &"a".repeat(129)] {
            assert!(validate_and_upsert_app_profile(&mut map, bad, 0).is_err(), "{bad:?} must be rejected");
        }
        // Fill up to 256 cap.
        for i in 0..255 {
            assert!(validate_and_upsert_app_profile(&mut map, &format!("app{i:03}.exe"), 0).is_ok());
        }
        assert_eq!(map.len(), APP_PROFILES_MAX);
        // 257th distinct entry rejected; updating an existing entry at 256 still succeeds.
        assert!(validate_and_upsert_app_profile(&mut map, "overflow.exe", 0).is_err());
        assert_eq!(validate_and_upsert_app_profile(&mut map, "notepad.exe", 0).as_deref(), Ok("notepad.exe"));
    }
}
