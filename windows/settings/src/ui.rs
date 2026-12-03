//! Native Win32 Common Controls v6 six-page settings window (WIN-W1 §1.4).
//!
//! Six pages matching the macOS settings structure (一般、選字、外觀、選字記憶、診斷、關於):
//! left native `LISTBOX` navigation + right scrollable pane of native Win32 controls.
//! Every edit writes directly to HKCU via `reg::write_dword` (anti-symlink), triggering
//! the resident host's debounced hot-reload.
//!
//! Soundness & security invariants (Finding 1):
//! - All window state lives in `thread_local! { RefCell<Option<AppState>> }`, matched strictly by
//!   `HWND` — never stored as a raw pointer in `GWLP_USERDATA`.
//! - Every `RefCell` borrow is dropped BEFORE any Win32 call that can synchronously dispatch
//!   messages (`CreateWindowExW`, `DestroyWindow`, `MoveWindow`, `SendMessageW`, `TaskDialog`,
//!   `show_diag_preview`, `ScrollWindowEx`, `SetScrollInfo`, `EnableWindow`, `SetWindowTextW`,
//!   `ShowWindow`, `ShellExecuteW`), so re-entrant callbacks can never alias or panic.

use crate::clear_offline;
use crate::diag_ui;
use crate::guard;
use crate::models::{self, ModelRow};
use crate::pipe::{self, ClearPipeResult};
use crate::reg;
use crate::token::{self, Facts};
use crate::updater::{self, UpdateState, UpdateStatus};
use shanjie_win_proto::settings::{self, Settings, APP_PROFILES_MAX, APP_PROFILE_NAME_MAX, HALF_PUNCT_DEFAULT_MASK, HALF_PUNCT_ITEMS};
use shanjie_win_proto::{ClientConfig, LEARNING_STATUS_CANNOT_SAVE, LEARNING_STATUS_UNAVAILABLE};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io::Read;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, Once};
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, GetSysColor, GetSysColorBrush, InvalidateRect, SetBkMode, SetTextColor, COLOR_3DFACE, COLOR_GRAYTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, HDC, HFONT,
    HGDIOBJ, TRANSPARENT,
};
use windows::Win32::Security::TOKEN_QUERY;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetScrollInfo, TaskDialog, TaskDialogIndirect, BST_CHECKED, EM_SETCUEBANNER, ICC_LINK_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, TASKDIALOGCONFIG,
    TASKDIALOG_BUTTON, TDCBF_OK_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClientRect, GetDlgCtrlID, GetMessageW, GetScrollInfo, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, LoadCursorW, LoadImageW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW, ScrollWindowEx, SendMessageW, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CBN_SELCHANGE, CBS_AUTOHSCROLL, CBS_DROPDOWN, CBS_DROPDOWNLIST,
    CB_ADDSTRING, CB_GETCURSEL, CB_LIMITTEXT, CB_RESETCONTENT, CB_SETCURSEL, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, HICON, HMENU, IDCANCEL, IDC_ARROW, IDYES, IMAGE_ICON, LBN_DBLCLK, LBN_SELCHANGE, LBS_NOTIFY,
    LB_ADDSTRING, LB_GETCURSEL, LB_GETTEXT, LB_GETTEXTLEN, LB_RESETCONTENT, LB_SETCURSEL, LR_DEFAULTCOLOR, LR_SHARED, MSG, NONCLIENTMETRICSW, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBTRACK, SB_VERT,
    SCROLLBAR_COMMAND, SCROLLINFO, SIF_ALL, SIF_POS, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SPI_GETNONCLIENTMETRICS, SW_HIDE, SW_INVALIDATE, SW_SCROLLCHILDREN, SW_SHOW, SW_SHOWNORMAL,
    SYSTEM_METRICS_INDEX, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY, WM_MOUSEWHEEL, WM_NCDESTROY, WM_SETFONT, WM_SIZE,
    WM_VSCROLL, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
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

const PAGES: [&str; 6] = ["一般", "選字", "外觀", "選字記憶", "診斷", "關於"];

// Control IDs
const ID_SIDEBAR: usize = 100;
const ID_KEY_SCHEME: usize = 201;
const ID_LAYOUT: usize = 202;
const ID_PUNCT_LAYOUT: usize = 203;
const ID_HALF_PUNCT: usize = 204;
const ID_HALF_PUNCT_RESET: usize = 205;
const ID_PROFILE_MODE: usize = 206;
const ID_APP_PROFILES_LIST: usize = 207;
const ID_APP_PROFILES_REMOVE: usize = 208;
const ID_HALF_PUNCT_ETEN_NOTE: usize = 209;
const ID_APP_PROFILES_INPUT: usize = 210;
const ID_APP_PROFILES_ADD_MODE: usize = 211;
const ID_APP_PROFILES_ADD: usize = 212;
const ID_APP_PROFILES_TOGGLE: usize = 213;
const ID_APP_PROFILES_REFRESH: usize = 214;
const ID_APP_PROFILES_HINT: usize = 215;
const ID_HALF_PUNCT_BIT_BASE: usize = 220; // 220..=246 (27 bits)

