//! Native Win32 Common Controls v6 six-page settings window (WIN-W1 §1.4).
//!
//! Six pages matching the macOS settings structure (一般、選字、外觀、選字記憶、診斷、關於):
//! left native `LISTBOX` navigation + right scrollable pane of native Win32 controls.
//! Every edit writes directly to HKCU via `reg::write_dword` (anti-symlink), triggering
//! the resident host's debounced hot-reload.

use crate::diag_ui;
use crate::guard;
use crate::pipe;
use crate::reg;
use crate::token::Facts;
use shanjie_win_proto::settings::{self, Settings, HALF_PUNCT_DEFAULT_MASK, HALF_PUNCT_ITEMS};
use shanjie_win_proto::{ClientConfig, LEARNING_STATUS_CANNOT_SAVE, LEARNING_STATUS_UNAVAILABLE};
use std::ffi::c_void;
use std::sync::Once;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, GetSysColor, GetSysColorBrush, InvalidateRect, SetBkMode, SetTextColor, COLOR_3DFACE, COLOR_WINDOW, COLOR_WINDOWTEXT, HDC, HFONT, HGDIOBJ,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetScrollInfo, TaskDialog, BST_CHECKED, ICC_LINK_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, TDCBF_NO_BUTTON, TDCBF_YES_BUTTON,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetScrollInfo, GetWindowLongPtrW, LoadCursorW, MoveWindow, PostQuitMessage,
    RegisterClassExW, ScrollWindowEx, SendMessageW, SetWindowLongPtrW, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BN_CLICKED,
    BS_AUTOCHECKBOX, BS_PUSHBUTTON, CBN_SELCHANGE, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU, IDC_ARROW, IDYES,
    LBN_SELCHANGE, LBS_NOTIFY, LB_ADDSTRING, LB_GETCURSEL, LB_GETTEXT, LB_GETTEXTLEN, LB_RESETCONTENT, LB_SETCURSEL, MSG, NONCLIENTMETRICSW, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN,
    SB_PAGEUP, SB_THUMBTRACK, SB_VERT, SCROLLBAR_COMMAND, SCROLLINFO, SIF_ALL, SIF_POS, SPI_GETNONCLIENTMETRICS, SW_INVALIDATE, SW_SHOW, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY, WM_MOUSEWHEEL, WM_NCDESTROY, WM_SETFONT, WM_SIZE, WM_VSCROLL, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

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
const ID_FUZZY_BASE: usize = 320; // 320..=325 (6 bits)
const ID_TONE3_SANDHI: usize = 326;

const ID_CAND_VERTICAL: usize = 401;

const ID_MEMORY_STATUS: usize = 501;
const ID_MEMORY_CLEAR: usize = 502;

const ID_DIAG_LOG: usize = 601;
const ID_DIAG_COPY: usize = 602;

const ID_ABOUT_WEBSITE: usize = 701;

struct AppState<'a> {
    me: &'a Facts,
    hinst: HINSTANCE,
    hwnd: HWND,
    sidebar: HWND,
    pane: HWND,
    font: HFONT,
    dark: bool,
    page: usize,
    settings: Settings,
    host_cfg: Option<ClientConfig>,
    diag_empty: bool,
    pane_children: Vec<(usize, HWND)>,
    scroll_y: i32,
    content_h: i32,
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

fn register_classes(hinst: HINSTANCE) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain window class registration.
        unsafe {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let main_cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(main_wnd_proc),
                hInstance: hinst,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_3DFACE),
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
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: w!("ShanjieSettingsPane"),
                ..Default::default()
            };
            let _ = RegisterClassExW(&pane_cls);
        }
    });
}

