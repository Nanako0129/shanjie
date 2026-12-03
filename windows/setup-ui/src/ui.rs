//! Pure-Win32 installer & maintenance UI matching the rendered macOS `ShanjieInstaller` screens (WIN-W11 §1.1–§1.2).
//!
//! Soundness & security invariants:
//! - Window state lives strictly in `thread_local! { RefCell<Option<UiState>> }` (zero raw pointers in `GWLP_USERDATA`).
//! - Every `RefCell` borrow is dropped BEFORE any Win32 call that can synchronously dispatch messages
//!   (`CreateWindowExW`, `DestroyWindow`, `MoveWindow`, `SetWindowPos`, `SendMessageW`, `MessageBoxW`, `ShowWindow`).
//! - `wnd_proc` is wrapped in `guard::run` (`catch_unwind` + silent panic hook, S6).
//! - During an active MSI operation (`Progress` page), `WM_CLOSE` asks confirmation, sets the shared
//!   atomic cancel flag, and waits for the worker thread to finish MSI rollback before allowing exit (S10).

use crate::cli::{self, CliAction};
use crate::extract;
use crate::guard;
use crate::msi::{MsiApi, UiCallbacks, IDCANCEL, IDIGNORE, IDRETRY};
use crate::progress::{
    self, ErrorDisplay, OperationKind, ERROR_INSTALL_USEREXIT_CODE,
    ERROR_SUCCESS_REBOOT_REQUIRED_CODE,
};
use crate::sys_win::{self, wide_nul, TokenFacts};
use crate::theme::{
    self, Palette, AFTER_INDICATOR_DIP, BODY_PT, BUTTON_GAP_DIP, BUTTON_HEIGHT_DIP,
    BUTTON_RADIUS_DIP, DETAILS_EXPANDED_EXTRA_DIP, DETAIL_HEIGHT_DIP, DETAIL_PT,
    DOT_LABEL_SPACING_DIP, HEADER_GAP_DIP, INDICATOR_SPACING_DIP, MARGIN_DIP, PROGRESS_HEIGHT_DIP,
    ROW_GAP_DIP, SEAL_SIZE_DIP, SMALL_PT, STEP_DOT_SIZE_DIP, TITLE_PT, VERTICAL_INSET_DIP,
    WINDOW_HEIGHT_DIP, WINDOW_WIDTH_DIP,
};
use crate::version::{self, InstallRelation, Version};
use crate::AppMode;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawFocusRect, DrawTextW,
    Ellipse, EndPaint, FillRect, GetStockObject, InvalidateRect, RoundRect, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    FF_DONTCARE, HBRUSH, HDC, HFONT, HGDIOBJ, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, BST_CHECKED, DRAWITEMSTRUCT, ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES,
    INITCOMMONCONTROLSEX, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, PBM_SETMARQUEE, PBM_SETPOS,
    PBM_SETRANGE32, PBS_MARQUEE, PBS_SMOOTH, PROGRESS_CLASSW,
};
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, GetWindowRect, IsWindow, LoadCursorW, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_OWNERDRAW,
    CS_HREDRAW, CS_VREDRAW, ES_MULTILINE, ES_READONLY, HMENU, IDC_ARROW, IDCONTINUE, IDTRYAGAIN,
    IDYES, MB_CANCELTRYCONTINUE, MB_ICONWARNING, MB_YESNO, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM,
    WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT, WM_SETFONT, WM_SETTINGCHANGE, WNDCLASSEXW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE, WS_VSCROLL,
};

const CF_UNICODETEXT: u32 = 13;
const WM_APP_PROGRESS: u32 = WM_APP + 1;
const WM_APP_OP_DONE: u32 = WM_APP + 2;
const WM_APP_FILES_IN_USE: u32 = WM_APP + 3;

const ID_BTN_PRIMARY: usize = 101;
const ID_BTN_SECONDARY: usize = 102;
const ID_BTN_TERTIARY: usize = 103;
const ID_BTN_DISCLOSURE: usize = 104;
const ID_BTN_COPY_ERR: usize = 105;
const ID_CHK_KEEP_SETTINGS: usize = 106;
const ID_CHK_KEEP_MEMORY: usize = 107;
const ID_PROGRESS_BAR: usize = 108;
const ID_DETAIL_EDIT: usize = 109;

const STEPS: [&str; 3] = ["歡迎", "安裝", "完成"];

const WELCOME_DETAILS_TEXT: &str = "安裝位置：C:\\Program Files\\Shanjie\\（供這台電腦的所有使用者使用，安裝與移除時會由系統請求管理員權限）。\r\n升級與修復會保留原有的設定與選字記憶；隨時可於「設定 → 應用程式 → 已安裝的應用程式」中修復或解除安裝。\r\n授權：程式 Apache-2.0；詞庫 MIT（小麥注音）；語言模型與擴充詞庫 CC BY-SA 4.0。";

/// Configuration handed to `ui::run`.
pub struct UiConfig {
    pub mode: AppMode,
    pub action: CliAction,
    pub bundled_version: Version,
    pub embedded_msi_sha256: Option<[u8; 32]>,
    pub test_fail: bool,
    pub facts: TokenFacts,
}

#[derive(Debug, Clone)]
enum Page {
    WelcomeInstall {
        expanded: bool,
    },
    WelcomeUpgrade {
        installed_ver: String,
        expanded: bool,
    },
    WelcomeMaintain {
        heading: String,
        body: String,
        product_code: String,
    },
    NewerInstalled {
        installed_ver: String,
    },
    NotInstalledNotice,
    UninstallConfirm {
        product_code: String,
        can_back: bool,
        keep_settings: bool,
        keep_memory: bool,
    },
    Progress {
        op: OperationKind,
        percent: Option<u8>,
        is_rollback: bool,
        cancel_pending: bool,
    },
    Finish {
        op: OperationKind,
    },
    Error {
        display: ErrorDisplay,
        copied: bool,
    },
}

impl Page {
    fn step_index(&self) -> usize {
        match self {
            Self::WelcomeInstall { .. }
            | Self::WelcomeUpgrade { .. }
            | Self::WelcomeMaintain { .. }
            | Self::NewerInstalled { .. }
            | Self::NotInstalledNotice
            | Self::UninstallConfirm { .. } => 0,
            Self::Progress { .. } | Self::Error { .. } => 1,
            Self::Finish { .. } => 2,
        }
    }

    fn shows_seal(&self) -> bool {
        matches!(
            self,
            Self::WelcomeInstall { .. }
                | Self::WelcomeUpgrade { .. }
                | Self::WelcomeMaintain { .. }
                | Self::NewerInstalled { .. }
                | Self::NotInstalledNotice
                | Self::UninstallConfirm { .. }
        )
    }

    fn is_expanded(&self) -> bool {
        matches!(
            self,
            Self::WelcomeInstall { expanded: true } | Self::WelcomeUpgrade { expanded: true, .. }
        )
    }
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    small: HFONT,
    small_bold: HFONT,
    detail: HFONT,
    seal: HFONT,
}

impl Fonts {
    fn create(dpi: u32) -> Self {
        let make = |pt: i32, weight: i32, face: &str| -> HFONT {
            let h = theme::pt_to_lf_height(pt, dpi);
            let face_w = wide_nul(face);
            // SAFETY: Win32 GDI font creation with NUL-terminated face name.
            unsafe {
                CreateFontW(
                    h,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    (DEFAULT_PITCH | FF_DONTCARE) as u32,
                    face_w.as_ptr(),
                )
            }
        };
        let seal_px = -theme::scale_dip(SEAL_SIZE_DIP * 62 / 108, dpi);
        let seal_face = wide_nul("PMingLiU");
        // SAFETY: Win32 GDI font creation.
        let seal = unsafe {
            CreateFontW(
                seal_px,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                seal_face.as_ptr(),
            )
        };
        Self {
            title: make(TITLE_PT, 700, "PMingLiU"),
            body: make(BODY_PT, 400, "Microsoft JhengHei UI"),
            small: make(SMALL_PT, 400, "Microsoft JhengHei UI"),
            small_bold: make(SMALL_PT, 700, "Microsoft JhengHei UI"),
            detail: make(DETAIL_PT, 400, "Consolas"),
            seal,
        }
    }