const ID_PREDICTION: usize = 301;
const ID_BROWSER_FIRST: usize = 302;
const ID_ABBREVIATION: usize = 303;
const ID_ENGLISH: usize = 304;
const ID_ENGLISH_REV_GUARD: usize = 305;
const ID_ENGLISH_KEY_ORDER: usize = 306;
const ID_ENGLISH_OVERWRITE: usize = 307;
const ID_SHIFT_TOGGLE: usize = 308;
const ID_SHIFT_SIDE: usize = 309;
const ID_CJK_SPACING: usize = 310;
const ID_DEMOTE_SENSITIVE: usize = 311;
const ID_RERANK: usize = 312;
const ID_RERANK_LEVEL: usize = 313;
const ID_PACK_ACG: usize = 314;
const ID_PACK_QUOTES: usize = 315;
const ID_PACK_IT: usize = 316;
const ID_PACK_MEME: usize = 317;
const ID_PACK_BEAUTY: usize = 318;
const ID_PACK_ACG_DATE: usize = 319;
const ID_FUZZY_BASE: usize = 320; // 320..=325 (6 bits)
const ID_TONE3_SANDHI: usize = 326;
const ID_ABBREVIATION_TRY: usize = 327;

const ID_CAND_VERTICAL: usize = 401;

const ID_MEMORY_STATUS: usize = 501;
const ID_MEMORY_CLEAR: usize = 502;

const ID_DIAG_LOG: usize = 601;
const ID_DIAG_COPY: usize = 602;

const ID_ABOUT_WEBSITE: usize = 701;
const ID_ABOUT_AUTO_CHECK: usize = 702;
const ID_ABOUT_NOTIFY: usize = 703;
const ID_ABOUT_UPDATE_STATUS: usize = 704;
const ID_ABOUT_CHECK_NOW: usize = 705;
const ID_ABOUT_DOWNLOAD: usize = 706;

const WM_APP_UPDATE_DONE: u32 = WM_APP + 10;

/// Result handoff from background manual update-check thread to the UI thread (zero raw pointers).
static PENDING_UPDATE_RESULT: Mutex<Option<UpdateState>> = Mutex::new(None);

struct AppState {
    me: Rc<Facts>,
    hinst: HINSTANCE,
    hwnd: HWND,
    sidebar: HWND,
    pane: HWND,
    font: HFONT,
    dark: bool,
    page: usize,
    settings: Settings,
    update_state: UpdateState,
    checking_update: bool,
    models: Vec<ModelRow>,
    host_cfg: Option<ClientConfig>,
    diag_empty: bool,
    acg_data_date: Option<String>,
    pane_children: Vec<(usize, HWND)>,
    scroll_y: i32,
    content_h: i32,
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

fn scale(v: i32, dpi: u32) -> i32 {
    (v * dpi as i32 + 48) / 96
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

pub(crate) unsafe fn load_shared_app_icon(hinst: HINSTANCE, cx_metric: SYSTEM_METRICS_INDEX, cy_metric: SYSTEM_METRICS_INDEX) -> HICON {
    // SAFETY: `MAKEINTRESOURCEW(1)` loads shared icon from `RT_GROUP_ICON` ID 1.
    unsafe {
        let cx = GetSystemMetrics(cx_metric);
        let cy = GetSystemMetrics(cy_metric);
        LoadImageW(Some(hinst), PCWSTR(1usize as *const u16), IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR | LR_SHARED)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    }
}

fn register_classes(hinst: HINSTANCE) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain window class registration.
        unsafe {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let h_icon = load_shared_app_icon(hinst, SM_CXICON, SM_CYICON);
            let h_icon_sm = load_shared_app_icon(hinst, SM_CXSMICON, SM_CYSMICON);
            let main_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(main_wnd_proc),
                hInstance: hinst,
                hIcon: h_icon,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_3DFACE),
                lpszClassName: window_class_name(),
                hIconSm: h_icon_sm,
                ..Default::default()
            };
            let _ = RegisterClassExW(&main_cls);

            let pane_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(pane_wnd_proc),
                hInstance: hinst,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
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
// ---- Pure child-control builders (called with ZERO `APP` borrow held) ----

struct PaneBuilder {
    pane: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    children: Vec<(usize, HWND)>,
}

impl PaneBuilder {
    fn add_label(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) {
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
            self.children.push((id, h));
        }
    }