impl AppState<'_> {
    fn find_ctrl(&self, id: usize) -> Option<HWND> {
        self.pane_children.iter().find(|(cid, _)| *cid == id).map(|(_, h)| *h)
    }

    fn set_enabled(&self, id: usize, on: bool) {
        if let Some(h) = self.find_ctrl(id) {
            // SAFETY: live child control HWND.
            unsafe {
                let _ = EnableWindow(h, on);
            }
        }
    }

    fn set_checked(&self, id: usize, on: bool) {
        if let Some(h) = self.find_ctrl(id) {
            // SAFETY: live checkbox control.
            unsafe {
                let _ = SendMessageW(h, BM_SETCHECK, Some(WPARAM(if on { BST_CHECKED.0 as usize } else { 0 })), Some(LPARAM(0)));
            }
        }
    }

    fn is_checked(&self, id: usize) -> bool {
        self.find_ctrl(id).is_some_and(|h| {
            // SAFETY: live checkbox control.
            unsafe { SendMessageW(h, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 as u32 == BST_CHECKED.0 }
        })
    }

    fn combo_sel(&self, id: usize) -> Option<usize> {
        let h = self.find_ctrl(id)?;
        // SAFETY: live combobox control.
        let r = unsafe { SendMessageW(h, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 };
        usize::try_from(r).ok()
    }

    fn add_label(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) -> HWND {
        let wt = wide_nul(text);
        // SAFETY: child STATIC control owned by `self.pane`.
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
            self.pane_children.push((id, h));
        }
        h
    }

    fn add_checkbox(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize, checked: bool) -> HWND {
        let wt = wide_nul(text);
        // SAFETY: child checkbox control.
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
            self.pane_children.push((id, h));
        }
        h
    }

    fn add_button(&mut self, text: &str, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) -> HWND {
        let wt = wide_nul(text);
        // SAFETY: child push button control.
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
            self.pane_children.push((id, h));
        }
        h
    }

    fn add_combo(&mut self, items: &[&str], selected: usize, x: i32, y: i32, w_px: i32, h_px: i32, id: usize) -> HWND {
        // SAFETY: child dropdown-list COMBOBOX control.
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
            self.pane_children.push((id, h));
        }
        h
    }

    fn refresh_external(&mut self) {
        self.host_cfg = pipe::get_config(self.me);
        self.diag_empty = match pipe::get_diag(self.me) {
            Some(s) => s.empty,
            None => true,
        };
        self.update_dynamic_controls();
    }

    fn memory_status_text(&self) -> &'static str {
        match self.host_cfg {
            Some(c) if c.learning_status_flags & LEARNING_STATUS_UNAVAILABLE != 0 => "選字記憶狀態：尚未啟用持久化（目前僅於本次工作階段暫存）。",
            Some(c) if c.learning_status_flags & LEARNING_STATUS_CANNOT_SAVE != 0 => "選字記憶狀態：上次儲存失敗，請檢查本機存取權限。",
            Some(_) => "選字記憶狀態：運作正常。",
            None => "選字記憶狀態：尚未連線到善解輸入法常駐程序。",
        }
    }

    fn update_dynamic_controls(&self) {
        let s = &self.settings;
        // Page 0: General
        self.set_enabled(ID_HALF_PUNCT_RESET, s.half_punct);
        for (idx, (bit, _)) in HALF_PUNCT_ITEMS.iter().enumerate() {
            let eten_blocked = s.layout == 1 && (*bit == 22 || *bit == 26);
            self.set_enabled(ID_HALF_PUNCT_BIT_BASE + idx, s.half_punct && !eten_blocked);
        }
        // Page 1: Candidates
        self.set_enabled(ID_BROWSER_FIRST, s.prediction);
        self.set_enabled(ID_ABBREVIATION, s.prediction);
        let std_layout = s.layout == 0;
        self.set_enabled(ID_ENGLISH, std_layout);
        self.set_enabled(ID_ENGLISH_KEY_ORDER, std_layout && s.english);
        self.set_enabled(ID_ENGLISH_REV_GUARD, std_layout && s.english && s.english_key_order);
        self.set_enabled(ID_ENGLISH_OVERWRITE, std_layout && s.english);
        self.set_enabled(ID_SHIFT_SIDE, s.shift_toggle);
        self.set_enabled(ID_RERANK, s.demote_sensitive);
        let levels_ok = self.host_cfg.map_or(true, |c| c.rerank_levels_mask == 0 || c.rerank_levels_mask == 7);
        self.set_enabled(ID_RERANK_LEVEL, s.demote_sensitive && s.rerank && levels_ok);
        self.set_enabled(ID_FUZZY_BASE + 4, std_layout);
        // Page 3: Memory
        if let Some(h) = self.find_ctrl(ID_MEMORY_STATUS) {
            let w = wide_nul(self.memory_status_text());
            // SAFETY: live static label.
            unsafe {
                let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
            }
        }
        // Page 4: Diagnostics
        self.set_enabled(ID_DIAG_COPY, s.diag_log && !self.diag_empty);
    }

    fn rebuild_pane(&mut self) {
        for (_, h) in self.pane_children.drain(..) {
            // SAFETY: child window created on `self.pane`.
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        self.scroll_y = 0;
        // SAFETY: live window.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        let pad = scale(16, dpi);
        let row = scale(28, dpi);
        let chk_h = scale(24, dpi);
        let lbl_w = scale(150, dpi);
        let ctl_x = pad + lbl_w + scale(8, dpi);
        let ctl_w = scale(180, dpi);
        let full_w = scale(420, dpi);
        let mut y = pad;

        let s = self.settings.clone();
        match self.page {
            0 => {
                // 一般頁
                self.add_label("鍵盤", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_label("按鍵習慣：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
                self.add_combo(&["Mac", "微軟注音"], usize::from(s.key_scheme.min(1)), ctl_x, y, ctl_w, scale(120, dpi), ID_KEY_SCHEME);
                y += row + scale(4, dpi);

                self.add_label("鍵盤排列：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
                self.add_combo(&["標準", "倚天"], usize::from(s.layout.min(1)), ctl_x, y, ctl_w, scale(120, dpi), ID_LAYOUT);
                y += row + scale(4, dpi);

                self.add_label("標點排列：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
                self.add_combo(&["蘋果", "小麥"], usize::from(s.punct_layout.min(1)), ctl_x, y, ctl_w, scale(120, dpi), ID_PUNCT_LAYOUT);
                y += row + scale(8, dpi);

                self.add_checkbox("部分符號使用半形", pad, y, scale(220, dpi), chk_h, ID_HALF_PUNCT, s.half_punct);
                self.add_button("重設預設符號", pad + scale(230, dpi), y, scale(120, dpi), chk_h, ID_HALF_PUNCT_RESET);
                y += row + scale(4, dpi);

                let col_w = scale(205, dpi);
                for (idx, (bit, label)) in HALF_PUNCT_ITEMS.iter().enumerate() {
                    let col = (idx % 2) as i32;
                    let cx = pad + scale(12, dpi) + col * col_w;
                    let on = (s.half_punct_mask >> u32::from(*bit)) & 1 == 1;
                    self.add_checkbox(label, cx, y, col_w - scale(8, dpi), chk_h, ID_HALF_PUNCT_BIT_BASE + idx, on);
                    if col == 1 || idx + 1 == HALF_PUNCT_ITEMS.len() {
                        y += scale(24, dpi);
                    }
                }
                y += scale(10, dpi);

                self.add_label("聊天／書面", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_label("切換方式：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
                self.add_combo(&["依 App 自動", "一律聊天", "一律書面"], usize::from(s.profile_mode.min(2)), ctl_x, y, ctl_w, scale(120, dpi), ID_PROFILE_MODE);
                y += row + scale(8, dpi);

                self.add_label("個別設定的 App：", pad, y, full_w, chk_h, 0);
                y += scale(24, dpi);
                // SAFETY: child listbox for per-app profiles.
                let lb = unsafe {
                    CreateWindowExW(
                        Default::default(),
                        w!("LISTBOX"),
                        PCWSTR::null(),
                        WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
                        pad,
                        y,
                        full_w,
                        scale(90, dpi),
                        Some(self.pane),
                        Some(HMENU(ID_APP_PROFILES_LIST as *mut c_void)),
                        Some(self.hinst),
                        None,
                    )
                    .unwrap_or_default()
                };
                if !lb.0.is_null() {
                    // SAFETY: live listbox.
                    unsafe {
                        let _ = SendMessageW(lb, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                        for (app, mode) in &s.app_profiles {
                            let tag = if *mode == 0 { "聊天" } else { "書面" };
                            let line = wide_nul(&format!("{app}\t({tag})"));
                            let _ = SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(line.as_ptr() as isize)));
                        }
                    }
                    self.pane_children.push((ID_APP_PROFILES_LIST, lb));
                }
                y += scale(96, dpi);
                self.add_button("移除選取的 App", pad, y, scale(140, dpi), scale(28, dpi), ID_APP_PROFILES_REMOVE);
                y += scale(36, dpi);
            }
            1 => {
                // 選字頁
                self.add_label("選字", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_checkbox("即時預測", pad, y, full_w, chk_h, ID_PREDICTION, s.prediction);
                y += row;
                self.add_checkbox("在瀏覽器裡，第一個字不顯示預測", pad + scale(16, dpi), y, full_w, chk_h, ID_BROWSER_FIRST, s.browser_first_syllable);
                y += row;
                self.add_checkbox("可省略韻母", pad + scale(16, dpi), y, full_w, chk_h, ID_ABBREVIATION, s.abbreviation);
                y += row + scale(4, dpi);

                self.add_checkbox("中英混打", pad, y, full_w, chk_h, ID_ENGLISH, s.english);
                y += row;
                self.add_checkbox("快打時鍵序顛倒不當英文", pad + scale(16, dpi), y, full_w, chk_h, ID_ENGLISH_REV_GUARD, s.english_reversal_guard);
                y += row;
                self.add_checkbox("依按鍵順序判斷英文", pad + scale(16, dpi), y, full_w, chk_h, ID_ENGLISH_KEY_ORDER, s.english_key_order);
                y += row;
                self.add_checkbox("重打同一個位置算英文", pad + scale(16, dpi), y, full_w, chk_h, ID_ENGLISH_OVERWRITE, s.english_overwrite);
                y += row + scale(4, dpi);

                self.add_checkbox("單按 Shift 切換中英", pad, y, full_w, chk_h, ID_SHIFT_TOGGLE, s.shift_toggle);
                y += row;
                self.add_label("Shift 鍵位置：", pad + scale(16, dpi), y + scale(3, dpi), lbl_w - scale(16, dpi), chk_h, 0);
                self.add_combo(&["兩側皆可", "右 Shift", "左 Shift"], usize::from(s.shift_side.min(2)), ctl_x, y, ctl_w, scale(120, dpi), ID_SHIFT_SIDE);
                y += row + scale(4, dpi);

                self.add_checkbox("中英文之間自動加空格", pad, y, full_w, chk_h, ID_CJK_SPACING, s.cjk_spacing);
                y += row;
                self.add_checkbox("避免把敏感字詞排在前面", pad, y, full_w, chk_h, ID_DEMOTE_SENSITIVE, s.demote_sensitive);
                y += row;
                self.add_checkbox("語意校正", pad, y, full_w, chk_h, ID_RERANK, s.rerank);
                y += row;
                self.add_label("語意校正強度：", pad + scale(16, dpi), y + scale(3, dpi), lbl_w - scale(16, dpi), chk_h, 0);
                self.add_combo(&["保守", "標準", "積極"], usize::from(s.rerank_level.min(2)), ctl_x, y, ctl_w, scale(120, dpi), ID_RERANK_LEVEL);
                y += row + scale(10, dpi);

                self.add_label("詞包", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_checkbox("動漫與遊戲詞", pad, y, full_w, chk_h, ID_PACK_ACG, s.pack_acg);
                y += row;
                self.add_checkbox("經典台詞", pad, y, full_w, chk_h, ID_PACK_QUOTES, s.pack_quotes);
                y += row;
                self.add_checkbox("資訊與 AI 詞", pad, y, full_w, chk_h, ID_PACK_IT, s.pack_it);
                y += row;
                self.add_checkbox("迷因與實況用語", pad, y, full_w, chk_h, ID_PACK_MEME, s.pack_meme);
                y += row;
                self.add_checkbox("美妝與保養詞", pad, y, full_w, chk_h, ID_PACK_BEAUTY, s.pack_beauty);
                y += row + scale(10, dpi);

                self.add_label("模糊輸入", pad, y, full_w, chk_h, 0);
                y += row;
                for (bit, label) in [(0, "ㄣ／ㄥ"), (1, "ㄓ／ㄗ"), (2, "ㄔ／ㄘ"), (3, "ㄕ／ㄙ"), (4, "鄰鍵打錯"), (5, "單一注音打錯")] {
                    let on = (s.fuzzy_flags >> bit) & 1 == 1;
                    self.add_checkbox(label, pad, y, full_w, chk_h, ID_FUZZY_BASE + bit as usize, on);
                    y += row;
                }
                self.add_checkbox("變調與口語讀音", pad, y, full_w, chk_h, ID_TONE3_SANDHI, s.tone3_sandhi);
                y += row + scale(8, dpi);
            }
            2 => {
                // 外觀頁
                self.add_label("外觀", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_label("候選窗方向：", pad, y + scale(3, dpi), lbl_w, chk_h, 0);
                self.add_combo(&["橫排", "直排"], usize::from(s.candidate_vertical), ctl_x, y, ctl_w, scale(120, dpi), ID_CAND_VERTICAL);
                y += row + scale(12, dpi);
                self.add_label("Windows 版候選窗採純色淺／深主題，自動跟隨系統外觀。", pad, y, full_w, scale(40, dpi), 0);
                y += scale(48, dpi);
            }
            3 => {
                // 選字記憶頁
                self.add_label("選字記憶", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_label(self.memory_status_text(), pad, y, full_w, scale(36, dpi), ID_MEMORY_STATUS);
                y += scale(40, dpi);
                self.add_label("選字記憶僅存放於本機使用者目錄（%LOCALAPPDATA%），不會漫遊或上傳。", pad, y, full_w, scale(40, dpi), 0);
                y += scale(48, dpi);
                self.add_button("清除選字記憶…", pad, y, scale(150, dpi), scale(30, dpi), ID_MEMORY_CLEAR);
                y += scale(40, dpi);
            }
            4 => {
                // 診斷頁
                self.add_label("診斷", pad, y, full_w, chk_h, 0);
                y += row;
                self.add_checkbox("記錄偶發問題的診斷資料", pad, y, full_w, chk_h, ID_DIAG_LOG, s.diag_log);
                y += row + scale(4, dpi);
                self.add_label(
                    "只存在這台電腦的記憶體裡，不會自動送出，也不記你打的字。切換開關或結束常駐程序時會立刻清空。",
                    pad,
                    y,
                    full_w,
                    scale(48, dpi),
                    0,
                );
                y += scale(56, dpi);
                self.add_button("複製診斷紀錄…", pad, y, scale(150, dpi), scale(30, dpi), ID_DIAG_COPY);
                y += scale(40, dpi);
            }
            _ => {
                // 關於頁
                self.add_label(product_name(), pad, y, full_w, chk_h, 0);
                y += row;
                let ver = option_env!("SHANJIE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
                self.add_label(&format!("版本：{ver}"), pad, y, full_w, chk_h, 0);
                y += row + scale(8, dpi);
                self.add_label("程式以 Apache-2.0 授權釋出；詞庫與模型的授權與出處位於安裝資料夾的 LICENSES。", pad, y, full_w, scale(48, dpi), 0);
                y += scale(56, dpi);
                self.add_button("開啟網站（bopomola.nyanako.com）", pad, y, scale(240, dpi), scale(30, dpi), ID_ABOUT_WEBSITE);
                y += scale(40, dpi);
            }
        }

        self.content_h = y + pad;
        self.update_pane_scroll();
        self.update_dynamic_controls();
    }

    fn update_pane_scroll(&mut self) {
        let mut rc = RECT::default();
        // SAFETY: live pane window.
        unsafe {
            if GetClientRect(self.pane, &mut rc).is_err() {
                return;
            }
            let view_h = (rc.bottom - rc.top).max(1);
            let max_scroll = (self.content_h - view_h).max(0);
            self.scroll_y = self.scroll_y.clamp(0, max_scroll);
            let si = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_ALL,
                nMin: 0,
                nMax: self.content_h.max(view_h) - 1,
                nPage: view_h as u32,
                nPos: self.scroll_y,
                nTrackPos: 0,
            };
            SetScrollInfo(self.pane, SB_VERT, &si, true);
        }
    }

    fn scroll_pane_to(&mut self, new_pos: i32) {
        let mut rc = RECT::default();
        // SAFETY: live pane window.
        unsafe {
            if GetClientRect(self.pane, &mut rc).is_err() {
                return;
            }
            let view_h = (rc.bottom - rc.top).max(1);
            let max_scroll = (self.content_h - view_h).max(0);
            let clamped = new_pos.clamp(0, max_scroll);
            let dy = self.scroll_y - clamped;
            if dy != 0 {
                self.scroll_y = clamped;
                let _ = ScrollWindowEx(self.pane, 0, dy, None, None, None, None, SW_INVALIDATE | windows::Win32::UI::WindowsAndMessaging::SW_SCROLLCHILDREN);
                let si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_POS, nPos: self.scroll_y, ..Default::default() };
                SetScrollInfo(self.pane, SB_VERT, &si, true);
            }
        }
    }

    fn handle_pane_command(&mut self, id: usize, code: u32) {
        if code == CBN_SELCHANGE {
            let Some(sel) = self.combo_sel(id) else { return };
            match id {
                ID_KEY_SCHEME => {
                    self.settings.key_scheme = (sel as u8).min(1);
                    let _ = reg::write_dword(settings::VAL_KEY_SCHEME, u32::from(self.settings.key_scheme));
                }
                ID_LAYOUT => {
                    self.settings.layout = (sel as u8).min(1);
                    let _ = reg::write_dword(settings::VAL_LAYOUT, u32::from(self.settings.layout));
                }
                ID_PUNCT_LAYOUT => {
                    self.settings.punct_layout = (sel as u8).min(1);
                    let _ = reg::write_dword(settings::VAL_PUNCT_LAYOUT, u32::from(self.settings.punct_layout));
                }
                ID_PROFILE_MODE => {
                    self.settings.profile_mode = (sel as u8).min(2);
                    let _ = reg::write_dword(settings::VAL_PROFILE_MODE, u32::from(self.settings.profile_mode));
                }
                ID_SHIFT_SIDE => {
                    self.settings.shift_side = (sel as u8).min(2);
                    let _ = reg::write_dword(settings::VAL_SHIFT_SIDE, u32::from(self.settings.shift_side));
                }
                ID_RERANK_LEVEL => {
                    self.settings.rerank_level = (sel as u8).min(2);
                    let _ = reg::write_dword(settings::VAL_RERANK_LEVEL, u32::from(self.settings.rerank_level));
                }
                ID_CAND_VERTICAL => {
                    self.settings.candidate_vertical = sel == 1;
                    let _ = reg::write_dword(settings::VAL_CANDIDATE_VERTICAL, u32::from(self.settings.candidate_vertical));
                }
                _ => {}
            }
            self.update_dynamic_controls();
            return;
        }
        if code != BN_CLICKED {
            return;
        }
        match id {
            ID_HALF_PUNCT => {
                self.settings.half_punct = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_HALF_PUNCT, u32::from(self.settings.half_punct));
            }
            ID_HALF_PUNCT_RESET => {
                self.settings.half_punct_mask = HALF_PUNCT_DEFAULT_MASK;
                let _ = reg::write_dword(settings::VAL_HALF_PUNCT_MASK, self.settings.half_punct_mask);
                for (idx, (bit, _)) in HALF_PUNCT_ITEMS.iter().enumerate() {
                    self.set_checked(ID_HALF_PUNCT_BIT_BASE + idx, (self.settings.half_punct_mask >> u32::from(*bit)) & 1 == 1);
                }
            }
            id if (ID_HALF_PUNCT_BIT_BASE..ID_HALF_PUNCT_BIT_BASE + HALF_PUNCT_ITEMS.len()).contains(&id) => {
                let idx = id - ID_HALF_PUNCT_BIT_BASE;
                let bit = HALF_PUNCT_ITEMS[idx].0;
                let on = self.is_checked(id);
                if on {
                    self.settings.half_punct_mask |= 1u32 << u32::from(bit);
                } else {
                    self.settings.half_punct_mask &= !(1u32 << u32::from(bit));
                }
                let _ = reg::write_dword(settings::VAL_HALF_PUNCT_MASK, self.settings.half_punct_mask);
            }
            ID_APP_PROFILES_REMOVE => {
                if let Some(lb) = self.find_ctrl(ID_APP_PROFILES_LIST) {
                    // SAFETY: live listbox queries.
                    unsafe {
                        let sel = SendMessageW(lb, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0;
                        if sel >= 0 {
                            let len = SendMessageW(lb, LB_GETTEXTLEN, Some(WPARAM(sel as usize)), Some(LPARAM(0))).0;
                            if len > 0 && len < 512 {
                                let mut buf = vec![0u16; len as usize + 1];
                                let _ = SendMessageW(lb, LB_GETTEXT, Some(WPARAM(sel as usize)), Some(LPARAM(buf.as_mut_ptr() as isize)));
                                let s = String::from_utf16_lossy(&buf[..len as usize]);
                                if let Some(app) = s.split('\t').next() {
                                    let _ = reg::delete_app_profile(app);
                                    self.settings.app_profiles.remove(app);
                                    let _ = SendMessageW(lb, LB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
                                    for (a, mode) in &self.settings.app_profiles {
                                        let tag = if *mode == 0 { "聊天" } else { "書面" };
                                        let line = wide_nul(&format!("{a}\t({tag})"));
                                        let _ = SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(line.as_ptr() as isize)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            ID_PREDICTION => {
                self.settings.prediction = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_PREDICTION, u32::from(self.settings.prediction));
            }
            ID_BROWSER_FIRST => {
                self.settings.browser_first_syllable = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_BROWSER_FIRST_SYLLABLE, u32::from(self.settings.browser_first_syllable));
            }
            ID_ABBREVIATION => {
                self.settings.abbreviation = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_ABBREVIATION, u32::from(self.settings.abbreviation));
            }
            ID_ENGLISH => {
                self.settings.english = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_ENGLISH, u32::from(self.settings.english));
            }
            ID_ENGLISH_REV_GUARD => {
                self.settings.english_reversal_guard = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_ENGLISH_REVERSAL_GUARD, u32::from(self.settings.english_reversal_guard));
            }
            ID_ENGLISH_KEY_ORDER => {
                self.settings.english_key_order = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_ENGLISH_KEY_ORDER, u32::from(self.settings.english_key_order));
            }
            ID_ENGLISH_OVERWRITE => {
                self.settings.english_overwrite = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_ENGLISH_OVERWRITE, u32::from(self.settings.english_overwrite));
            }
            ID_SHIFT_TOGGLE => {
                self.settings.shift_toggle = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_SHIFT_TOGGLE, u32::from(self.settings.shift_toggle));
            }
            ID_CJK_SPACING => {
                self.settings.cjk_spacing = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_CJK_SPACING, u32::from(self.settings.cjk_spacing));
            }
            ID_DEMOTE_SENSITIVE => {
                self.settings.demote_sensitive = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_DEMOTE_SENSITIVE, u32::from(self.settings.demote_sensitive));
            }
            ID_RERANK => {
                self.settings.rerank = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_RERANK, u32::from(self.settings.rerank));
            }
            ID_PACK_ACG => {
                self.settings.pack_acg = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_PACK_ACG, u32::from(self.settings.pack_acg));
            }
            ID_PACK_QUOTES => {
                self.settings.pack_quotes = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_PACK_QUOTES, u32::from(self.settings.pack_quotes));
            }
            ID_PACK_IT => {
                self.settings.pack_it = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_PACK_IT, u32::from(self.settings.pack_it));
            }
            ID_PACK_MEME => {
                self.settings.pack_meme = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_PACK_MEME, u32::from(self.settings.pack_meme));
            }
            ID_PACK_BEAUTY => {
                self.settings.pack_beauty = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_PACK_BEAUTY, u32::from(self.settings.pack_beauty));
            }
            id if (ID_FUZZY_BASE..ID_FUZZY_BASE + 6).contains(&id) => {
                let bit = (id - ID_FUZZY_BASE) as u32;
                if self.is_checked(id) {
                    self.settings.fuzzy_flags |= 1u32 << bit;
                } else {
                    self.settings.fuzzy_flags &= !(1u32 << bit);
                }
                let _ = reg::write_dword(settings::VAL_FUZZY_FLAGS, self.settings.fuzzy_flags);
            }
            ID_TONE3_SANDHI => {
                self.settings.tone3_sandhi = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_TONE3_SANDHI, u32::from(self.settings.tone3_sandhi));
            }
            ID_MEMORY_CLEAR => {
                let mut button = 0i32;
                // SAFETY: ComCtl v6 TaskDialog with static NUL-terminated strings.
                let ok = unsafe {
                    TaskDialog(
                        Some(self.hwnd),
                        None,
                        window_title(),
                        w!("清除選字記憶？"),
                        w!("確定要清除所有已學習的選字記憶嗎？此操作無法復原。"),
                        TDCBF_YES_BUTTON | TDCBF_NO_BUTTON,
                        PCWSTR::null(),
                        Some(&mut button),
                    )
                    .is_ok()
                };
                if ok && button == IDYES.0 {
                    let _ = pipe::clear_learning(self.me);
                    self.refresh_external();
                }
            }
            ID_DIAG_LOG => {
                self.settings.diag_log = self.is_checked(id);
                let _ = reg::write_dword(settings::VAL_DIAG_LOG, u32::from(self.settings.diag_log));
                // Host clears buffers upon toggle; update button state immediately.
                self.diag_empty = true;
            }
            ID_DIAG_COPY => {
                if let Some(snap) = pipe::get_diag(self.me) {
                    if !snap.empty {
                        diag_ui::show_diag_preview(self.hwnd, self.me, snap, self.font, self.dark);
                    }
                    self.refresh_external();
                }
            }
            ID_ABOUT_WEBSITE => {
                // SAFETY: hardcoded constant HTTPS URL, no user-controlled path or argument.
                unsafe {
                    let _ = ShellExecuteW(Some(self.hwnd), w!("open"), w!("https://bopomola.nyanako.com/"), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
                }
            }
            _ => {}
        }
        self.update_dynamic_controls();
    }
}