    fn destroy(&mut self) {
        for f in [&mut self.title, &mut self.body, &mut self.small, &mut self.small_bold, &mut self.detail, &mut self.seal] {
            if !f.is_null() {
                // SAFETY: GDI font created by CreateFontW above.
                unsafe { DeleteObject(*f as HGDIOBJ) };
                *f = std::ptr::null_mut();
            }
        }
    }
}

struct Brushes {
    bg: HBRUSH,
    detail_bg: HBRUSH,
}

impl Brushes {
    fn create(pal: &Palette) -> Self {
        // SAFETY: Win32 GDI solid brush creation.
        unsafe {
            Self {
                bg: CreateSolidBrush(pal.bg),
                detail_bg: CreateSolidBrush(pal.detail_bg),
            }
        }
    }

    fn destroy(&mut self) {
        for b in [&mut self.bg, &mut self.detail_bg] {
            if !b.is_null() {
                // SAFETY: brush created by CreateSolidBrush above.
                unsafe { DeleteObject(*b as HGDIOBJ) };
                *b = std::ptr::null_mut();
            }
        }
    }
}

/// Shared synchronization slot for `WM_APP_FILES_IN_USE` prompt between MSI worker thread and UI thread.
static FILES_IN_USE_PROMPT: Mutex<Option<Vec<String>>> = Mutex::new(None);
/// Completed operation outcome sent from worker thread to UI thread (`WM_APP_OP_DONE`).
static PENDING_OP_RESULT: Mutex<Option<(OperationKind, u32)>> = Mutex::new(None);
/// Latest progress snapshot sent from worker thread to UI thread (`WM_APP_PROGRESS`).
static PENDING_PROGRESS: Mutex<(Option<u8>, bool)> = Mutex::new((None, false));

struct UiState {
    cfg: UiConfig,
    hinst: HINSTANCE,
    hwnd: HWND,
    dpi: u32,
    palette: Palette,
    fonts: Fonts,
    brushes: Brushes,
    page: Page,
    installed_info: Option<(String, Option<Version>)>,
    children: Vec<(usize, HWND)>,
    worker: Option<JoinHandle<()>>,
    cancel_flag: Option<Arc<AtomicBool>>,
    progress_marquee: bool,
    window_title: &'static str,
}

thread_local! {
    static UI: RefCell<Option<UiState>> = const { RefCell::new(None) };
}

pub fn window_class_name(mode: AppMode) -> &'static str {
    match mode {
        AppMode::Setup => {
            if cfg!(feature = "release-ids") {
                "ShanjieSetupMain"
            } else {
                "ShanjieDevSetupMain"
            }
        }
        AppMode::Maintain => {
            if cfg!(feature = "release-ids") {
                "ShanjieMaintainMain"
            } else {
                "ShanjieDevMaintainMain"
            }
        }
    }
}

pub fn window_title_for(mode: AppMode, action: CliAction) -> &'static str {
    match mode {
        AppMode::Maintain => "管理善解輸入法",
        AppMode::Setup => match action {
            CliAction::Modify | CliAction::Uninstall | CliAction::Repair | CliAction::UninstallQuiet => "管理善解輸入法",
            CliAction::Default => "安裝善解輸入法",
        },
    }
}

fn register_class(hinst: HINSTANCE, class_name: &str) {
    static ONCE: Once = Once::new();
    let cls_w = wide_nul(class_name);
    ONCE.call_once(|| {
        // SAFETY: registers main Win32 window class once.
        unsafe {
            let cursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: cursor,
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: cls_w.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            RegisterClassExW(&wc);
        }
    });
}