    fn add_checkbox(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize, checked: bool) {
        // Win32 BUTTON controls interpret single `&` as an accelerator mnemonic prefix, erasing it
        // (e.g. `&（Shift+7）` renders as `_（Shift+7）`). Double `&` so literal ampersands render.
        let escaped = text.replace('&', "&&");
        let wt = wide_nul(&escaped);
        // SAFETY: child checkbox control; zero `APP` borrow held.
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
            self.children.push((id, h));
        }
    }

    fn add_button(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) {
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
            self.children.push((id, h));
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
                for item in items {
                    let w = wide_nul(item);
                    let _ = SendMessageW(h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
                }
                let _ = SendMessageW(h, CB_SETCURSEL, Some(WPARAM(selected.min(items.len().saturating_sub(1)))), Some(LPARAM(0)));
            }
            self.children.push((id, h));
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
                let _ = SendMessageW(h, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(wc.as_ptr() as isize)));
            }
            self.children.push((id, h));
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
                let _ = SendMessageW(h, CB_LIMITTEXT, Some(WPARAM(APP_PROFILE_NAME_MAX)), Some(LPARAM(0)));
                for item in items {
                    let w = wide_nul(item);
                    let _ = SendMessageW(h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
                }
            }
            self.children.push((id, h));
        }
    }
}

// ---- Borrow-safe UI operations (every Win32 call executes AFTER dropping `APP` borrow) ----

fn find_ctrl(id: usize) -> Option<HWND> {
    APP.with(|cell| cell.borrow().as_ref()?.pane_children.iter().find(|(cid, _)| *cid == id).map(|(_, h)| *h))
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
            if let Some((_, h)) = st.pane_children.iter().find(|(cid, _)| *cid == id) {
                enables.push((*h, on));
            }
        };
        // Page 0: General
        push(ID_HALF_PUNCT_RESET, s.half_punct);
        for (idx, (bit, _)) in HALF_PUNCT_ITEMS.iter().enumerate() {
            let eten_blocked = s.layout == 1 && (*bit == 22 || *bit == 26);
            push(ID_HALF_PUNCT_BIT_BASE + idx, s.half_punct && !eten_blocked);
        }
        let eten_note = st.pane_children.iter().find(|(cid, _)| *cid == ID_HALF_PUNCT_ETEN_NOTE).map(|(_, h)| (*h, s.layout == 1));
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
        let mem_label = st.pane_children.iter().find(|(cid, _)| *cid == ID_MEMORY_STATUS).map(|(_, h)| (*h, memory_status_text(st.host_cfg)));
        // Page 4: Diagnostics
        push(ID_DIAG_COPY, s.diag_log && !st.diag_empty);
        // Page 5: About / Updates
        push(ID_ABOUT_NOTIFY, st.update_state.auto_check);
        push(ID_ABOUT_CHECK_NOW, !st.checking_update);
        let upd_label = st
            .pane_children
            .iter()
            .find(|(cid, _)| *cid == ID_ABOUT_UPDATE_STATUS)
            .map(|(_, h)| (*h, update_status_text(&st.update_state, st.checking_update)));
        let dl_btn = st
            .pane_children
            .iter()
            .find(|(cid, _)| *cid == ID_ABOUT_DOWNLOAD)
            .map(|(_, h)| (*h, download_button_text(&st.update_state)));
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
        }
    }
}