unsafe extern "system" fn pane_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        // SAFETY: GWLP_USERDATA points to `AppState` for the window's lifetime.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let state = unsafe { &mut *ptr };
        match msg {
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut c_void);
                // SAFETY: standard static label background/text styling.
                unsafe {
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                    LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
                }
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                state.handle_pane_command(id, code);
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
                        state.scroll_pane_to(pos);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as i32;
                state.scroll_pane_to(state.scroll_y - (delta / 120) * 48);
                LRESULT(0)
            }
            WM_SIZE => {
                state.update_pane_scroll();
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

unsafe extern "system" fn main_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(LRESULT(0), || {
        // SAFETY: GWLP_USERDATA points to `AppState` for the window's lifetime.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let state = unsafe { &mut *ptr };
        match msg {
            WM_SIZE => {
                let mut rc = RECT::default();
                // SAFETY: live main window and children.
                unsafe {
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    let _ = GetClientRect(hwnd, &mut rc);
                    let side_w = scale(140, dpi);
                    let _ = MoveWindow(state.sidebar, 0, 0, side_w, rc.bottom, true);
                    let _ = MoveWindow(state.pane, side_w, 0, (rc.right - side_w).max(100), rc.bottom, true);
                }
                state.update_pane_scroll();
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) != 0 {
                    state.refresh_external();
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if id == ID_SIDEBAR && code == LBN_SELCHANGE {
                    // SAFETY: live sidebar listbox.
                    let sel = unsafe { SendMessageW(state.sidebar, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 };
                    if let Ok(idx) = usize::try_from(sel) {
                        if idx < PAGES.len() && idx != state.page {
                            state.page = idx;
                            state.rebuild_pane();
                            state.refresh_external();
                        }
                    }
                    return LRESULT(0);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                // SAFETY: destroys main window.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                // SAFETY: exits message loop.
                unsafe {
                    PostQuitMessage(0);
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

/// Runs the native Win32 ComCtl v6 six-page settings UI until the window closes.
pub fn run(me: &Facts) {
    // SAFETY: standard Win32 GUI initialization and message loop; all GDI objects freed on exit.
    unsafe {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES | ICC_LINK_CLASS };
        let _ = InitCommonControlsEx(&icc);

        let Ok(hmod) = GetModuleHandleW(None) else { return };
        let hinst = HINSTANCE(hmod.0);
        register_classes(hinst);

        let dark = reg::is_dark_mode();
        let Ok(hwnd) = CreateWindowExW(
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
        ) else {
            return;
        };
        let dpi = GetDpiForWindow(hwnd).max(96);
        let _ = MoveWindow(hwnd, scale(100, dpi), scale(100, dpi), scale(660, dpi), scale(560, dpi), false);

        let dark_val: i32 = i32::from(dark);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark_val as *const i32).cast::<c_void>(), std::mem::size_of::<i32>() as u32);

        let font = create_ui_font(dpi);
        let mut state = Box::new(AppState {
            me,
            hinst,
            hwnd,
            sidebar: HWND::default(),
            pane: HWND::default(),
            font,
            dark,
            page: 0,
            settings: reg::read_settings(),
            host_cfg: None,
            diag_empty: true,
            pane_children: Vec::new(),
            scroll_y: 0,
            content_h: 0,
        });
        let state_ptr = (&mut *state as *mut AppState) as isize;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);

        if let Ok(sb) = CreateWindowExW(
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
        ) {
            let _ = SendMessageW(sb, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            for name in PAGES {
                let w = wide_nul(name);
                let _ = SendMessageW(sb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
            }
            let _ = SendMessageW(sb, LB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
            state.sidebar = sb;
        }

        if let Ok(pane) = CreateWindowExW(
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
        ) {
            SetWindowLongPtrW(pane, GWLP_USERDATA, state_ptr);
            state.pane = pane;
        }

        state.rebuild_pane();
        state.refresh_external();

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = InvalidateRect(Some(hwnd), None, true);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !font.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
}