fn compute_initial_page(cfg: &UiConfig, installed: &Option<(String, Option<Version>)>) -> (Page, Option<StartOp>) {
    match cfg.mode {
        AppMode::Maintain => match (cfg.action, installed) {
            (_, None) => (Page::NotInstalledNotice, None),
            (CliAction::Uninstall, Some((pc, _))) => (
                Page::UninstallConfirm {
                    product_code: pc.clone(),
                    can_back: false,
                    keep_settings: true,
                    keep_memory: true,
                },
                None,
            ),
            (CliAction::Repair, Some((pc, _))) => (
                Page::Progress {
                    op: OperationKind::Repair,
                    percent: None,
                    is_rollback: false,
                    cancel_pending: false,
                },
                Some(StartOp::MaintainRepair { product_code: pc.clone() }),
            ),
            (CliAction::Default | CliAction::Modify | CliAction::UninstallQuiet, Some((pc, ver))) => {
                let ver_s = ver.map(|v| v.display()).unwrap_or_else(|| cfg.bundled_version.display());
                (
                    Page::WelcomeMaintain {
                        heading: "管理善解輸入法".to_owned(),
                        body: format!("目前已安裝善解輸入法 {ver_s}。\r\n選擇要修復或解除安裝善解輸入法。"),
                        product_code: pc.clone(),
                    },
                    None,
                )
            }
        },
        AppMode::Setup => {
            if cfg.action == CliAction::Uninstall {
                return match installed {
                    Some((pc, _)) => (
                        Page::UninstallConfirm {
                            product_code: pc.clone(),
                            can_back: false,
                            keep_settings: true,
                            keep_memory: true,
                        },
                        None,
                    ),
                    None => (Page::NotInstalledNotice, None),
                };
            }
            let rel = version::classify_for_setup(cfg.bundled_version, installed.clone());
            match rel {
                InstallRelation::NotInstalled => {
                    if cfg.action == CliAction::Modify {
                        (Page::NotInstalledNotice, None)
                    } else {
                        (Page::WelcomeInstall { expanded: false }, None)
                    }
                }
                InstallRelation::OlderInstalled { installed: old_v, .. } => (
                    Page::WelcomeUpgrade {
                        installed_ver: old_v.display(),
                        expanded: false,
                    },
                    None,
                ),
                InstallRelation::NewerInstalled { installed: new_v, .. } => (
                    Page::NewerInstalled {
                        installed_ver: new_v.display(),
                    },
                    None,
                ),
                InstallRelation::SameInstalled { product_code, .. } => {
                    if cfg.action == CliAction::Repair {
                        (
                            Page::Progress {
                                op: OperationKind::Repair,
                                percent: None,
                                is_rollback: false,
                                cancel_pending: false,
                            },
                            Some(StartOp::SetupRepair),
                        )
                    } else {
                        (
                            Page::WelcomeMaintain {
                                heading: "這個版本已經裝好了".to_owned(),
                                body: format!(
                                    "這台電腦已經安裝善解輸入法 {}。\r\n你可以修復缺失或損毀的檔案，或從這台電腦解除安裝。",
                                    cfg.bundled_version.display()
                                ),
                                product_code,
                            },
                            None,
                        )
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum StartOp {
    SetupInstall,
    SetupUpgrade,
    SetupRepair,
    MaintainRepair { product_code: String },
    Uninstall { product_code: String, keep_settings: bool, keep_memory: bool },
}

impl StartOp {
    fn kind(&self) -> OperationKind {
        match self {
            Self::SetupInstall => OperationKind::Install,
            Self::SetupUpgrade => OperationKind::Upgrade,
            Self::SetupRepair | Self::MaintainRepair { .. } => OperationKind::Repair,
            Self::Uninstall { .. } => OperationKind::Uninstall,
        }
    }
}

fn page_texts(page: &Page, bundled_ver: &str) -> (String, String) {
    match page {
        Page::WelcomeInstall { .. } => (
            format!("善解輸入法 {bundled_ver}"),
            "開源的 Windows 注音輸入法，將安裝給這台電腦的所有使用者。".to_owned(),
        ),
        Page::WelcomeUpgrade { installed_ver, .. } => (
            format!("更新善解輸入法 {bundled_ver}"),
            format!("目前已安裝版本 {installed_ver}。\r\n更新過程會保留原有的設定與選字記憶。"),
        ),
        Page::WelcomeMaintain { heading, body, .. } => (heading.clone(), body.clone()),
        Page::NewerInstalled { installed_ver } => (
            "已經裝了更新的版本".to_owned(),
            format!("這台電腦目前已安裝善解輸入法 {installed_ver}，較這個安裝程式（{bundled_ver}）更新。\r\n不支援降級安裝；如需改回舊版，請先解除安裝現有版本。"),
        ),
        Page::NotInstalledNotice => (
            "善解輸入法".to_owned(),
            "這台電腦目前沒有安裝善解輸入法。".to_owned(),
        ),
        Page::UninstallConfirm { .. } => (
            "解除安裝善解輸入法".to_owned(),
            "將從這台電腦移除善解輸入法與輸入法登錄項目。請選擇要保留的個人資料：".to_owned(),
        ),
        Page::Progress { op, is_rollback, cancel_pending, .. } => (
            op.progress_heading().to_owned(),
            if *cancel_pending {
                "正在取消並還原先前的狀態…".to_owned()
            } else {
                op.progress_status(*is_rollback).to_owned()
            },
        ),
        Page::Finish { op } => {
            let body = match op {
                OperationKind::Install | OperationKind::Upgrade => {
                    "已經開著的程式切一次輸入法（Win + 空白鍵）就能開始用。\r\n\r\n如果輸入法清單裡沒有看到善解輸入法：到「設定 → 時間與語言 → 語言與地區 → 中文（繁體，台灣）→ 語言選項 → 新增鍵盤」加入「善解輸入法」。"
                }
                OperationKind::Repair => {
                    "善解輸入法的檔案與登錄項目已修復完成。已經開著的程式切一次輸入法（Win + 空白鍵）即可繼續使用。"
                }
                OperationKind::Uninstall => {
                    "已從這台電腦移除善解輸入法。若有程式剛才仍在使用輸入法，待該程式重新開啟後即完全清除。"
                }
            };
            (op.finish_heading().to_owned(), body.to_owned())
        }
        Page::Error { display, .. } => (display.heading.to_owned(), display.summary.to_owned()),
    }
}

fn target_window_height_dip(page: &Page) -> i32 {
    if page.is_expanded() {
        WINDOW_HEIGHT_DIP + DETAILS_EXPANDED_EXTRA_DIP
    } else {
        WINDOW_HEIGHT_DIP
    }
}

fn resize_window_keep_top(hwnd: HWND, dpi: u32, client_w_dip: i32, client_h_dip: i32) {
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: theme::scale_dip(client_w_dip, dpi),
        bottom: theme::scale_dip(client_h_dip, dpi),
    };
    // SAFETY: computes window frame size for the exact DIP client rect while keeping top-left pinned.
    unsafe {
        AdjustWindowRectExForDpi(&mut rc, style, 0, 0, dpi);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn destroy_children_outside_borrow() {
    let handles: Vec<HWND> = UI.with(|cell| {
        cell.borrow_mut()
            .as_mut()
            .map(|s| {
                s.progress_marquee = false;
                s.children.drain(..).map(|(_, h)| h).collect()
            })
            .unwrap_or_default()
    });
    for h in handles {
        if !h.is_null() {
            // SAFETY: child control owned by our main window; no UI RefCell borrow is held.
            unsafe {
                if IsWindow(h) != 0 {
                    DestroyWindow(h);
                }
            }
        }
    }
}

fn create_child(
    hinst: HINSTANCE,
    parent: HWND,
    class_w: *const u16,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> HWND {
    let text_w = wide_nul(text);
    // SAFETY: creates Win32 child control with no UI RefCell borrow held.
    unsafe {
        let hwnd = CreateWindowExW(
            ex_style,
            class_w,
            text_w.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            hinst,
            std::ptr::null(),
        );
        if !hwnd.is_null() && !font.is_null() {
            SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1 as LPARAM);
        }
        hwnd
    }
}

fn rebuild_page_controls() {
    destroy_children_outside_borrow();

    let snapshot = UI.with(|cell| {
        cell.borrow().as_ref().map(|s| {
            (
                s.hwnd,
                s.hinst,
                s.dpi,
                s.page.clone(),
                s.fonts.small,
                s.fonts.detail,
                s.cfg.facts.is_plain_medium_user(),
            )
        })
    });
    let Some((hwnd, hinst, dpi, page, small_font, detail_font, is_medium)) = snapshot else {
        return;
    };

    let want_h_dip = target_window_height_dip(&page);
    resize_window_keep_top(hwnd, dpi, WINDOW_WIDTH_DIP, want_h_dip);

    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: queries client rectangle of live window.
    unsafe { GetClientRect(hwnd, &mut client) };
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;

    let sc = |d: i32| theme::scale_dip(d, dpi);
    let margin = sc(MARGIN_DIP);
    let btn_h = sc(BUTTON_HEIGHT_DIP);
    let btn_gap = sc(BUTTON_GAP_DIP);
    let bottom_y = ch - sc(VERTICAL_INSET_DIP) - btn_h;
    let content_w = (cw - 2 * margin).max(sc(200));

    let btn_cls = wide_nul("BUTTON");
    let edit_cls = wide_nul("EDIT");

    let mut created: Vec<(usize, HWND)> = Vec::new();
    let add_btn_row = |out: &mut Vec<(usize, HWND)>, items: &[(usize, &str, i32)]| {
        // Right-aligned button row: items ordered left-to-right; rightmost is primary.
        let mut right_x = cw - margin;
        for &(id, label, w_dip) in items.iter().rev() {
            let bw = sc(w_dip);
            let bx = right_x - bw;
            let h = create_child(
                hinst,
                hwnd,
                btn_cls.as_ptr(),
                label,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                bx,
                bottom_y,
                bw,
                btn_h,
                id,
                small_font,
            );
            out.push((id, h));
            right_x = bx - btn_gap;
        }
    };

    let body_end_y_dip = VERTICAL_INSET_DIP + 18 + AFTER_INDICATOR_DIP + SEAL_SIZE_DIP + ROW_GAP_DIP + 54;

    match &page {
        Page::WelcomeInstall { expanded } => {
            let disc_label = if *expanded { "v 詳細資訊" } else { "> 詳細資訊" };
            let dh = create_child(
                hinst,
                hwnd,
                btn_cls.as_ptr(),
                disc_label,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                margin,
                sc(body_end_y_dip),
                sc(104),
                sc(24),
                ID_BTN_DISCLOSURE,
                small_font,
            );
            created.push((ID_BTN_DISCLOSURE, dh));
            add_btn_row(&mut created, &[(ID_BTN_SECONDARY, "取消", 84), (ID_BTN_PRIMARY, "安裝", 92)]);
        }
        Page::WelcomeUpgrade { expanded, .. } => {
            let disc_label = if *expanded { "v 詳細資訊" } else { "> 詳細資訊" };
            let dh = create_child(
                hinst,
                hwnd,
                btn_cls.as_ptr(),
                disc_label,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                margin,
                sc(body_end_y_dip + 12),
                sc(104),
                sc(24),
                ID_BTN_DISCLOSURE,
                small_font,
            );
            created.push((ID_BTN_DISCLOSURE, dh));
            add_btn_row(&mut created, &[(ID_BTN_SECONDARY, "取消", 84), (ID_BTN_PRIMARY, "更新", 92)]);
        }
        Page::WelcomeMaintain { .. } => {
            add_btn_row(
                &mut created,
                &[
                    (ID_BTN_TERTIARY, "取消", 84),
                    (ID_BTN_SECONDARY, "解除安裝", 96),
                    (ID_BTN_PRIMARY, "修復", 92),
                ],
            );
        }
        Page::NewerInstalled { .. } | Page::NotInstalledNotice => {
            add_btn_row(&mut created, &[(ID_BTN_PRIMARY, "關閉", 92)]);
        }
        Page::UninstallConfirm {
            can_back,
            keep_settings,
            keep_memory,
            ..
        } => {
            let chk_y = sc(body_end_y_dip + 6);
            let chk1 = create_child(
                hinst,
                hwnd,
                btn_cls.as_ptr(),
                "保留設定",
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                0,
                margin,
                chk_y,
                content_w,
                sc(24),
                ID_CHK_KEEP_SETTINGS,
                small_font,
            );
            let chk2 = create_child(
                hinst,
                hwnd,
                btn_cls.as_ptr(),
                "保留選字記憶",
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                0,
                margin,
                chk_y + sc(30),
                content_w,
                sc(24),
                ID_CHK_KEEP_MEMORY,
                small_font,
            );
            // SAFETY: sets checkbox initial checked states (both default true = fail-closed).
            unsafe {
                SendMessageW(chk1, BM_SETCHECK, if *keep_settings { BST_CHECKED as usize } else { 0 }, 0);
                SendMessageW(chk2, BM_SETCHECK, if *keep_memory { BST_CHECKED as usize } else { 0 }, 0);
            }
            created.push((ID_CHK_KEEP_SETTINGS, chk1));
            created.push((ID_CHK_KEEP_MEMORY, chk2));
            let back_label = if *can_back { "返回" } else { "取消" };
            add_btn_row(&mut created, &[(ID_BTN_SECONDARY, back_label, 84), (ID_BTN_PRIMARY, "解除安裝", 96)]);
        }
        Page::Progress { percent, .. } => {
            let bar_y = sc(VERTICAL_INSET_DIP + 18 + AFTER_INDICATOR_DIP + 42 + ROW_GAP_DIP + 32);
            let style = WS_CHILD | WS_VISIBLE | PBS_SMOOTH | if percent.is_none() { PBS_MARQUEE } else { 0 };
            let pb = create_child(
                hinst,
                hwnd,
                PROGRESS_CLASSW,
                "",
                style,
                0,
                margin,
                bar_y,
                content_w,
                sc(PROGRESS_HEIGHT_DIP),
                ID_PROGRESS_BAR,
                std::ptr::null_mut(),
            );
            sys_win::apply_window_theme(pb, "Explorer");
            // SAFETY: initializes progress bar range/marquee.
            unsafe {
                if let Some(p) = percent {
                    SendMessageW(pb, PBM_SETRANGE32, 0, 100);
                    SendMessageW(pb, PBM_SETPOS, *p as usize, 0);
                } else {
                    SendMessageW(pb, PBM_SETMARQUEE, 1, 30);
                }
            }
            created.push((ID_PROGRESS_BAR, pb));
        }
        Page::Finish { op } => {
            let show_lang_btn = matches!(op, OperationKind::Install | OperationKind::Upgrade) && is_medium;
            if show_lang_btn {
                add_btn_row(&mut created, &[(ID_BTN_SECONDARY, "打開語言設定", 124), (ID_BTN_PRIMARY, "完成", 92)]);
            } else {
                add_btn_row(&mut created, &[(ID_BTN_PRIMARY, "完成", 92)]);
            }
        }
        Page::Error { display, copied } => {
            let box_y = sc(VERTICAL_INSET_DIP + 18 + AFTER_INDICATOR_DIP + 42 + ROW_GAP_DIP + 56);
            let box_h = sc(DETAIL_HEIGHT_DIP);
            let ed = create_child(
                hinst,
                hwnd,
                edit_cls.as_ptr(),
                &display.detail_code_only,
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_READONLY as u32,
                0,
                margin,
                box_y,
                content_w,
                box_h,
                ID_DETAIL_EDIT,
                detail_font,
            );
            created.push((ID_DETAIL_EDIT, ed));

            let copy_label = if *copied { "已拷貝" } else { "拷貝錯誤代碼" };
            let copy_btn = create_child(
                hinst,
                hwnd,
                btn_cls.as_ptr(),
                copy_label,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                margin,
                box_y + box_h + sc(ROW_GAP_DIP),
                sc(118),
                btn_h,
                ID_BTN_COPY_ERR,
                small_font,
            );
            created.push((ID_BTN_COPY_ERR, copy_btn));
            add_btn_row(&mut created, &[(ID_BTN_PRIMARY, "完成", 92)]);
        }
    }

    let is_marquee = matches!(page, Page::Progress { percent: None, .. });
    UI.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            st.children = created;
            st.progress_marquee = is_marquee;
        }
    });

    // SAFETY: triggers repaint of main window.
    unsafe {
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

fn start_operation(start_op: StartOp) {
    let op_kind = start_op.kind();
    let cancel_flag = Arc::new(AtomicBool::new(false));

    let ctx = UI.with(|cell| {
        let mut g = cell.borrow_mut();
        let st = g.as_mut()?;
        st.page = Page::Progress {
            op: op_kind,
            percent: None,
            is_rollback: false,
            cancel_pending: false,
        };
        st.cancel_flag = Some(Arc::clone(&cancel_flag));
        Some((
            st.hwnd as usize,
            st.cfg.mode,
            st.cfg.bundled_version,
            st.cfg.embedded_msi_sha256,
            st.cfg.test_fail,
            st.cfg.facts.clone(),
            st.window_title,
        ))
    });
    let Some((hwnd_raw, mode, bundled_version, embedded_sha, test_fail, facts, window_title)) = ctx else {
        return;
    };

    if let Ok(mut g) = PENDING_PROGRESS.lock() {
        *g = (None, false);
    }
    rebuild_page_controls();

    let self_exe_name = match mode {
        AppMode::Setup => "shanjie-setup.exe",
        AppMode::Maintain => "shanjie-maintain.exe",
    };

    let worker = std::thread::spawn(move || {
        let rc = guard::run(progress::ERROR_INSTALL_FAILURE_CODE, || {
            let api = match MsiApi::load() {
                Ok(a) => a,
                Err(code) => return code,
            };

            let make_callbacks = || {
                let cf = Arc::clone(&cancel_flag);
                UiCallbacks {
                    quiet: false,
                    self_exe_name,
                    self_window_title: window_title,
                    cancel_flag: cf,
                    on_progress: Box::new(move |pct, rollback| {
                        if let Ok(mut g) = PENDING_PROGRESS.lock() {
                            *g = (pct, rollback);
                        }
                        // SAFETY: posts notification to UI window.
                        unsafe {
                            PostMessageW(hwnd_raw as HWND, WM_APP_PROGRESS, 0, 0);
                        }
                    }),
                    on_files_in_use: Box::new(move |apps| {
                        if let Ok(mut g) = FILES_IN_USE_PROMPT.lock() {
                            *g = Some(apps.to_vec());
                        }
                        // SAFETY: synchronous SendMessageW lets the UI thread display the modal prompt cleanly.
                        let resp = unsafe { SendMessageW(hwnd_raw as HWND, WM_APP_FILES_IN_USE, 0, 0) };
                        resp as i32
                    }),
                }
            };

            match start_op {
                StartOp::SetupInstall | StartOp::SetupUpgrade => {
                    let Some(expected) = embedded_sha else {
                        return progress::ERR_EXTRACT_RESOURCE_MISSING;
                    };
                    let extracted = match extract::extract_embedded_msi(
                        bundled_version,
                        &expected,
                        facts.elevated,
                        &facts.user_sid,
                        &facts.user_sid_str,
                    ) {
                        Ok(e) => e,
                        Err(code) => return code,
                    };
                    let props = cli::install_properties(test_fail);
                    let code = api.install_msi(extracted.msi_path_wide(), props, make_callbacks());
                    drop(extracted); // Explicitly ensure cleanup before signalling completion.
                    code
                }
                StartOp::SetupRepair => {
                    let Some(expected) = embedded_sha else {
                        return progress::ERR_EXTRACT_RESOURCE_MISSING;
                    };
                    let extracted = match extract::extract_embedded_msi(
                        bundled_version,
                        &expected,
                        facts.elevated,
                        &facts.user_sid,
                        &facts.user_sid_str,
                    ) {
                        Ok(e) => e,
                        Err(code) => return code,
                    };
                    let props = cli::setup_repair_properties(test_fail);
                    let code = api.install_msi(extracted.msi_path_wide(), props, make_callbacks());
                    drop(extracted);
                    code
                }
                StartOp::MaintainRepair { product_code } => api.configure_product(
                    &product_code,
                    false,
                    cli::maintain_repair_properties(),
                    make_callbacks(),
                ),
                StartOp::Uninstall {
                    product_code,
                    keep_settings,
                    keep_memory,
                } => api.configure_product(
                    &product_code,
                    true,
                    cli::uninstall_properties(keep_settings, keep_memory, test_fail),
                    make_callbacks(),
                ),
            }
        });

        if let Ok(mut g) = PENDING_OP_RESULT.lock() {
            *g = Some((op_kind, rc));
        }
        // SAFETY: notifies UI thread that MSI operation (and any rollback + temp cleanup) is fully finished.
        unsafe {
            PostMessageW(hwnd_raw as HWND, WM_APP_OP_DONE, 0, 0);
        }
    });

    UI.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            st.worker = Some(worker);
        }
    });
}

fn handle_command(ctrl_id: usize, notify: u16) {
    if notify != BN_CLICKED as u16 {
        return;
    }
    enum Action {
        Close,
        ToggleDisclosure,
        Start(StartOp),
        GoUninstallConfirm { product_code: String, can_back: bool },
        GoBackToMaintain,
        ToggleCheck(usize),
        CopyError(String),
        OpenLangSettings,
        None,
    }

    let action = UI.with(|cell| {
        let g = cell.borrow();
        let Some(st) = g.as_ref() else { return Action::None };
        match (&st.page, ctrl_id) {
            (Page::WelcomeInstall { .. }, ID_BTN_DISCLOSURE)
            | (Page::WelcomeUpgrade { .. }, ID_BTN_DISCLOSURE) => Action::ToggleDisclosure,
            (Page::WelcomeInstall { .. }, ID_BTN_PRIMARY) => Action::Start(StartOp::SetupInstall),
            (Page::WelcomeUpgrade { .. }, ID_BTN_PRIMARY) => Action::Start(StartOp::SetupUpgrade),
            (Page::WelcomeInstall { .. } | Page::WelcomeUpgrade { .. }, ID_BTN_SECONDARY) => Action::Close,
            (Page::WelcomeMaintain { product_code, .. }, ID_BTN_PRIMARY) => {
                if st.cfg.mode == AppMode::Setup {
                    Action::Start(StartOp::SetupRepair)
                } else {
                    Action::Start(StartOp::MaintainRepair {
                        product_code: product_code.clone(),
                    })
                }
            }
            (Page::WelcomeMaintain { product_code, .. }, ID_BTN_SECONDARY) => Action::GoUninstallConfirm {
                product_code: product_code.clone(),
                can_back: true,
            },
            (Page::WelcomeMaintain { .. }, ID_BTN_TERTIARY) => Action::Close,
            (Page::NewerInstalled { .. } | Page::NotInstalledNotice | Page::Finish { .. } | Page::Error { .. }, ID_BTN_PRIMARY) => {
                Action::Close
            }
            (Page::Finish { .. }, ID_BTN_SECONDARY) => Action::OpenLangSettings,
            (Page::Error { display, .. }, ID_BTN_COPY_ERR) => Action::CopyError(display.detail_code_only.clone()),
            (
                Page::UninstallConfirm {
                    product_code,
                    keep_settings,
                    keep_memory,
                    ..
                },
                ID_BTN_PRIMARY,
            ) => Action::Start(StartOp::Uninstall {
                product_code: product_code.clone(),
                keep_settings: *keep_settings,
                keep_memory: *keep_memory,
            }),
            (Page::UninstallConfirm { can_back, .. }, ID_BTN_SECONDARY) => {
                if *can_back {
                    Action::GoBackToMaintain
                } else {
                    Action::Close
                }
            }
            (Page::UninstallConfirm { .. }, ID_CHK_KEEP_SETTINGS) => Action::ToggleCheck(ID_CHK_KEEP_SETTINGS),
            (Page::UninstallConfirm { .. }, ID_CHK_KEEP_MEMORY) => Action::ToggleCheck(ID_CHK_KEEP_MEMORY),
            _ => Action::None,
        }
    });

    match action {
        Action::None => {}
        Action::Close => {
            let hwnd = UI.with(|cell| cell.borrow().as_ref().map(|s| s.hwnd));
            if let Some(h) = hwnd {
                // SAFETY: closes main window.
                unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            }
        }
        Action::ToggleDisclosure => {
            UI.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    match &mut st.page {
                        Page::WelcomeInstall { expanded } | Page::WelcomeUpgrade { expanded, .. } => {
                            *expanded = !*expanded;
                        }
                        _ => {}
                    }
                }
            });
            rebuild_page_controls();
        }
        Action::Start(op) => start_operation(op),
        Action::GoUninstallConfirm { product_code, can_back } => {
            UI.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.page = Page::UninstallConfirm {
                        product_code,
                        can_back,
                        keep_settings: true,
                        keep_memory: true,
                    };
                }
            });
            rebuild_page_controls();
        }
        Action::GoBackToMaintain => {
            UI.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let (p, _) = compute_initial_page(&st.cfg, &st.installed_info);
                    st.page = p;
                }
            });
            rebuild_page_controls();
        }
        Action::ToggleCheck(id) => {
            let chk_hwnd = UI.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .and_then(|s| s.children.iter().find(|(cid, _)| *cid == id).map(|(_, h)| *h))
            });
            if let Some(h) = chk_hwnd {
                // SAFETY: reads checkbox state.
                let checked = unsafe { SendMessageW(h, BM_GETCHECK, 0, 0) } == BST_CHECKED as isize;
                UI.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        if let Page::UninstallConfirm {
                            keep_settings,
                            keep_memory,
                            ..
                        } = &mut st.page
                        {
                            if id == ID_CHK_KEEP_SETTINGS {
                                *keep_settings = checked;
                            } else if id == ID_CHK_KEEP_MEMORY {
                                *keep_memory = checked;
                            }
                        }
                    }
                });
            }
        }
        Action::CopyError(text) => {
            let hwnd = UI.with(|cell| cell.borrow().as_ref().map(|s| s.hwnd));
            if let Some(h) = hwnd {
                copy_to_clipboard(h, &text);
                UI.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        if let Page::Error { copied, .. } = &mut st.page {
                            *copied = true;
                        }
                    }
                });
                let btn = UI.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .and_then(|s| s.children.iter().find(|(cid, _)| *cid == ID_BTN_COPY_ERR).map(|(_, h)| *h))
                });
                if let Some(b) = btn {
                    let lbl = wide_nul("已拷貝");
                    // SAFETY: updates button label and repaints.
                    unsafe {
                        SetWindowTextW(b, lbl.as_ptr());
                        InvalidateRect(b, std::ptr::null(), 1);
                    }
                }
            }
        }
        Action::OpenLangSettings => {
            let info = UI.with(|cell| cell.borrow().as_ref().map(|s| (s.hwnd, s.cfg.facts.clone())));
            if let Some((hwnd, facts)) = info {
                let _ = sys_win::open_language_settings_if_medium(hwnd, &facts);
            }
        }
    }
}