fn rebuild_pane() {
    let Some((me, hwnd, pane, hinst, font, page, s, update_state, checking_update, models_list, host_cfg, acg_data_date, old_children)) = APP.with(|cell| {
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
            st.page,
            st.settings.clone(),
            st.update_state.clone(),
            st.checking_update,
            st.models.clone(),
            st.host_cfg,
            st.acg_data_date.clone(),
            old,
        ))
    }) else {
        return;
    };

    // Destroy old child controls with zero `APP` borrow held.
    for (_, h) in old_children {
        // SAFETY: child window created on `pane`.
        unsafe {
            let _ = DestroyWindow(h);
        }
    }

    // SAFETY: live window.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let pad = scale(16, dpi);
    let row = scale(28, dpi);
    let chk_h = scale(24, dpi);
    let lbl_w = scale(150, dpi);
    let ctl_x = pad + lbl_w + scale(8, dpi);
    let ctl_w = scale(180, dpi);
    let full_w = scale(420, dpi);
    let mut y = pad;

    let mut b = PaneBuilder { pane, hinst, font, children: Vec::new() };

    match page {
        0 => {
            // 一般頁
            b.add_label("鍵盤", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_label("按鍵習慣：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
            b.add_combo(&["Mac", "微軟注音"], usize::from(s.key_scheme.min(1)), ctl_x, y, ctl_w, scale(120, dpi), ID_KEY_SCHEME);
            y += row + scale(4, dpi);

            b.add_label("鍵盤排列：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
            b.add_combo(&["標準", "倚天"], usize::from(s.layout.min(1)), ctl_x, y, ctl_w, scale(120, dpi), ID_LAYOUT);
            y += row + scale(4, dpi);

            b.add_label("標點排列：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
            b.add_combo(&["蘋果", "小麥"], usize::from(s.punct_layout.min(1)), ctl_x, y, ctl_w, scale(120, dpi), ID_PUNCT_LAYOUT);
            y += row + scale(8, dpi);

            b.add_checkbox("部分符號使用半形", pad, y, scale(200, dpi), chk_h, ID_HALF_PUNCT, s.half_punct);
            b.add_button("恢復預設", pad + scale(210, dpi), y, scale(110, dpi), chk_h, ID_HALF_PUNCT_RESET);
            y += row + scale(4, dpi);

            let col_w = scale(205, dpi);
            let groups: [(&str, usize, usize); 3] = [
                ("程式與指令", 0, 14),
                ("括號與引號", 14, 23),
                ("中文句讀鍵位", 23, 27),
            ];
            for (title, start, end) in groups {
                b.add_label(title, pad + scale(12, dpi), y, full_w, scale(20, dpi), 0);
                y += scale(22, dpi);
                let slice = &HALF_PUNCT_ITEMS[start..end];
                for (offset, (bit, label)) in slice.iter().enumerate() {
                    let idx = start + offset;
                    let col = (offset % 2) as i32;
                    let cx = pad + scale(12, dpi) + col * col_w;
                    let on = (s.half_punct_mask >> u32::from(*bit)) & 1 == 1;
                    b.add_checkbox(label, cx, y, col_w - scale(8, dpi), chk_h, ID_HALF_PUNCT_BIT_BASE + idx, on);
                    if col == 1 || offset + 1 == slice.len() {
                        y += scale(24, dpi);
                    }
                }
                y += scale(4, dpi);
            }
            b.add_label("倚天排列下 '、= 為注音鍵，維持注音。", pad + scale(12, dpi), y, full_w, scale(22, dpi), ID_HALF_PUNCT_ETEN_NOTE);
            y += scale(26, dpi);

            b.add_label("聊天／書面", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_label("切換方式：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
            b.add_combo(&["依 App 自動", "一律聊天", "一律書面"], usize::from(s.profile_mode.min(2)), ctl_x, y, ctl_w, scale(120, dpi), ID_PROFILE_MODE);
            y += row + scale(8, dpi);

            b.add_label("個別設定的 App（於「依 App 自動」時生效，最多 256 筆）：", pad, y, full_w, chk_h, 0);
            y += scale(24, dpi);
            let running = enumerate_same_user_running_apps(&me);
            let in_w = scale(185, dpi);
            let mode_x = pad + in_w + scale(6, dpi);
            let mode_w = scale(75, dpi);
            let add_x = mode_x + mode_w + scale(6, dpi);
            let add_w = scale(68, dpi);
            let ref_x = add_x + add_w + scale(6, dpi);
            let ref_w = scale(68, dpi);
            b.add_editable_combo(&running, pad, y, in_w, scale(160, dpi), ID_APP_PROFILES_INPUT);
            b.add_combo(&["聊天", "書面"], 0, mode_x, y, mode_w, scale(100, dpi), ID_APP_PROFILES_ADD_MODE);
            b.add_button("加入", add_x, y, add_w, scale(26, dpi), ID_APP_PROFILES_ADD);
            b.add_button("重整", ref_x, y, ref_w, scale(26, dpi), ID_APP_PROFILES_REFRESH);
            y += scale(30, dpi);
            b.add_label("", pad, y, full_w, scale(20, dpi), ID_APP_PROFILES_HINT);
            y += scale(22, dpi);
            // SAFETY: child listbox for per-app profiles; zero `APP` borrow held.
            let lb = unsafe {
                CreateWindowExW(
                    Default::default(),
                    w!("LISTBOX"),
                    PCWSTR::null(),
                    WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
                    pad,
                    y,
                    full_w,
                    scale(96, dpi),
                    Some(pane),
                    Some(HMENU(ID_APP_PROFILES_LIST as *mut c_void)),
                    Some(hinst),
                    None,
                )
                .unwrap_or_default()
            };
            if !lb.0.is_null() {
                // SAFETY: live listbox.
                unsafe {
                    let _ = SendMessageW(lb, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                    for (app, mode) in &s.app_profiles {
                        let tag = if *mode == 0 { "聊天" } else { "書面" };
                        let line = wide_nul(&format!("{app}\t({tag})"));
                        let _ = SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(line.as_ptr() as isize)));
                    }
                }
                b.children.push((ID_APP_PROFILES_LIST, lb));
            }
            y += scale(102, dpi);
            b.add_button("切換聊天／書面", pad, y, scale(140, dpi), scale(28, dpi), ID_APP_PROFILES_TOGGLE);
            b.add_button("移除選取的 App", pad + scale(150, dpi), y, scale(140, dpi), scale(28, dpi), ID_APP_PROFILES_REMOVE);
            y += scale(36, dpi);
        }
        1 => {
            // 選字頁
            b.add_label("選字", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_checkbox("即時預測", pad, y, full_w, chk_h, ID_PREDICTION, s.prediction);
            y += row;
            b.add_checkbox("在瀏覽器裡，第一個字不顯示預測", pad + scale(16, dpi), y, full_w, chk_h, ID_BROWSER_FIRST, s.browser_first_syllable);
            y += row;
            b.add_checkbox("可省略韻母", pad + scale(16, dpi), y, full_w, chk_h, ID_ABBREVIATION, s.abbreviation);
            y += row;
            b.add_label(
                "只打聲母、不打聲調也能從預測列選詞，例如下面幾行。開著時中英混打不作用。",
                pad + scale(32, dpi),
                y,
                full_w - scale(32, dpi),
                scale(36, dpi),
                0,
            );
            y += scale(38, dpi);
            for line in ["ㄇ ㄊ → 明天", "ㄇ ㄅ ㄈ → 沒辦法", "ㄗㄨㄟ ㄐㄧㄣ → 最近"] {
                b.add_label(line, pad + scale(32, dpi), y, full_w - scale(32, dpi), scale(20, dpi), 0);
                y += scale(20, dpi);
            }
            y += scale(4, dpi);
            b.add_edit("在這裡試打", pad + scale(32, dpi), y, full_w - scale(32, dpi), scale(26, dpi), ID_ABBREVIATION_TRY);
            y += scale(34, dpi);

            b.add_checkbox("中英混打", pad, y, full_w, chk_h, ID_ENGLISH, s.english);
            y += row;
            b.add_checkbox("快打時鍵序顛倒不當英文", pad + scale(16, dpi), y, full_w, chk_h, ID_ENGLISH_REV_GUARD, s.english_reversal_guard);
            y += row;
            b.add_checkbox("依按鍵順序判斷英文", pad + scale(16, dpi), y, full_w, chk_h, ID_ENGLISH_KEY_ORDER, s.english_key_order);
            y += row;
            b.add_checkbox("重打同一個位置算英文", pad + scale(16, dpi), y, full_w, chk_h, ID_ENGLISH_OVERWRITE, s.english_overwrite);
            y += row + scale(4, dpi);

            b.add_checkbox("單按 Shift 切換中英", pad, y, full_w, chk_h, ID_SHIFT_TOGGLE, s.shift_toggle);
            y += row;
            b.add_label("Shift 鍵位置：", pad + scale(16, dpi), y + scale(3, dpi), lbl_w - scale(16, dpi), chk_h, 0);
            b.add_combo(&["兩側皆可", "右 Shift", "左 Shift"], usize::from(s.shift_side.min(2)), ctl_x, y, ctl_w, scale(120, dpi), ID_SHIFT_SIDE);
            y += row + scale(4, dpi);

            b.add_checkbox("中英文之間自動加空格", pad, y, full_w, chk_h, ID_CJK_SPACING, s.cjk_spacing);
            y += row;
            b.add_checkbox("避免把敏感字詞排在前面", pad, y, full_w, chk_h, ID_DEMOTE_SENSITIVE, s.demote_sensitive);
            y += row;
            b.add_checkbox("語意校正", pad, y, full_w, chk_h, ID_RERANK, s.rerank);
            y += row;
            b.add_label("語意校正強度：", pad + scale(16, dpi), y + scale(3, dpi), lbl_w - scale(16, dpi), chk_h, 0);
            b.add_combo(&["保守", "標準", "積極"], usize::from(s.rerank_level.min(2)), ctl_x, y, ctl_w, scale(120, dpi), ID_RERANK_LEVEL);
            y += row + scale(10, dpi);

            b.add_label("詞包", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_checkbox("動漫與遊戲詞", pad, y, full_w, chk_h, ID_PACK_ACG, s.pack_acg);
            if let Some(date) = &acg_data_date {
                y += chk_h;
                b.add_label(&format!("資料更新至 {date}（維基百科）"), pad + scale(18, dpi), y, full_w - scale(18, dpi), scale(20, dpi), ID_PACK_ACG_DATE);
                y += scale(22, dpi);
            } else {
                y += row;
            }
            b.add_checkbox("經典台詞", pad, y, full_w, chk_h, ID_PACK_QUOTES, s.pack_quotes);
            y += row;
            b.add_checkbox("資訊與 AI 詞", pad, y, full_w, chk_h, ID_PACK_IT, s.pack_it);
            y += row;
            b.add_checkbox("迷因與實況用語", pad, y, full_w, chk_h, ID_PACK_MEME, s.pack_meme);
            y += row;
            b.add_checkbox("美妝與保養詞", pad, y, full_w, chk_h, ID_PACK_BEAUTY, s.pack_beauty);
            y += row + scale(10, dpi);

            b.add_label("模糊輸入", pad, y, full_w, chk_h, 0);
            y += row;
            for (bit, label) in [(0, "ㄣ／ㄥ"), (1, "ㄓ／ㄗ"), (2, "ㄔ／ㄘ"), (3, "ㄕ／ㄙ"), (4, "鄰鍵打錯"), (5, "單一注音打錯")] {
                let on = (s.fuzzy_flags >> bit) & 1 == 1;
                b.add_checkbox(label, pad, y, full_w, chk_h, ID_FUZZY_BASE + bit as usize, on);
                y += row;
            }
            b.add_checkbox("變調與口語讀音", pad, y, full_w, chk_h, ID_TONE3_SANDHI, s.tone3_sandhi);
            y += row + scale(8, dpi);
        }
        2 => {
            // 外觀頁
            b.add_label("外觀", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_label("候選窗方向：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
            b.add_combo(&["橫排", "直排"], usize::from(s.candidate_vertical), ctl_x, y, ctl_w, scale(120, dpi), ID_CAND_VERTICAL);
            y += row + scale(12, dpi);
            b.add_label("Windows 版候選窗採純色淺／深主題，自動跟隨系統外觀。", pad, y, full_w, scale(40, dpi), 0);
            y += scale(48, dpi);
        }
        3 => {
            // 選字記憶頁 (WIN-W4 §1.4)
            b.add_label("選字記憶", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_label(memory_status_text(host_cfg), pad, y, full_w, scale(36, dpi), ID_MEMORY_STATUS);
            y += scale(40, dpi);
            b.add_label(
                "選字記憶僅存放於本機使用者目錄（%LOCALAPPDATA%），不會漫遊或上傳；清除不會影響 Windows 備份或陰影複製中的歷史副本。",
                pad,
                y,
                full_w,
                scale(52, dpi),
                0,
            );
            y += scale(60, dpi);
            b.add_button("清除選字記憶…", pad, y, scale(150, dpi), scale(30, dpi), ID_MEMORY_CLEAR);
            y += scale(40, dpi);
        }
        4 => {
            // 診斷頁
            b.add_label("診斷", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_checkbox("記錄偶發問題的診斷資料", pad, y, full_w, chk_h, ID_DIAG_LOG, s.diag_log);
            y += row + scale(4, dpi);
            b.add_label(
                "只存在這台電腦的記憶體裡，不會自動送出，也不記你打的字。切換開關或結束常駐程序時會立刻清空。",
                pad,
                y,
                full_w,
                scale(48, dpi),
                0,
            );
            y += scale(56, dpi);
            b.add_button("複製診斷紀錄…", pad, y, scale(150, dpi), scale(30, dpi), ID_DIAG_COPY);
            y += scale(40, dpi);
        }
        _ => {
            // 關於頁 (WIN-W9 §1.6)
            b.add_label(product_name(), pad, y, full_w, chk_h, 0);
            y += row;
            let ver = shanjie_win_proto::APP_VERSION_STR;
            b.add_label(&format!("版本：{ver}"), pad, y, full_w, chk_h, 0);
            y += row + scale(8, dpi);

            // 更新區塊
            b.add_label("更新", pad, y, full_w, chk_h, 0);
            y += row;
            b.add_checkbox("自動檢查更新", pad, y, full_w, chk_h, ID_ABOUT_AUTO_CHECK, update_state.auto_check);
            y += row;
            b.add_checkbox("有新版本時顯示系統通知", pad + scale(16, dpi), y, full_w, chk_h, ID_ABOUT_NOTIFY, update_state.notify);
            y += row + scale(4, dpi);
            b.add_label(&update_status_text(&update_state, checking_update), pad, y, full_w, chk_h, ID_ABOUT_UPDATE_STATUS);
            y += row + scale(4, dpi);
            b.add_button("立即檢查更新", pad, y, scale(140, dpi), scale(30, dpi), ID_ABOUT_CHECK_NOW);
            let dl_text = download_button_text(&update_state).unwrap_or_else(|| "前往下載".to_owned());
            b.add_button(&dl_text, pad + scale(152, dpi), y, scale(160, dpi), scale(30, dpi), ID_ABOUT_DOWNLOAD);
            y += scale(42, dpi);

            // 模型表（models.tsv）
            b.add_label("語言模型（data\\models.tsv）", pad, y, full_w, chk_h, 0);
            y += row;
            if models_list.is_empty() {
                b.add_label("未找到 data\\models.tsv。", pad, y, full_w, chk_h, 0);
                y += row;
            } else {
                for m in &models_list {
                    let short_hash = &m.sha256[..8.min(m.sha256.len())];
                    let line = format!("{}  {}  {}  ({})", m.code, m.role, m.file, short_hash);
                    b.add_label(&line, pad + scale(8, dpi), y, full_w, scale(22, dpi), 0);
                    y += scale(24, dpi);
                }
            }
            y += scale(10, dpi);

            b.add_label("程式以 Apache-2.0 授權釋出；詞庫與模型的授權與出處位於安裝資料夾的 LICENSES。", pad, y, full_w, scale(48, dpi), 0);
            y += scale(56, dpi);
            b.add_button("開啟網站（bopomola.dev）", pad, y, scale(240, dpi), scale(30, dpi), ID_ABOUT_WEBSITE);
            y += scale(40, dpi);
        }
    }

    let content_h = y + pad;
    let new_children = b.children;
    APP.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut().filter(|st| st.hwnd == hwnd && st.pane == pane) {
            st.pane_children = new_children;
            st.content_h = content_h;
        }
    });
    update_pane_scroll();
    update_dynamic_controls();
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
                        let h = st.pane_children.iter().find(|(cid, _)| *cid == ID_HALF_PUNCT_BIT_BASE + idx)?.1;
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
            // SAFETY: live combobox text query; zero `APP` borrow held.
            let raw = unsafe {
                let len = GetWindowTextLengthW(input_h);
                if len <= 0 || len > 512 {
                    String::new()
                } else {
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = GetWindowTextW(input_h, &mut buf);
                    if got > 0 {
                        String::from_utf16_lossy(&buf[..got as usize])
                    } else {
                        String::new()
                    }
                }
            };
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
                let h = st.pane_children.iter().find(|(cid, _)| *cid == ID_APP_PROFILES_INPUT)?.1;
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
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut c_void);
                let ctl = HWND(lparam.0 as *mut c_void);
                // SAFETY: standard static label background/text styling; zero `APP` borrow held.
                unsafe {
                    let color_idx = if GetDlgCtrlID(ctl) == ID_PACK_ACG_DATE as i32 { COLOR_GRAYTEXT } else { COLOR_WINDOWTEXT };
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(GetSysColor(color_idx)));
                    LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
                }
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
                update_pane_scroll();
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

unsafe extern "system" fn main_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        let ours = APP.with(|cell| cell.borrow().as_ref().is_some_and(|s| s.hwnd == hwnd));
        if !ours {
            // SAFETY: non-matching or not-yet-registered window falls through to DefWindowProcW.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        match msg {
            WM_SIZE => {
                let Some((sidebar, pane)) = APP.with(|cell| {
                    let g = cell.borrow();
                    let s = g.as_ref().filter(|s| s.hwnd == hwnd)?;
                    Some((s.sidebar, s.pane))
                }) else {
                    return LRESULT(0);
                };
                let mut rc = RECT::default();
                // SAFETY: live main window and children; zero `APP` borrow held across MoveWindow (pane WM_SIZE re-entry safe).
                unsafe {
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    let _ = GetClientRect(hwnd, &mut rc);
                    let side_w = scale(140, dpi);
                    let _ = MoveWindow(sidebar, 0, 0, side_w, rc.bottom, true);
                    let _ = MoveWindow(pane, side_w, 0, (rc.right - side_w).max(100), rc.bottom, true);
                }
                update_pane_scroll();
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
                APP.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut().filter(|s| s.hwnd == hwnd) {
                        s.hwnd = HWND::default();
                        s.sidebar = HWND::default();
                    }
                });
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    })
}

/// Applies dark title bar to `hwnd` (`DWMWA_USE_IMMERSIVE_DARK_MODE` = 20 on Win10 2004+/Win11,
/// falling back to attribute 19 on earlier Win10 builds). Failures are ignored gracefully.
///
/// # Safety
/// `hwnd` must be a valid window handle owned by this thread.
pub(crate) unsafe fn set_immersive_dark_mode(hwnd: HWND, dark: bool) {
    let dark_val: i32 = i32::from(dark);
    let ptr = (&dark_val as *const i32).cast::<c_void>();
    let size = std::mem::size_of::<i32>() as u32;
    // SAFETY: caller ensures `hwnd` is valid and `dark_val` is live for the call.
    unsafe {
        if DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ptr, size).is_err() {
            const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(19);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1, ptr, size);
        }
    }
}

/// Creates the main settings window, sidebar, and scrollable pane without showing them or touching `GWLP_USERDATA`.
fn create_main_windows(hinst: HINSTANCE, dark: bool) -> Option<(HWND, HWND, HWND, HFONT)> {
    register_classes(hinst);
    // SAFETY: Win32 window and child control creation; zero `APP` borrow held.
    unsafe {
        let hwnd = CreateWindowExW(
            Default::default(),
            window_class_name(),
            window_title(),
            WINDOW_STYLE((WS_OVERLAPPEDWINDOW.0 & !(WS_MAXIMIZEBOX.0 | WS_MINIMIZEBOX.0)) | WS_CLIPCHILDREN.0 | WS_SYSMENU.0 | WS_CAPTION.0),
            100,
            100,
            660,
            560,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let _ = MoveWindow(hwnd, scale(100, dpi), scale(100, dpi), scale(660, dpi), scale(560, dpi), false);

        set_immersive_dark_mode(hwnd, dark);

        let font = create_ui_font(dpi);

        let sidebar = CreateWindowExW(
            Default::default(),
            w!("LISTBOX"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
            0,
            0,
            scale(140, dpi),
            scale(560, dpi),
            Some(hwnd),
            Some(HMENU(ID_SIDEBAR as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !sidebar.0.is_null() {
            let _ = SendMessageW(sidebar, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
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
            scale(140, dpi),
            0,
            scale(520, dpi),
            scale(560, dpi),
            Some(hwnd),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        Some((hwnd, sidebar, pane, font))
    }
}

/// Runs the native Win32 ComCtl v6 six-page settings UI until the window closes.
pub fn run(me: &Facts) {
    // SAFETY: standard Win32 GUI initialization and message loop; all GDI objects and TLS state cleaned up on exit.
    unsafe {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES | ICC_LINK_CLASS };
        let _ = InitCommonControlsEx(&icc);

        let Ok(hmod) = GetModuleHandleW(None) else { return };
        let hinst = HINSTANCE(hmod.0);
        let dark = reg::is_dark_mode();

        let Some((hwnd, sidebar, pane, font)) = create_main_windows(hinst, dark) else {
            return;
        };

        let acg_data_date = read_acg_data_date();

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                me: rc_facts(me),
                hinst,
                hwnd,
                sidebar,
                pane,
                font,
                dark,
                page: 0,
                settings: reg::read_settings(),
                update_state: reg::read_update_state(),
                checking_update: false,
                models: models::load_installed_models(),
                host_cfg: None,
                diag_empty: true,
                acg_data_date,
                pane_children: Vec::new(),
                scroll_y: 0,
                content_h: 0,
            });
        });

        rebuild_pane();
        refresh_external();

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = InvalidateRect(Some(hwnd), None, true);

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
        APP.with(|cell| {
            *cell.borrow_mut() = None;
        });
        if !font.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, PeekMessageW, GWLP_USERDATA, PM_REMOVE, WM_QUIT};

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
            let (hwnd, sidebar, pane, font) = create_main_windows(hinst, false).expect("create hidden settings windows");
            APP.with(|cell| {
                *cell.borrow_mut() = Some(AppState {
                    me: rc_facts(&me),
                    hinst,
                    hwnd,
                    sidebar,
                    pane,
                    font,
                    dark: false,
                    page: 0,
                    settings: Settings::default(),
                    update_state: UpdateState::default(),
                    checking_update: false,
                    models: Vec::new(),
                    host_cfg: None,
                    diag_empty: true,
                    acg_data_date: None,
                    pane_children: Vec::new(),
                    scroll_y: 0,
                    content_h: 0,
                });
            });

            assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), 0, "main window GWLP_USERDATA must be 0");
            assert_eq!(GetWindowLongPtrW(pane, GWLP_USERDATA), 0, "pane window GWLP_USERDATA must be 0");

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

            // Exercise re-entrant teardown (`WM_CLOSE` -> `DestroyWindow` -> `WM_DESTROY` / `WM_NCDESTROY`).
            let _ = SendMessageW(hwnd, WM_CLOSE, Some(WPARAM(0)), Some(LPARAM(0)));
            // Drain the WM_QUIT posted by WM_DESTROY so other tests on this thread see a clean queue.
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE).as_bool() {}

            APP.with(|cell| {
                let g = cell.borrow();
                assert!(g.as_ref().is_some_and(|s| s.hwnd.0.is_null() && s.pane.0.is_null()));
            });
            APP.with(|cell| {
                *cell.borrow_mut() = None;
            });
            if !font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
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
            let (hwnd, sidebar, pane, font) = create_main_windows(hinst, false).expect("create hidden settings windows");
            let mut s = Settings::default();
            s.half_punct = false;
            s.half_punct_mask = 0x07FF_FFFF;
            s.abbreviation = true;
            s.english = true;
            s.rerank = true;
            APP.with(|cell| {
                *cell.borrow_mut() = Some(AppState {
                    me: rc_facts(&me),
                    hinst,
                    hwnd,
                    sidebar,
                    pane,
                    font,
                    dark: false,
                    page: 0,
                    settings: s,
                    update_state: UpdateState::default(),
                    checking_update: false,
                    models: Vec::new(),
                    host_cfg: None,
                    diag_empty: true,
                    acg_data_date: None,
                    pane_children: Vec::new(),
                    scroll_y: 0,
                    content_h: 0,
                });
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
                        let h = st.pane_children.iter().find(|(cid, _)| *cid == ID_HALF_PUNCT_BIT_BASE + idx).unwrap().1;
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