fn copy_to_clipboard(hwnd: HWND, text: &str) {
    let w = wide_nul(text);
    let byte_len = w.len() * std::mem::size_of::<u16>();
    // SAFETY: standard Win32 clipboard copy of UTF-16 NUL-terminated text.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if !hmem.is_null() {
            let dst = GlobalLock(hmem) as *mut u16;
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
                GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                    windows_sys::Win32::Foundation::GlobalFree(hmem);
                }
            } else {
                windows_sys::Win32::Foundation::GlobalFree(hmem);
            }
        }
        CloseClipboard();
    }
}

fn handle_progress_update() {
    let (pct, rollback) = PENDING_PROGRESS.lock().map(|g| *g).unwrap_or((None, false));
    let info = UI.with(|cell| {
        let mut g = cell.borrow_mut();
        let st = g.as_mut()?;
        if let Page::Progress {
            percent,
            is_rollback,
            ..
        } = &mut st.page
        {
            *percent = pct;
            *is_rollback = rollback;
        } else {
            return None;
        }
        let pb = st.children.iter().find(|(id, _)| *id == ID_PROGRESS_BAR).map(|(_, h)| *h)?;
        let was_marquee = st.progress_marquee;
        if pct.is_some() {
            st.progress_marquee = false;
        }
        Some((st.hwnd, pb, was_marquee))
    });
    let Some((hwnd, pb, was_marquee)) = info else { return };
    // SAFETY: updates Win32 progress bar outside RefCell borrow.
    unsafe {
        if let Some(p) = pct {
            if was_marquee {
                SendMessageW(pb, PBM_SETMARQUEE, 0, 0);
                // Clear PBS_MARQUEE style bit by setting range and pos.
                let style = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                    pb,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                );
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    pb,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                    style & !(PBS_MARQUEE as isize),
                );
                SendMessageW(pb, PBM_SETRANGE32, 0, 100);
            }
            SendMessageW(pb, PBM_SETPOS, p as usize, 0);
        }
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

fn handle_op_done() {
    let res = PENDING_OP_RESULT.lock().ok().and_then(|mut g| g.take());
    let worker = UI.with(|cell| {
        cell.borrow_mut().as_mut().and_then(|st| {
            st.cancel_flag = None;
            st.worker.take()
        })
    });
    if let Some(w) = worker {
        let _ = w.join();
    }
    let Some((op, code)) = res else { return };

    if progress::is_msi_success(code) {
        let _ = code == ERROR_SUCCESS_REBOOT_REQUIRED_CODE;
        // S3: start shanjie-host.exe ONLY on install/upgrade/repair AND ONLY if plain Medium non-elevated user.
        if matches!(op, OperationKind::Install | OperationKind::Upgrade | OperationKind::Repair) {
            let facts = UI.with(|cell| cell.borrow().as_ref().map(|s| s.cfg.facts.clone()));
            if let Some(f) = facts {
                let _ = sys_win::launch_host_if_medium_user(&f);
            }
        }
        UI.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.page = Page::Finish { op };
            }
        });
    } else if code == ERROR_INSTALL_USEREXIT_CODE {
        UI.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.page = Page::Error {
                    display: progress::format_error(op, code),
                    copied: false,
                };
            }
        });
    } else {
        UI.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.page = Page::Error {
                    display: progress::format_error(op, code),
                    copied: false,
                };
            }
        });
    }
    rebuild_page_controls();
}

fn handle_files_in_use(hwnd: HWND) -> i32 {
    let apps = FILES_IN_USE_PROMPT
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .unwrap_or_default();
    if apps.is_empty() {
        return IDIGNORE;
    }
    let list = apps.join("\r\n• ");
    let msg = format!(
        "下列程式正在使用善解輸入法：\r\n\r\n• {list}\r\n\r\n請先關閉這些程式後按「重試」，或按「繼續」略過（程式重新開啟後會自動完成更新或清除），或按「取消」中止操作。"
    );
    let msg_w = wide_nul(&msg);
    let cap_w = wide_nul("檔案正在使用中");
    // SAFETY: modal native MessageBoxW owned by the main window on the UI thread; no RefCell borrow held.
    let ans = unsafe { MessageBoxW(hwnd, msg_w.as_ptr(), cap_w.as_ptr(), MB_CANCELTRYCONTINUE | MB_ICONWARNING) };
    match ans {
        IDTRYAGAIN => IDRETRY,
        IDCONTINUE => IDIGNORE,
        _ => IDCANCEL,
    }
}

fn paint_seal(hdc: HDC, x: i32, y: i32, dpi: u32, pal: &Palette, seal_font: HFONT) {
    let size = theme::scale_dip(SEAL_SIZE_DIP, dpi);
    let r_outer = (size * 14 / 108).max(4);
    let inset = (size * 6 / 108).max(3);
    let pen_w = (size * 25 / 1080).max(1);
    let r_inner = (r_outer - inset).max(2);

    // SAFETY: standard Win32 GDI drawing with matched object restoration and deletion.
    unsafe {
        let seal_brush = CreateSolidBrush(pal.seal);
        let null_pen = GetStockObject(NULL_PEN);
        let old_b = SelectObject(hdc, seal_brush as HGDIOBJ);
        let old_p = SelectObject(hdc, null_pen);
        RoundRect(hdc, x, y, x + size, y + size, r_outer * 2, r_outer * 2);

        let ring_pen = CreatePen(PS_SOLID, pen_w, pal.bg);
        let null_brush = GetStockObject(NULL_BRUSH);
        SelectObject(hdc, null_brush);
        SelectObject(hdc, ring_pen as HGDIOBJ);
        RoundRect(
            hdc,
            x + inset,
            y + inset,
            x + size - inset,
            y + size - inset,
            r_inner * 2,
            r_inner * 2,
        );

        let old_f = SelectObject(hdc, seal_font as HGDIOBJ);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, pal.bg);
        let glyph = wide_nul("解");
        let mut rc = RECT {
            left: x,
            top: y - theme::scale_dip(1, dpi),
            right: x + size,
            bottom: y + size,
        };
        DrawTextW(
            hdc,
            glyph.as_ptr(),
            -1,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        SelectObject(hdc, old_f);
        SelectObject(hdc, old_p);
        SelectObject(hdc, old_b);
        DeleteObject(ring_pen as HGDIOBJ);
        DeleteObject(seal_brush as HGDIOBJ);
    }
}

fn paint_step_indicator(hdc: HDC, x0: i32, y0: i32, dpi: u32, pal: &Palette, fonts: &Fonts, current: usize) {
    let dot = theme::scale_dip(STEP_DOT_SIZE_DIP, dpi);
    let dot_gap = theme::scale_dip(DOT_LABEL_SPACING_DIP, dpi);
    let item_gap = theme::scale_dip(INDICATOR_SPACING_DIP, dpi);
    let ring_w = theme::scale_dip(1, dpi).max(1);
    let mut x = x0;

    // SAFETY: standard GDI drawing with matched object cleanup.
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        for (idx, label) in STEPS.iter().enumerate() {
            let label_w = wide_nul(label);
            let font = if idx == current { fonts.small_bold } else { fonts.small };
            let old_f = SelectObject(hdc, font as HGDIOBJ);

            let mut calc = RECT { left: 0, top: 0, right: 200, bottom: 32 };
            DrawTextW(hdc, label_w.as_ptr(), -1, &mut calc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
            let text_w = calc.right - calc.left;
            let text_h = calc.bottom - calc.top;
            let dot_y = y0 + (text_h - dot) / 2;

            if idx == current {
                let b = CreateSolidBrush(pal.seal);
                let old_b = SelectObject(hdc, b as HGDIOBJ);
                let old_p = SelectObject(hdc, GetStockObject(NULL_PEN));
                Ellipse(hdc, x, dot_y, x + dot + 1, dot_y + dot + 1);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(b as HGDIOBJ);
            } else if idx < current {
                let b = CreateSolidBrush(pal.dot_done);
                let old_b = SelectObject(hdc, b as HGDIOBJ);
                let old_p = SelectObject(hdc, GetStockObject(NULL_PEN));
                Ellipse(hdc, x, dot_y, x + dot + 1, dot_y + dot + 1);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(b as HGDIOBJ);
            } else {
                let p = CreatePen(PS_SOLID, ring_w, pal.dot_done);
                let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                let old_p = SelectObject(hdc, p as HGDIOBJ);
                Ellipse(hdc, x, dot_y, x + dot, dot_y + dot);
                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
                DeleteObject(p as HGDIOBJ);
            }

            SetTextColor(hdc, if idx == current { pal.fg } else { pal.secondary });
            let mut trc = RECT {
                left: x + dot + dot_gap,
                top: y0,
                right: x + dot + dot_gap + text_w + 4,
                bottom: y0 + text_h + 2,
            };
            DrawTextW(hdc, label_w.as_ptr(), -1, &mut trc, DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(hdc, old_f);
            x = trc.right + item_gap;
        }
    }
}

fn handle_paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
    // SAFETY: BeginPaint/EndPaint pair on WM_PAINT.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_null() {
        return;
    }
    UI.with(|cell| {
        let g = cell.borrow();
        let Some(st) = g.as_ref() else { return };
        let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe {
            GetClientRect(hwnd, &mut client);
            FillRect(hdc, &client, st.brushes.bg);
        }
        let dpi = st.dpi;
        let sc = |d: i32| theme::scale_dip(d, dpi);
        let margin = sc(MARGIN_DIP);
        let top_y = sc(VERTICAL_INSET_DIP);
        let content_w = (client.right - client.left - 2 * margin).max(sc(200));

        paint_step_indicator(hdc, margin, top_y, dpi, &st.palette, &st.fonts, st.page.step_index());

        let header_y = top_y + sc(18 + AFTER_INDICATOR_DIP);
        let (heading, body) = page_texts(&st.page, &st.cfg.bundled_version.display());
        let heading_w = wide_nul(&heading);
        let body_w = wide_nul(&body);

        let title_x = if st.page.shows_seal() {
            paint_seal(hdc, margin, header_y, dpi, &st.palette, st.fonts.seal);
            margin + sc(SEAL_SIZE_DIP + HEADER_GAP_DIP)
        } else {
            margin
        };
        let header_h = if st.page.shows_seal() {
            sc(SEAL_SIZE_DIP)
        } else {
            sc(42)
        };

        unsafe {
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, st.palette.fg);
            let old_f = SelectObject(hdc, st.fonts.title as HGDIOBJ);
            let mut hrc = RECT {
                left: title_x,
                top: header_y,
                right: margin + content_w,
                bottom: header_y + header_h,
            };
            DrawTextW(
                hdc,
                heading_w.as_ptr(),
                -1,
                &mut hrc,
                DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );

            let body_y = header_y + header_h + sc(ROW_GAP_DIP);
            SelectObject(hdc, st.fonts.body as HGDIOBJ);
            SetTextColor(hdc, st.palette.fg);
            let mut brc = RECT {
                left: margin,
                top: body_y,
                right: margin + content_w,
                bottom: client.bottom - sc(VERTICAL_INSET_DIP + BUTTON_HEIGHT_DIP + ROW_GAP_DIP),
            };
            DrawTextW(hdc, body_w.as_ptr(), -1, &mut brc, DT_WORDBREAK | DT_NOPREFIX);

            if st.page.is_expanded() {
                let det_y = sc(VERTICAL_INSET_DIP + 18 + AFTER_INDICATOR_DIP + SEAL_SIZE_DIP + ROW_GAP_DIP + 94);
                let det_w = wide_nul(WELCOME_DETAILS_TEXT);
                SelectObject(hdc, st.fonts.small as HGDIOBJ);
                SetTextColor(hdc, st.palette.secondary);
                let mut drc = RECT {
                    left: margin,
                    top: det_y,
                    right: margin + content_w,
                    bottom: client.bottom - sc(VERTICAL_INSET_DIP + BUTTON_HEIGHT_DIP + ROW_GAP_DIP),
                };
                DrawTextW(hdc, det_w.as_ptr(), -1, &mut drc, DT_WORDBREAK | DT_NOPREFIX);
            }

            SelectObject(hdc, old_f);
        }
    });
    // SAFETY: matches BeginPaint above.
    unsafe { EndPaint(hwnd, &ps) };
}

fn handle_draw_item(dis: &DRAWITEMSTRUCT) {
    UI.with(|cell| {
        let g = cell.borrow();
        let Some(st) = g.as_ref() else { return };
        let ctrl_id = dis.CtlID as usize;
        let is_primary = ctrl_id == ID_BTN_PRIMARY;
        let is_disclosure = ctrl_id == ID_BTN_DISCLOSURE;
        let selected = (dis.itemState & ODS_SELECTED) != 0;
        let disabled = (dis.itemState & ODS_DISABLED) != 0;
        let focused = (dis.itemState & ODS_FOCUS) != 0;

        let mut text_buf = [0u16; 128];
        // SAFETY: reads button text from valid child HWND.
        let len = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW(
                dis.hwndItem,
                text_buf.as_mut_ptr(),
                text_buf.len() as i32,
            )
        } as usize;

        let hdc = dis.hDC;
        let rc = dis.rcItem;
        let rad = theme::scale_dip(BUTTON_RADIUS_DIP, st.dpi) * 2;

        // SAFETY: standard Win32 GDI owner-draw button painting.
        unsafe {
            FillRect(hdc, &rc, st.brushes.bg);
            if is_disclosure {
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, st.palette.secondary);
                let old_f = SelectObject(hdc, st.fonts.small as HGDIOBJ);
                let mut trc = rc;
                DrawTextW(
                    hdc,
                    text_buf.as_ptr(),
                    len as i32,
                    &mut trc,
                    DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_f);
                if focused {
                    DrawFocusRect(hdc, &rc);
                }
                return;
            }

            let fill_col = if is_primary {
                if selected {
                    st.palette.accent_hover
                } else {
                    st.palette.accent
                }
            } else if selected {
                st.palette.btn_pressed
            } else {
                st.palette.btn_bg
            };
            let border_col = if is_primary { fill_col } else { st.palette.border };
            let txt_col = if disabled {
                st.palette.secondary
            } else if is_primary {
                st.palette.accent_fg
            } else {
                st.palette.fg
            };

            let brush = CreateSolidBrush(fill_col);
            let pen = CreatePen(PS_SOLID, 1, border_col);
            let old_b = SelectObject(hdc, brush as HGDIOBJ);
            let old_p = SelectObject(hdc, pen as HGDIOBJ);
            RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, rad, rad);

            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, txt_col);
            let old_f = SelectObject(hdc, st.fonts.small as HGDIOBJ);
            let mut trc = rc;
            DrawTextW(
                hdc,
                text_buf.as_ptr(),
                len as i32,
                &mut trc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(hdc, old_f);
            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            DeleteObject(pen as HGDIOBJ);
            DeleteObject(brush as HGDIOBJ);

            if focused {
                let frc = RECT {
                    left: rc.left + 3,
                    top: rc.top + 3,
                    right: rc.right - 3,
                    bottom: rc.bottom - 3,
                };
                DrawFocusRect(hdc, &frc);
            }
        }
    });
}

fn handle_close(hwnd: HWND) {
    let active_progress = UI.with(|cell| {
        cell.borrow().as_ref().and_then(|st| match &st.page {
            Page::Progress { cancel_pending, .. } => Some((*cancel_pending, st.cancel_flag.clone())),
            _ => None,
        })
    });

    if let Some((already_cancelling, flag)) = active_progress {
        if already_cancelling {
            // Already waiting for MSI rollback to complete; ignore repeated close clicks (S10).
            return;
        }
        let msg = wide_nul("操作正在進行中。確定要取消並還原先前的狀態嗎？");
        let cap = wide_nul("取消操作");
        // SAFETY: modal confirmation outside RefCell borrow.
        let ans = unsafe { MessageBoxW(hwnd, msg.as_ptr(), cap.as_ptr(), MB_YESNO | MB_ICONWARNING) };
        if ans == IDYES {
            if let Some(f) = flag {
                f.store(true, Ordering::Release);
            }
            UI.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if let Page::Progress { cancel_pending, .. } = &mut st.page {
                        *cancel_pending = true;
                    }
                }
            });
            // SAFETY: repaint status text to "正在取消並還原…".
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
        }
        return;
    }

    // SAFETY: no active operation; destroy main window cleanly.
    unsafe { DestroyWindow(hwnd) };
}

fn handle_theme_refresh(hwnd: HWND) {
    let dark = sys_win::is_dark_mode();
    let accent = sys_win::system_accent_color();
    let pal = Palette::for_theme(dark, accent);
    sys_win::apply_dark_title_bar(hwnd, dark);
    UI.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            st.brushes.destroy();
            st.palette = pal;
            st.brushes = Brushes::create(&pal);
        }
    });
    // SAFETY: repaints window with updated palette.
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
}

fn handle_dpi_changed(hwnd: HWND, new_dpi: u32) {
    let dpi = new_dpi.max(96);
    UI.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            st.dpi = dpi;
            st.fonts.destroy();
            st.fonts = Fonts::create(dpi);
        }
    });
    rebuild_page_controls();
    // SAFETY: ensures complete repaint after DPI change.
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(0, || match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            handle_paint(hwnd);
            0
        }
        WM_DRAWITEM => {
            if lparam != 0 {
                // SAFETY: `lparam` points to a valid `DRAWITEMSTRUCT` for the duration of WM_DRAWITEM.
                let dis = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
                handle_draw_item(dis);
            }
            1
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => UI.with(|cell| {
            let g = cell.borrow();
            let Some(st) = g.as_ref() else { return 0 };
            let hdc = wparam as HDC;
            let ctrl = lparam as HWND;
            let is_detail_edit = st.children.iter().any(|&(id, h)| id == ID_DETAIL_EDIT && h == ctrl);
            let (bg, brush) = if is_detail_edit {
                (st.palette.detail_bg, st.brushes.detail_bg)
            } else {
                (st.palette.bg, st.brushes.bg)
            };
            // SAFETY: sets text & background colors for checkboxes / static controls / ES_READONLY edit box.
            unsafe {
                SetTextColor(hdc, st.palette.fg as COLORREF);
                SetBkColor(hdc, bg as COLORREF);
            }
            brush as LRESULT
        }),
        WM_CTLCOLOREDIT => UI.with(|cell| {
            let g = cell.borrow();
            let Some(st) = g.as_ref() else { return 0 };
            let hdc = wparam as HDC;
            // SAFETY: sets text & background colors for read-only error detail box.
            unsafe {
                SetTextColor(hdc, st.palette.fg as COLORREF);
                SetBkColor(hdc, st.palette.detail_bg as COLORREF);
            }
            st.brushes.detail_bg as LRESULT
        }),
        WM_COMMAND => {
            let ctrl_id = wparam & 0xFFFF;
            let notify = ((wparam >> 16) & 0xFFFF) as u16;
            handle_command(ctrl_id, notify);
            0
        }
        WM_APP_PROGRESS => {
            handle_progress_update();
            0
        }
        WM_APP_OP_DONE => {
            handle_op_done();
            0
        }
        WM_APP_FILES_IN_USE => handle_files_in_use(hwnd) as LRESULT,
        WM_SETTINGCHANGE => {
            handle_theme_refresh(hwnd);
            0
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            handle_dpi_changed(hwnd, new_dpi);
            0
        }
        WM_CLOSE => {
            handle_close(hwnd);
            0
        }
        WM_DESTROY => {
            // SAFETY: exits message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_NCDESTROY => {
            UI.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.hwnd = std::ptr::null_mut();
                }
            });
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    })
}

/// Runs the interactive Win32 installer / maintenance UI until the user closes it.
pub fn run(cfg: UiConfig) -> i32 {
    // SAFETY: standard Win32 initialization, window creation, message loop, and teardown.
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&icc);

        let hinst = GetModuleHandleW(std::ptr::null());
        if hinst.is_null() {
            return 3;
        }
        let class_name = window_class_name(cfg.mode);
        let title_str = window_title_for(cfg.mode, cfg.action);
        register_class(hinst, class_name);

        let installed = match MsiApi::load() {
            Ok(api) => match api.detect_installed() {
                Ok(info) => info,
                Err(_) => None,
            },
            Err(_) => None,
        };
        let (initial_page, auto_start) = compute_initial_page(&cfg, &installed);

        let cls_w = wide_nul(class_name);
        let title_w = wide_nul(title_str);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let hwnd = CreateWindowExW(
            0,
            cls_w.as_ptr(),
            title_w.as_ptr(),
            style,
            0,
            0,
            WINDOW_WIDTH_DIP,
            WINDOW_HEIGHT_DIP,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return 3;
        }

        let dpi = GetDpiForWindow(hwnd).max(96);
        let dark = sys_win::is_dark_mode();
        let accent = sys_win::system_accent_color();
        let pal = Palette::for_theme(dark, accent);
        sys_win::apply_dark_title_bar(hwnd, dark);

        resize_window_keep_top(hwnd, dpi, WINDOW_WIDTH_DIP, WINDOW_HEIGHT_DIP);
        // Center on primary screen.
        let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(hwnd, &mut wr);
        let ww = wr.right - wr.left;
        let wh = wr.bottom - wr.top;
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let x = ((sx - ww) / 2).max(0);
        let y = ((sy - wh) / 2).max(0);
        SetWindowPos(hwnd, std::ptr::null_mut(), x, y, ww, wh, SWP_NOZORDER);

        let fonts = Fonts::create(dpi);
        let brushes = Brushes::create(&pal);

        UI.with(|cell| {
            *cell.borrow_mut() = Some(UiState {
                cfg,
                hinst,
                hwnd,
                dpi,
                palette: pal,
                fonts,
                brushes,
                page: initial_page,
                installed_info: installed,
                children: Vec::new(),
                worker: None,
                cancel_flag: None,
                progress_marquee: false,
                window_title: title_str,
            });
        });

        rebuild_page_controls();
        ShowWindow(hwnd, SW_SHOW);
        let _ = EnableWindow(hwnd, 1);

        if let Some(op) = auto_start {
            start_operation(op);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Wait for any worker thread (if still finishing) and release GDI objects cleanly.
        let leftover = UI.with(|cell| {
            cell.borrow_mut().take().map(|mut st| {
                st.fonts.destroy();
                st.brushes.destroy();
                (st.hwnd, st.worker)
            })
        });
        if let Some((live_hwnd, worker)) = leftover {
            if !live_hwnd.is_null() && IsWindow(live_hwnd) != 0 {
                DestroyWindow(live_hwnd);
            }
            if let Some(w) = worker {
                let _ = w.join();
            }
        }
        0
    }
}
