//! The candidate window and prediction bar (docs/spec/windows-tip.md §3.15, §4.3; WIN-W8 §1.2–1.4):
//! a layered Win32 popup in the host app's own process, drawn with Direct2D and DirectWrite, coordinated
//! with `ITfCandidateListUIElement` UILess mode (`uielem.rs`).
//!
//! Security & R2 invariants (W8-01, W8-02, W8-04, W8-07):
//! - Zero `GWLP_USERDATA`, zero `cbWndExtra`, zero `SetPropW`, NEVER `ChangeWindowMessageFilter(Ex)`,
//!   NEVER pointer-bearing `WM_USER`/`WM_APP`.
//! - `WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE => MA_NOACTIVATE` so clicking never steals focus.
//! - Hover redraw cache (`HoverSnap`) and `Show` omit `Debug` and overwrite every `u16` candidate unit
//!   with `0` (`clear_and_zero()`) synchronously on every hide, `hide_later`, destroy, `WM_NCDESTROY`,
//!   failure, drop, and panic path.
//! - `Frame::new(w, h)` strictly enforces `1..=MAX_FRAME_DIM (8192)`.
//! - Before dispatching any `ActionCb` (including `launch_settings()`), `STATE` `RefCell` borrow is dropped
//!   and a `Cell<bool>` `DISPATCHING` re-entrancy guard prevents nested callback panic.
//! - `hide_later()` zeroes both UILess and D2D caches synchronously and schedules an HWND-independent
//!   generation-guarded `SetTimer(None, ...)` via `uielem::schedule_hide_later` so UILess mode (`bshow == FALSE`,
//!   no D2D `HWND`) always ends its UIElement once outside the edit session without closing newer UIElements.

#[cfg(windows)]
use crate::candlayout::{self, CandLayout, ControlsLayout, FooterSpec, HitRegion, HitTarget, Metrics, Mode, Rect, ScrollDotsLayout, MAX_FRAME_DIM};
#[cfg(windows)]
use crate::dll;
#[cfg(windows)]
use crate::guard;
#[cfg(windows)]
use crate::poll;
#[cfg(windows)]
use crate::timing;
#[cfg(windows)]
use crate::uielem;
#[cfg(windows)]
use shanjie_win_proto::{ClientConfig, Out};
#[cfg(windows)]
use std::cell::{Cell, RefCell};
#[cfg(windows)]
use std::ffi::{c_void, OsString};
#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;
#[cfg(windows)]
use std::rc::Rc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};
#[cfg(windows)]
use std::sync::{Mutex, Once, OnceLock, PoisonError};
#[cfg(windows)]
use windows::core::{w, BOOL, PCWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F};
#[cfg(windows)]
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_DEBUG_LEVEL_NONE, D2D1_DRAW_TEXT_OPTIONS, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
#[cfg(windows)]
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, MonitorFromRect, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
#[cfg(windows)]
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
#[cfg(windows)]
use windows::Win32::System::Threading::GetCurrentThreadId;
#[cfg(windows)]
use windows::Win32::UI::Accessibility::NotifyWinEvent;
#[cfg(windows)]
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
#[cfg(windows)]
use windows::Win32::UI::TextServices::{ITfComposition, ITfContext, ITfDocumentMgr, ITfUIElementMgr};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, GetWindowThreadProcessId, IsWindow, RegisterClassExW, SetWindowPos, ShowWindow, UpdateLayeredWindow,
    EVENT_OBJECT_IME_CHANGE, EVENT_OBJECT_IME_HIDE, EVENT_OBJECT_IME_SHOW, GA_ROOT, HWND_TOPMOST, MA_NOACTIVATE, OBJID_CLIENT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_CANCELMODE, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_SETTINGCHANGE, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Maximum rows shown in the single-column candidate window (digits 1–9).
pub(crate) const MAX_VISIBLE_ROWS: usize = 9;

/// Single UTF-16 digit shortcut label (`'1'`..`'9'`) for candidate index `0..9`,
/// or `None` for `idx >= 9` so indices beyond 9 never overflow ASCII into `':'`..`'K'`.
pub(crate) fn candidate_digit_label(idx: usize) -> Option<[u16; 1]> {
    (idx < MAX_VISIBLE_ROWS).then(|| [u16::from(b'1') + idx as u16])
}

/// Bounds a single-column candidate list to at most `MAX_VISIBLE_ROWS` rows and clamps `selected` into `0..count`.
pub(crate) fn visible_bounds(len: usize, selected: usize) -> Option<(usize, usize)> {
    let count = len.min(MAX_VISIBLE_ROWS);
    if count == 0 {
        return None;
    }
    Some((count, selected.min(count - 1)))
}

/// `WM_MOUSELEAVE` (`WinUser.h`, `0x02A3`).
#[cfg(windows)]
const WM_MOUSELEAVE: u32 = 0x02A3;

// ---- sizes and colours (docs/spec/windows-tip.md §4.3) ----

/// The window class: the acceptance run finds the window by this name.
#[cfg(windows)]
const CLASS_NAME: PCWSTR = w!("ShanjieDevCandidate");
/// The font: the system UI font of Traditional Chinese Windows, taken from the system collection only (no font file loader, no path, no variable).
#[cfg(windows)]
const FONT: PCWSTR = w!("Microsoft JhengHei UI");
#[cfg(windows)]
const LOCALE: PCWSTR = w!("zh-TW");
/// A text wider than the window is cut at a character with an ellipsis.
#[cfg(windows)]
const TRIM: DWRITE_TRIMMING = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };

/// 24-bit neutral-grey palette of Microsoft Zhuyin measured in §4.3, plus §4.3 footer divider colours (`#EFEBEF` light / `#393C39` dark).
#[cfg(windows)]
struct Theme {
    window: u32,
    border: u32,
    selected: u32,
    hover: u32,
    bar: u32,
    text: u32,
    number: u32,
    number_selected: u32,
    divider: u32,
    icon: u32,
    icon_disabled: u32,
    dot_inactive: u32,
}

#[cfg(windows)]
const LIGHT: Theme = Theme {
    window: 0xF9F9F9,
    border: 0xEAEAEA,
    selected: 0xF0F0F0,
    hover: 0xF3F3F3,
    bar: 0x0067C0,
    text: 0x1A1A1A,
    number: 0x5F5F5F,
    number_selected: 0x5B5B5B,
    divider: 0xEFEBEF,
    icon: 0x5F5F5F,
    icon_disabled: 0xBFBFBF,
    dot_inactive: 0xC8C8C8,
};

#[cfg(windows)]
const DARK: Theme = Theme {
    window: 0x2C2C2C,
    border: 0x1F1F1F,
    selected: 0x383838,
    hover: 0x333333,
    bar: 0x4CC2FF,
    text: 0xFFFFFF,
    number: 0xCFCFCF,
    number_selected: 0xD2D2D2,
    divider: 0x393C39,
    icon: 0xCFCFCF,
    icon_disabled: 0x626262,
    dot_inactive: 0x606060,
};

#[cfg(windows)]
fn color(rgb: u32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a: 1.0 }
}

#[cfg(windows)]
fn rect_f(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left as f32, top: r.top as f32, right: r.right as f32, bottom: r.bottom as f32 }
}

/// Constructs `windows_numerics::Vector2` (`[f32; 2]`) without adding a new crate dependency to `Cargo.lock`.
#[cfg(windows)]
fn origin<T>(x: f32, y: f32) -> T {
    const { assert!(std::mem::size_of::<T>() == 8) };
    // SAFETY: `T` is `windows_numerics::Vector2` (two `f32`, `repr(C)`, X then Y) at every call site.
    unsafe { std::mem::transmute_copy(&[x, y]) }
}

#[cfg(windows)]
fn rounded(r: Rect, radius: i32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect_f(r), radiusX: radius.max(0) as f32, radiusY: radius.max(0) as f32 }
}

/// `AppsUseLightTheme` of `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`: -1 unread, 0 dark, 1 light.
#[cfg(windows)]
static LIGHT_THEME: AtomicI8 = AtomicI8::new(-1);

#[cfg(windows)]
fn light_theme() -> bool {
    match LIGHT_THEME.load(Ordering::Relaxed) {
        -1 => {
            let mut data = 1u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            // SAFETY: `data` and `size` are live locals sized for one DWORD; strings are NUL-terminated literals.
            let rc = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                    w!("AppsUseLightTheme"),
                    RRF_RT_REG_DWORD,
                    None,
                    Some((&mut data as *mut u32).cast::<c_void>()),
                    Some(&mut size),
                )
            };
            let light = rc.is_err() || data != 0;
            LIGHT_THEME.store(light as i8, Ordering::Relaxed);
            light
        }
        v => v == 1,
    }
}

// ---- what the key / poll handler hands over ----

/// Cached once per host process via `GetModuleFileNameW(None, ...)` (AppContainer-safe, zero per-key OS calls).
#[cfg(windows)]
pub fn host_is_browser() -> bool {
    static IS_BROWSER: OnceLock<bool> = OnceLock::new();
    *IS_BROWSER.get_or_init(|| {
        let mut cap = 512usize;
        loop {
            let mut buf = vec![0u16; cap];
            // SAFETY: `buf` holds `cap` UTF-16 units; `None` queries this host executable.
            let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
            if n == 0 {
                return false;
            }
            if n < cap {
                let path = OsString::from_wide(&buf[..n]);
                let base = std::path::Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or("");
                return poll::is_browser_exe(base);
            }
            if cap >= 65536 {
                return false;
            }
            cap *= 2;
        }
    })
}

/// One update of the popup window / UILess element, built inside an edit session (`capture`) and presented outside it.
/// Intentionally omits `Debug` and zeroes candidate buffers on `Drop` (R2 / W8-04).
#[cfg(windows)]
pub struct Show {
    /// Anchor text rectangle from `GetTextExt` (active span's first scalar, falling back to full composition; `None` if unavailable; UILess can still present when `selected.is_some()`).
    pub rect: Option<RECT>,
    /// Window from `ITfContextView::GetWnd` (only used when belonging to this thread).
    pub owner: HWND,
    /// Document manager for `ITfCandidateListUIElement::GetDocumentMgr`.
    pub doc_mgr: Option<ITfDocumentMgr>,
    pub items: Vec<Vec<u16>>,
    /// `None` for passive prediction row (never opens UIElement); `Some(i)` for candidate window or entered prediction row.
    pub selected: Option<usize>,
    pub mode: Mode,
    pub columns: u8,
    pub candidate_first: u32,
    pub candidate_total: u32,
    pub key_scheme: u8,
    /// Whether the settings gear button is permitted by the caller token (W8-01).
    pub show_settings: bool,
    /// When the `Out` arrived (`timing::now_us`): event 66 starts there.
    pub t_out: u64,
}

#[cfg(windows)]
impl Drop for Show {
    fn drop(&mut self) {
        for item in &mut self.items {
            uielem::zero_u16_slice(item.as_mut_slice());
        }
    }
}

/// Read inside an edit session: applies the shared `BrowserFirstSyllable`, 5-scope password/PIN, and Win32
/// Edit/RichEdit `ES_PASSWORD` gates (WIN-W4 F8 / W8-04; `PRIVATE_ONLY` codes `4/5/6/60/61` still show the window),
/// captures `doc_mgr` and `GetTextExt`. Returns `None` when neither D2D nor UILess may show.
#[cfg(windows)]
pub fn capture(
    ec: u32,
    ctx: &ITfContext,
    composition: &ITfComposition,
    out: &Out,
    cfg: &ClientConfig,
    t_out: u64,
    suppress_cand: bool,
) -> Option<Show> {
    if suppress_cand {
        return None;
    }
    let (mode, selected) = candlayout::mode_of(out)?;
    if poll::hides_first_syllable_row(cfg, out, host_is_browser()) {
        return None;
    }
    // SAFETY: live interfaces; out parameters are locals.
    unsafe {
        // Shared password/PIN & Edit/RichEdit ES_PASSWORD gate for BOTH D2D popup and ITfUIElementMgr (WIN-W4 F8 / W8-04).
        if crate::privacy_gate::classify_context_edit(ctx) == crate::privacy_gate::HwndEditKind::Password {
            return None;
        }
        let range = composition.GetRange().ok()?;
        if crate::privacy_gate::sample_range(ec, ctx, &range, false).suppress_cand {
            return None;
        }
        let doc_mgr = ctx.GetDocumentMgr().ok();
        let (rect, owner) = match ctx.GetActiveView().ok() {
            Some(view) => {
                let mut r = RECT::default();
                let mut clipped = BOOL(0);
                let mut anchored = false;
                if let Some((start, len)) = candlayout::anchor_span(out) {
                    if let Some(sub) = crate::doc::sub_range(ec, &range, start, len) {
                        if view.GetTextExt(ec, &sub, &mut r, &mut clipped).is_ok()
                            && candlayout::rect_usable(r.left, r.top, r.right, r.bottom)
                        {
                            anchored = true;
                        }
                    }
                }
                if anchored {
                    (Some(r), view.GetWnd().unwrap_or_default())
                } else {
                    r = RECT::default();
                    clipped = BOOL(0);
                    if view.GetTextExt(ec, &range, &mut r, &mut clipped).is_ok() {
                        (Some(r), view.GetWnd().unwrap_or_default())
                    } else {
                        (None, HWND::default())
                    }
                }
            }
            None => (None, HWND::default()),
        };
        // Passive prediction rows never use UILess; if no text rect is available, nothing can be drawn.
        if selected.is_none() && rect.is_none() {
            return None;
        }
        Some(Show {
            rect,
            owner,
            doc_mgr,
            items: out.candidates.clone(),
            selected,
            mode,
            columns: out.candidate_columns,
            candidate_first: out.candidate_first,
            candidate_total: out.candidate_total,
            key_scheme: cfg.key_scheme,
            show_settings: crate::tip::can_launch_settings(),
            t_out,
        })
    }
}

/// Compact English-run break hint (`"空白：英文斷開"`, WIN-W3 §1.3). Built inside an edit session and
/// drawn after it while keeping `page_keys_open == false` / `sel_open == false` in `TextService`.
#[cfg(windows)]
pub struct HintShow {
    pub rect: RECT,
    pub owner: HWND,
    pub t_out: u64,
}

/// Captures the composition's screen rectangle for `"空白：英文斷開"`, suppressing `GetTextExt` in password/PIN
/// fields, Win32 Edit/RichEdit `ES_PASSWORD` controls, and fail-closed `InputScope` errors via `privacy_gate`
/// (preserving Win11 `RichEditNonPassword` initial `E_FAIL` allowance so Notepad still shows the hint).
#[cfg(windows)]
pub fn capture_hint(ec: u32, ctx: &ITfContext, composition: &ITfComposition, t_out: u64, suppress_cand: bool) -> Option<HintShow> {
    if suppress_cand {
        return None;
    }
    // SAFETY: live interfaces inside an edit session; `rect` and `clipped` are stack locals.
    unsafe {
        let edit_kind = crate::privacy_gate::classify_context_edit(ctx);
        if edit_kind == crate::privacy_gate::HwndEditKind::Password {
            return None;
        }
        let allow_e_fail = matches!(edit_kind, crate::privacy_gate::HwndEditKind::RichEditNonPassword);
        let range = composition.GetRange().ok()?;
        if crate::privacy_gate::sample_range(ec, ctx, &range, allow_e_fail).blocks_hint() {
            return None;
        }
        let view = ctx.GetActiveView().ok()?;
        let mut rect = RECT::default();
        let mut clipped = BOOL(0);
        view.GetTextExt(ec, &range, &mut rect, &mut clipped).ok()?;
        let owner = view.GetWnd().unwrap_or_default();
        Some(HintShow { rect, owner, t_out })
    }
}

/// Pure predicate for password and PIN `InputScope` numeric values (derived from `privacy_gate::classify_scopes`).
pub(crate) fn is_password_scope_id(scope: i32) -> bool {
    crate::privacy_gate::classify_scopes(&[scope]).suppress_cand
}

// ---- mouse & wheel actions dispatched from wnd_proc to TextService ----

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CandAction {
    Pick(u32),
    Page(i8),
    Expand { vertical: bool },
    Settings,
}

#[cfg(windows)]
pub type ActionCb = Rc<dyn Fn(CandAction)>;

/// Minimal redraw snapshot for hover highlight while visible. No `Debug`; zeroes every `u16` on clear/drop (W8-04).
#[cfg(windows)]
struct HoverSnap {
    items: Vec<Vec<u16>>,
    mode: Mode,
    selected: Option<usize>,
    footer: FooterSpec,
    metrics: Metrics,
    light: bool,
    work_w: i32,
    work_h: i32,
    x: i32,
    y: i32,
}

#[cfg(windows)]
impl HoverSnap {
    fn clear_and_zero(&mut self) {
        for item in &mut self.items {
            uielem::zero_u16_slice(item.as_mut_slice());
            item.clear();
            item.shrink_to_fit();
        }
        self.items.clear();
        self.items.shrink_to_fit();
    }
}

#[cfg(windows)]
impl Drop for HoverSnap {
    fn drop(&mut self) {
        self.clear_and_zero();
    }
}

#[cfg(windows)]
struct State {
    hwnd: HWND,
    owner: HWND,
    shown: bool,
    passive: bool,
    waiting: bool,
    mode: Option<Mode>,
    multi_page: bool,
    regions: Vec<HitRegion>,
    pressed: Option<HitTarget>,
    hover: Option<HitTarget>,
    tracking_leave: bool,
    wheel_accum: i32,
    on_action: Option<ActionCb>,
    hover_snap: Option<HoverSnap>,
}

#[cfg(windows)]
impl State {
    fn clear_interactive_and_zero(&mut self) {
        self.waiting = false;
        self.multi_page = false;
        self.regions.clear();
        self.pressed = None;
        self.hover = None;
        self.tracking_leave = false;
        self.wheel_accum = 0;
        self.on_action = None;
        if let Some(mut snap) = self.hover_snap.take() {
            snap.clear_and_zero();
        }
    }
}

#[cfg(windows)]
impl Drop for State {
    fn drop(&mut self) {
        self.clear_interactive_and_zero();
    }
}

#[cfg(windows)]
thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// Re-entrancy guard preventing nested callback dispatch inside `wnd_proc` (W8-02).
    static DISPATCHING: Cell<bool> = const { Cell::new(false) };
}

#[cfg(windows)]
struct DispatchGuard;
#[cfg(windows)]
impl DispatchGuard {
    fn enter() -> Option<Self> {
        DISPATCHING.with(|d| {
            if d.get() {
                None
            } else {
                d.set(true);
                Some(Self)
            }
        })
    }
}
#[cfg(windows)]
impl Drop for DispatchGuard {
    fn drop(&mut self) {
        DISPATCHING.with(|d| d.set(false));
    }
}

#[cfg(windows)]
fn dispatch_action(cb: ActionCb, action: CandAction) {
    let Some(_guard) = DispatchGuard::enter() else { return };
    cb(action);
}

#[cfg(windows)]
static CLASS: Once = Once::new();
#[cfg(windows)]
static CLASS_OK: AtomicBool = AtomicBool::new(false);
/// The first window of the process has been made (event 67 is written once).
#[cfg(windows)]
static FIRST_DONE: AtomicBool = AtomicBool::new(false);

/// The class has been registered (or the attempt failed): the DLL has a window procedure that windows may still use, so it must not unload.
#[cfg(windows)]
pub fn attempted() -> bool {
    CLASS.is_completed()
}

/// A window of this thread that still exists.
#[cfg(windows)]
fn mine(h: HWND) -> bool {
    // SAFETY: plain queries on a handle that may be stale; both calls fail cleanly on one.
    unsafe { !h.0.is_null() && IsWindow(Some(h)).as_bool() && GetWindowThreadProcessId(h, None) == GetCurrentThreadId() }
}

#[cfg(windows)]
fn state() -> Option<(HWND, HWND, bool)> {
    STATE.with(|s| s.try_borrow().ok().and_then(|g| g.as_ref().map(|st| (st.hwnd, st.owner, st.shown))))
}

#[cfg(windows)]
fn is_d2d_shown() -> bool {
    state().is_some_and(|(_, _, shown)| shown)
}

/// Whether a passive prediction row is currently displayed on this thread.
#[cfg(windows)]
pub fn is_passive_shown() -> bool {
    STATE.with(|s| s.try_borrow().ok().is_some_and(|g| g.as_ref().is_some_and(|st| st.shown && st.passive)))
}

/// Whether the displayed passive prediction row is currently retained inert (`waiting = true`).
#[cfg(windows)]
pub fn is_waiting() -> bool {
    STATE.with(|s| s.try_borrow().ok().is_some_and(|g| g.as_ref().is_some_and(|st| st.shown && st.waiting)))
}

/// Marks the currently displayed passive prediction row as inert (`waiting`) or interactive (`!waiting`).
#[cfg(windows)]
pub fn set_waiting(waiting: bool) {
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            if let Some(st) = g.as_mut() {
                st.waiting = waiting;
                if waiting {
                    st.pressed = None;
                    st.hover = None;
                    st.wheel_accum = 0;
                }
            }
        }
    });
}

#[cfg(windows)]
fn set_shown(shown: bool) {
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            if let Some(st) = g.as_mut() {
                st.shown = shown;
                if !shown {
                    st.passive = false;
                    st.mode = None;
                    st.clear_interactive_and_zero();
                }
            }
        }
    });
}

#[cfg(windows)]
fn client_xy(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0 as isize;
    let x = (raw & 0xFFFF) as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// Takes the window out of `STATE` and destroys it (state first: `DestroyWindow` sends `WM_NCDESTROY` to the procedure).
#[cfg(windows)]
fn destroy_window() {
    let taken = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut g| g.take()));
    if let Some(mut st) = taken {
        st.clear_interactive_and_zero();
        if mine(st.hwnd) {
            // SAFETY: a window of this thread; the procedure runs here.
            unsafe {
                let _ = DestroyWindow(st.hwnd);
            }
        }
    }
}

/// The owner of the window: the view's window, else the root of the focus window, each only when it belongs to this thread (an owner of
/// another thread would tie input queues together, and one of another process is out of reach for a Medium window); else none.
#[cfg(windows)]
fn pick_owner(hint: HWND) -> HWND {
    let root = |h: HWND| -> HWND {
        if h.0.is_null() {
            return HWND::default();
        }
        // SAFETY: plain query.
        let r = unsafe { GetAncestor(h, GA_ROOT) };
        if mine(r) {
            r
        } else {
            HWND::default()
        }
    };
    let a = root(hint);
    if !a.0.is_null() {
        return a;
    }
    // SAFETY: plain query.
    root(unsafe { GetFocus() })
}

/// Per-Monitor V2 awareness for this thread while it lives, the previous context put back on every path (a panic included). The DLL declares
/// no awareness of its own (the host app's choice stands); the window and the monitor queries need the real pixels.
#[cfg(windows)]
struct DpiScope(DPI_AWARENESS_CONTEXT);

#[cfg(windows)]
impl DpiScope {
    fn enter() -> Self {
        // SAFETY: no preconditions; returns previous context (null on failure).
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

#[cfg(windows)]
impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: restores the context captured in `enter`.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

#[cfg(windows)]
fn register_class() -> bool {
    CLASS.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: dll::module().into(),
            lpszClassName: CLASS_NAME,
            // Explicitly zero `cbWndExtra` (W8-02).
            cbWndExtra: 0,
            ..Default::default()
        };
        // SAFETY: fully initialised class of this DLL, not global; never unregistered (`attempted()`).
        CLASS_OK.store(unsafe { RegisterClassExW(&wc) } != 0, Ordering::Release);
    });
    CLASS_OK.load(Ordering::Acquire)
}

#[cfg(windows)]
fn target_to_action(target: HitTarget, mode: Option<Mode>) -> CandAction {
    match target {
        HitTarget::Item(idx) => CandAction::Pick(idx as u32),
        HitTarget::PrevPage => CandAction::Page(-1),
        HitTarget::NextPage => CandAction::Page(1),
        HitTarget::Expand => CandAction::Expand { vertical: matches!(mode, Some(Mode::VerticalCand)) },
        HitTarget::Settings => CandAction::Settings,
    }
}

/// Redraws the currently visible window to reflect an updated `hover` target (only while `shown && !waiting`).
#[cfg(windows)]
fn redraw_hover() {
    let snap_data = STATE.with(|s| {
        let Ok(g) = s.try_borrow() else { return None };
        let st = g.as_ref()?;
        if !st.shown || st.waiting || !mine(st.hwnd) {
            return None;
        }
        let snap = st.hover_snap.as_ref()?;
        Some((
            st.hwnd,
            snap.items.clone(),
            snap.mode,
            snap.selected,
            snap.footer,
            snap.metrics,
            snap.light,
            snap.work_w,
            snap.work_h,
            snap.x,
            snap.y,
            st.hover,
        ))
    });
    let Some((hwnd, mut items, mode, selected, footer, m, light, work_w, work_h, x, y, hover)) = snap_data else {
        return;
    };
    let _dpi = DpiScope::enter();
    if let Some((d2d, dw)) = factories() {
        if let Some((frame, _)) = draw_mode(&d2d, &dw, &m, mode, &items, selected, hover, footer, light, work_w, work_h) {
            let _ = present(hwnd, &frame, x, y);
        }
    }
    for item in &mut items {
        uielem::zero_u16_slice(item.as_mut_slice());
    }
}

/// Strictly bounded window procedure (W8-02):
/// - `WM_MOUSEACTIVATE` => `MA_NOACTIVATE`
/// - `WM_MOUSEMOVE` + `TrackMouseEvent(TME_LEAVE)` + `WM_MOUSELEAVE` for hover highlight
/// - `WM_LBUTTONDOWN` -> `WM_LBUTTONUP` paired on identical `HitTarget` only when `shown && !waiting`
/// - `WM_MOUSEWHEEL` saturating `i16 -> i32` emitting AT MOST 1 `CandAction::Page` per message
/// - `WM_CANCELMODE` / `WM_CAPTURECHANGED` / `WM_NCDESTROY` clear all interactive state (and zero cache on destroy)
/// - Drops `STATE` borrow and acquires `DISPATCHING` guard BEFORE invoking any callback
/// - Zero `GWLP_USERDATA`, zero `SetPropW`, zero `ChangeWindowMessageFilter(Ex)`, zero `WM_USER`/`WM_APP`.
#[cfg(windows)]
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(
        LRESULT(0),
        || match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE => {
                let (x, y) = client_xy(lparam);
                let (need_track, need_redraw) = STATE.with(|s| {
                    let Ok(mut g) = s.try_borrow_mut() else { return (false, false) };
                    let Some(st) = g.as_mut() else { return (false, false) };
                    if st.hwnd != hwnd || !st.shown || st.waiting {
                        return (false, false);
                    }
                    let track = !st.tracking_leave;
                    if track {
                        st.tracking_leave = true;
                    }
                    let next = candlayout::hit_test_regions(&st.regions, x, y);
                    let changed = next != st.hover;
                    if changed {
                        st.hover = next;
                    }
                    (track, changed)
                });
                if need_track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: valid local `TRACKMOUSEEVENT` for this thread's window.
                    if unsafe { TrackMouseEvent(&mut tme) }.is_err() {
                        STATE.with(|s| {
                            if let Ok(mut g) = s.try_borrow_mut() {
                                if let Some(st) = g.as_mut() {
                                    if st.hwnd == hwnd {
                                        st.tracking_leave = false;
                                    }
                                }
                            }
                        });
                    }
                }
                if need_redraw {
                    redraw_hover();
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                let need_redraw = STATE.with(|s| {
                    let Ok(mut g) = s.try_borrow_mut() else { return false };
                    let Some(st) = g.as_mut() else { return false };
                    if st.hwnd != hwnd {
                        return false;
                    }
                    st.tracking_leave = false;
                    st.hover.take().is_some() && st.shown && !st.waiting
                });
                if need_redraw {
                    redraw_hover();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = client_xy(lparam);
                STATE.with(|s| {
                    if let Ok(mut g) = s.try_borrow_mut() {
                        if let Some(st) = g.as_mut() {
                            if st.hwnd == hwnd && st.shown && !st.waiting {
                                st.pressed = candlayout::hit_test_regions(&st.regions, x, y);
                            } else {
                                st.pressed = None;
                            }
                        }
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = client_xy(lparam);
                let hit = STATE.with(|s| {
                    s.try_borrow_mut().ok().and_then(|mut g| {
                        let st = g.as_mut()?;
                        let down = st.pressed.take()?;
                        if st.hwnd == hwnd && st.shown && !st.waiting && candlayout::hit_test_regions(&st.regions, x, y) == Some(down) {
                            let action = target_to_action(down, st.mode);
                            st.on_action.clone().map(|cb| (cb, action))
                        } else {
                            None
                        }
                    })
                });
                if let Some((cb, action)) = hit {
                    dispatch_action(cb, action);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta_raw = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let step = STATE.with(|s| {
                    s.try_borrow_mut().ok().and_then(|mut g| {
                        let st = g.as_mut()?;
                        if st.hwnd != hwnd || !st.shown || st.waiting || !st.multi_page {
                            return None;
                        }
                        let (next_accum, page_delta) = candlayout::wheel_step(st.wheel_accum, delta_raw);
                        st.wheel_accum = next_accum;
                        let d = page_delta?;
                        st.on_action.clone().map(|cb| (cb, CandAction::Page(d)))
                    })
                });
                if let Some((cb, action)) = step {
                    dispatch_action(cb, action);
                }
                LRESULT(0)
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                STATE.with(|s| {
                    if let Ok(mut g) = s.try_borrow_mut() {
                        if let Some(st) = g.as_mut() {
                            if st.hwnd == hwnd {
                                st.pressed = None;
                                st.hover = None;
                                st.tracking_leave = false;
                                st.wheel_accum = 0;
                            }
                        }
                    }
                });
                // SAFETY: default procedure for the message received.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_NCDESTROY => {
                STATE.with(|s| {
                    if let Ok(mut g) = s.try_borrow_mut() {
                        if g.as_ref().is_some_and(|st| st.hwnd == hwnd) {
                            if let Some(mut st) = g.take() {
                                st.clear_interactive_and_zero();
                            }
                        }
                    }
                });
                // SAFETY: default procedure for the message received.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_SETTINGCHANGE => {
                if is_immersive_color_set(lparam) {
                    LIGHT_THEME.store(-1, Ordering::Relaxed);
                    crate::langbar::notify_theme_changed_on_thread();
                }
                // SAFETY: as above.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // SAFETY: as above; `WM_GETOBJECT` and everything else take the system's answer.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        },
        || {
            clear_d2d_state_and_zero_now();
            uielem::clear_cache_now();
        },
    )
}

/// `lparam` of `WM_SETTINGCHANGE` is a string pointer or null: it is read for at most 32 units, up to the first NUL, and compared with the name.
#[cfg(windows)]
fn is_immersive_color_set(lparam: LPARAM) -> bool {
    const NAME: [u16; 17] = utf16(*b"ImmersiveColorSet");
    let p = lparam.0 as *const u16;
    if p.is_null() {
        return false;
    }
    for (i, want) in NAME.iter().enumerate() {
        // SAFETY: system passes a NUL-terminated string; mismatch or NUL stops before end.
        if unsafe { *p.add(i) } != *want {
            return false;
        }
    }
    // SAFETY: 17 units matched, so next unit is at least the NUL.
    unsafe { *p.add(NAME.len()) == 0 }
}

#[cfg(windows)]
const fn utf16<const N: usize>(s: [u8; N]) -> [u16; N] {
    let mut o = [0u16; N];
    let mut i = 0;
    while i < N {
        o[i] = s[i] as u16;
        i += 1;
    }
    o
}

// ---- the process's factories ----

#[cfg(windows)]
struct Factories {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
}

#[cfg(windows)]
static FACTORIES: Mutex<Option<Factories>> = Mutex::new(None);

/// One pair per process, made by `prewarm` (or by the first window if that has not run yet); a failed attempt is made again by the next caller.
#[cfg(windows)]
fn factories() -> Option<(ID2D1Factory, IDWriteFactory)> {
    let mut g = FACTORIES.lock().unwrap_or_else(PoisonError::into_inner);
    if g.is_none() {
        let opts = D2D1_FACTORY_OPTIONS { debugLevel: D2D1_DEBUG_LEVEL_NONE };
        // SAFETY: plain factory creation; no debug layer in any build.
        let made = unsafe {
            let d2d = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_MULTI_THREADED, Some(&opts)).ok();
            let dw = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok();
            d2d.zip(dw)
        };
        *g = made.map(|(d2d, dw)| Factories { d2d, dw });
    }
    g.as_ref().map(|f| (f.d2d.clone(), f.dw.clone()))
}

// ---- warming up ----

#[cfg(windows)]
static PREWARM: Once = Once::new();

/// Started by the first key the TIP eats (once per process, on a background thread). That key went through a connection to the host, so
/// `client::attempted()` is already true and the DLL never unloads (`dll.rs`): the thread cannot outlive the module. Do not call this from a
/// path that runs before a connection was attempted (for example `ActivateEx`). It makes the factories and has DirectWrite load the system
/// font collection and the UI font once, so the first window does not pay for it on the key that opens it. Only fixed text is laid out here;
/// nothing of the user's.
#[cfg(windows)]
pub fn prewarm() {
    PREWARM.call_once(|| {
        let _ = std::thread::Builder::new().name("shanjie-cand-warm".into()).spawn(|| {
            guard::run((), warm, || ());
        });
    });
}

#[cfg(windows)]
fn warm() {
    const SAMPLE: [u16; 5] = [0x7684, 0x4E00, 0x662F, 0x6E2C, 0x8A66]; // 的一是測試, fixed text
    let Some((_, dw)) = factories() else { return };
    let Some(f) = format(&dw, 16) else { return };
    if let Some(l) = layout(&dw, &SAMPLE, &f, 1000, 100) {
        let mut tm = DWRITE_TEXT_METRICS::default();
        // SAFETY: live layout and valid out pointer.
        let _ = unsafe { l.GetMetrics(&mut tm) };
    }
}

// ---- drawing ----

/// The two text formats of one size pair, made once per UI thread and reused by every update (a format holds no text).
#[cfg(windows)]
struct Formats {
    text_px: i32,
    number_px: i32,
    text: IDWriteTextFormat,
    number: IDWriteTextFormat,
}

#[cfg(windows)]
thread_local! {
    static FORMATS: RefCell<Option<Formats>> = const { RefCell::new(None) };
}

#[cfg(windows)]
fn formats(dw: &IDWriteFactory, m: &Metrics) -> Option<(IDWriteTextFormat, IDWriteTextFormat)> {
    FORMATS.with(|c| {
        let mut c = c.borrow_mut();
        let fresh = c.as_ref().is_none_or(|f| f.text_px != m.font_px || f.number_px != m.number_font_px);
        if fresh {
            *c = Some(Formats { text_px: m.font_px, number_px: m.number_font_px, text: format(dw, m.font_px)?, number: format(dw, m.number_font_px)? });
        }
        c.as_ref().map(|f| (f.text.clone(), f.number.clone()))
    })
}

/// A 32 bpp top-down DIB selected into a memory DC; released on drop. Strictly capped at `<= MAX_FRAME_DIM (8192)` px (W8-07).
#[cfg(windows)]
struct Frame {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

#[cfg(windows)]
impl Frame {
    fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 || w > MAX_FRAME_DIM || h > MAX_FRAME_DIM {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: memory DC and zeroed DIB section within `1..=8192`; every failure frees resources.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bitmap.into());
            Some(Self { dc, bitmap, old, w, h })
        }
    }
}

#[cfg(windows)]
impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: DC and bitmap created in `new`, released once.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(windows)]
fn format(dw: &IDWriteFactory, px: i32) -> Option<IDWriteTextFormat> {
    // SAFETY: plain DirectWrite calls with live arguments.
    unsafe {
        let f = dw.CreateTextFormat(FONT, None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px.max(1) as f32, LOCALE).ok()?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).ok()?;
        f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING).ok()?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER).ok()?;
        let sign = dw.CreateEllipsisTrimmingSign(&f).ok()?;
        f.SetTrimming(&TRIM, &sign).ok()?;
        Some(f)
    }
}

#[cfg(windows)]
fn layout(dw: &IDWriteFactory, text: &[u16], f: &IDWriteTextFormat, max_w: i32, max_h: i32) -> Option<IDWriteTextLayout> {
    // SAFETY: plain call with live arguments.
    unsafe { dw.CreateTextLayout(text, f, max_w.max(0) as f32, max_h.max(0) as f32).ok() }
}

/// U+21E5 RIGHTWARDS ARROW TO BAR (`⇥`), drawn in slot 0 of a passive prediction row (docs/spec/prediction.md §8).
#[cfg(windows)]
const TAB_GLYPH: [u16; 1] = [0x21E5];

#[cfg(windows)]
fn measure_width(l: &IDWriteTextLayout) -> Option<i32> {
    let mut tm = DWRITE_TEXT_METRICS::default();
    // SAFETY: live layout and valid out pointer.
    unsafe { l.GetMetrics(&mut tm) }.ok()?;
    Some(tm.widthIncludingTrailingWhitespace.ceil() as i32)
}

#[cfg(windows)]
#[derive(Clone, Copy)]
enum ChevronDir {
    Up,
    Down,
    Left,
    Right,
}

/// Draws a DPI-scaled crisp vector chevron (`▲▼◀▶`) centred inside `r`.
///
/// # Safety
/// `rt` is inside an active `BeginDraw`..`EndDraw` block and `brush` belongs to `rt`.
#[cfg(windows)]
unsafe fn draw_chevron(rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, r: Rect, dir: ChevronDir, stroke: f32) {
    let cx = (r.left + r.right) as f32 * 0.5;
    let cy = (r.top + r.bottom) as f32 * 0.5;
    let half = ((r.right - r.left).min(r.bottom - r.top) as f32 * 0.20).max(2.5);
    let (p0, tip, p1) = match dir {
        ChevronDir::Up => ((cx - half, cy + half * 0.55), (cx, cy - half * 0.55), (cx + half, cy + half * 0.55)),
        ChevronDir::Down => ((cx - half, cy - half * 0.55), (cx, cy + half * 0.55), (cx + half, cy - half * 0.55)),
        ChevronDir::Left => ((cx + half * 0.55, cy - half), (cx - half * 0.55, cy), (cx + half * 0.55, cy + half)),
        ChevronDir::Right => ((cx - half * 0.55, cy - half), (cx + half * 0.55, cy), (cx - half * 0.55, cy + half)),
    };
    // SAFETY: caller contract.
    unsafe {
        rt.DrawLine(origin(p0.0, p0.1), origin(tip.0, tip.1), brush, stroke, None::<&ID2D1StrokeStyle>);
        rt.DrawLine(origin(tip.0, tip.1), origin(p1.0, p1.1), brush, stroke, None::<&ID2D1StrokeStyle>);
    }
}

/// Draws a crisp DPI-scaled expand icon (3 vertical column bars for vertical expand; downward double-chevron for horizontal).
///
/// # Safety
/// `rt` is inside an active `BeginDraw`..`EndDraw` block and `brush` belongs to `rt`.
#[cfg(windows)]
unsafe fn draw_expand_icon(rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, r: Rect, vertical: bool, stroke: f32) {
    let cx = (r.left + r.right) as f32 * 0.5;
    let cy = (r.top + r.bottom) as f32 * 0.5;
    let s = ((r.right - r.left).min(r.bottom - r.top) as f32 * 0.24).max(3.0);
    // SAFETY: caller contract.
    unsafe {
        if vertical {
            // Three column strokes representing 3×9 expansion.
            for dx in [-s * 0.85, 0.0, s * 0.85] {
                rt.DrawLine(origin(cx + dx, cy - s * 0.8), origin(cx + dx, cy + s * 0.8), brush, stroke, None::<&ID2D1StrokeStyle>);
            }
        } else {
            // Downward chevron representing 5×9 grid expansion.
            draw_chevron(rt, brush, r, ChevronDir::Down, stroke);
        }
    }
}

/// Draws a crisp DPI-scaled monochrome settings gear icon (circle + 6 radial teeth) without emoji font fallback.
///
/// # Safety
/// `rt` is inside an active `BeginDraw`..`EndDraw` block and `brush` belongs to `rt`.
#[cfg(windows)]
unsafe fn draw_gear_icon(rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, r: Rect, stroke: f32) {
    let cx = (r.left + r.right) as f32 * 0.5;
    let cy = (r.top + r.bottom) as f32 * 0.5;
    let outer = ((r.right - r.left).min(r.bottom - r.top) as f32 * 0.27).max(3.5);
    let inner = outer * 0.52;
    let ring = D2D1_ELLIPSE { point: origin(cx, cy), radiusX: inner, radiusY: inner };
    // SAFETY: caller contract.
    unsafe {
        rt.DrawEllipse(&ring, brush, stroke, None::<&ID2D1StrokeStyle>);
        // 6 spokes at 60° increments (0, 60, 120, 180, 240, 300 deg).
        const DIRS: [(f32, f32); 6] = [(1.0, 0.0), (0.5, 0.866), (-0.5, 0.866), (-1.0, 0.0), (-0.5, -0.866), (0.5, -0.866)];
        for (dx, dy) in DIRS {
            rt.DrawLine(
                origin(cx + dx * inner, cy + dy * inner),
                origin(cx + dx * outer, cy + dy * outer),
                brush,
                stroke,
                None::<&ID2D1StrokeStyle>,
            );
        }
    }
}

/// Draws footer/inline divider, hover highlight on hovered control button, prev/next/expand/settings icons, and scroll dots.
///
/// # Safety
/// `rt` is inside an active `BeginDraw`..`EndDraw` block and `brush` belongs to `rt`.
#[cfg(windows)]
unsafe fn draw_controls_and_scroll(
    rt: &ID2D1DCRenderTarget,
    brush: &ID2D1SolidColorBrush,
    theme: &Theme,
    m: &Metrics,
    mode: Mode,
    controls: &ControlsLayout,
    scroll: &ScrollDotsLayout,
    hover: Option<HitTarget>,
) {
    let stroke = (m.border as f32 * 1.25).max(1.25);
    // SAFETY: caller contract.
    unsafe {
        if let Some(div) = controls.divider {
            brush.SetColor(&color(theme.divider));
            rt.FillRectangle(&rect_f(div), brush);
        }
        let paint_btn_hover = |target: HitTarget, r: Rect| {
            if hover == Some(target) {
                brush.SetColor(&color(theme.hover));
                rt.FillRoundedRectangle(&rounded(r, m.block_radius), brush);
            }
        };
        if let Some((r, enabled)) = controls.prev {
            if enabled {
                paint_btn_hover(HitTarget::PrevPage, r);
            }
            brush.SetColor(&color(if enabled { theme.icon } else { theme.icon_disabled }));
            draw_chevron(rt, brush, r, if controls.arrows_vertical { ChevronDir::Up } else { ChevronDir::Left }, stroke);
        }
        if let Some((r, enabled)) = controls.next {
            if enabled {
                paint_btn_hover(HitTarget::NextPage, r);
            }
            brush.SetColor(&color(if enabled { theme.icon } else { theme.icon_disabled }));
            draw_chevron(rt, brush, r, if controls.arrows_vertical { ChevronDir::Down } else { ChevronDir::Right }, stroke);
        }
        if let Some(r) = controls.expand {
            paint_btn_hover(HitTarget::Expand, r);
            brush.SetColor(&color(theme.icon));
            draw_expand_icon(rt, brush, r, matches!(mode, Mode::VerticalCand), stroke);
        }
        if let Some(r) = controls.settings {
            paint_btn_hover(HitTarget::Settings, r);
            brush.SetColor(&color(theme.icon));
            draw_gear_icon(rt, brush, r, stroke);
        }
        for &(cx, cy, rad, active) in &scroll.dots {
            brush.SetColor(&color(if active { theme.bar } else { theme.dot_inactive }));
            let e = D2D1_ELLIPSE { point: origin(cx as f32, cy as f32), radiusX: rad as f32, radiusY: rad as f32 };
            rt.FillEllipse(&e, brush);
        }
    }
}

/// Renders one `CandLayout` (any of the 4 candidate window geometries) into a fresh `Frame`.
#[cfg(windows)]
fn draw_cand_layout(
    d2d: &ID2D1Factory,
    dw: &IDWriteFactory,
    m: &Metrics,
    mode: Mode,
    layout_data: &CandLayout,
    layouts: &[IDWriteTextLayout],
    number_format: &IDWriteTextFormat,
    selected: Option<usize>,
    hover: Option<HitTarget>,
    theme: &Theme,
    props: &D2D1_RENDER_TARGET_PROPERTIES,
    opts: D2D1_DRAW_TEXT_OPTIONS,
) -> Option<Frame> {
    let frame = Frame::new(layout_data.width, layout_data.height)?;
    // SAFETY: software DC render target bound to `frame.dc` for this function; resources dropped before `frame`.
    unsafe {
        let rt = d2d.CreateDCRenderTarget(props).ok()?;
        rt.BindDC(frame.dc, &RECT { left: 0, top: 0, right: frame.w, bottom: frame.h }).ok()?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush: ID2D1SolidColorBrush = rt.CreateSolidColorBrush(&color(theme.border), None).ok()?;
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F::default()));
        let outer = Rect { left: 0, top: 0, right: layout_data.width, bottom: layout_data.height };
        rt.FillRoundedRectangle(&rounded(outer, m.window_radius), &brush);
        brush.SetColor(&color(theme.window));
        let inner = Rect { left: m.border, top: m.border, right: layout_data.width - m.border, bottom: layout_data.height - m.border };
        rt.FillRoundedRectangle(&rounded(inner, (m.window_radius - m.border).max(0)), &brush);

        for (i, cell) in layout_data.cells.iter().enumerate() {
            let on = selected == Some(i);
            let hovered = !on && hover == Some(HitTarget::Item(i));
            if on {
                brush.SetColor(&color(theme.selected));
                rt.FillRoundedRectangle(&rounded(cell.block, m.block_radius), &brush);
                let mid = (cell.block.top + cell.block.bottom) / 2;
                let bar = Rect { left: cell.block.left, top: mid - m.bar_h / 2, right: cell.block.left + m.bar_w, bottom: mid - m.bar_h / 2 + m.bar_h };
                brush.SetColor(&color(theme.bar));
                rt.FillRoundedRectangle(&rounded(bar, m.bar_w / 2), &brush);
            } else if hovered {
                brush.SetColor(&color(theme.hover));
                rt.FillRoundedRectangle(&rounded(cell.block, m.block_radius), &brush);
            }
            if let Some(lx) = cell.label_x {
                if let Some(ch) = usize::from(cell.label_digit).checked_sub(1).and_then(candidate_digit_label) {
                    if let Some(n) = layout(dw, &ch, number_format, cell.label_w, cell.text_h) {
                        brush.SetColor(&color(if on { theme.number_selected } else { theme.number }));
                        rt.DrawTextLayout(origin(lx as f32, cell.text_top as f32), &n, &brush, opts);
                    }
                }
            }
            if let Some(l) = layouts.get(i) {
                brush.SetColor(&color(theme.text));
                rt.DrawTextLayout(origin(cell.text_x as f32, cell.text_top as f32), l, &brush, opts);
            }
        }
        draw_controls_and_scroll(&rt, &brush, theme, m, mode, &layout_data.controls, &layout_data.scroll, hover);
        rt.EndDraw(None, None).ok()?;
    }
    Some(frame)
}

/// Draws any of the 6 modes (4 candidate geometries + 2 prediction bar modes) and returns `(frame, hit_regions)`.
#[cfg(windows)]
fn draw_mode(
    d2d: &ID2D1Factory,
    dw: &IDWriteFactory,
    m: &Metrics,
    mode: Mode,
    items: &[Vec<u16>],
    selected: Option<usize>,
    hover: Option<HitTarget>,
    footer: FooterSpec,
    light: bool,
    work_w: i32,
    work_h: i32,
) -> Option<(Frame, Vec<HitRegion>)> {
    let theme = if light { &LIGHT } else { &DARK };
    let (text_format, number_format) = formats(dw, m)?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let opts = D2D1_DRAW_TEXT_OPTIONS(D2D1_DRAW_TEXT_OPTIONS_CLIP.0 | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT.0);

    match mode {
        Mode::VerticalCand => {
            let cap = m.text_width((work_w / 2).min(MAX_FRAME_DIM));
            let (count, selected) = match selected {
                Some(sel) => {
                    let (c, s) = visible_bounds(items.len(), sel)?;
                    (c, Some(s))
                }
                None => {
                    let c = items.len().min(MAX_VISIBLE_ROWS);
                    if c == 0 {
                        return None;
                    }
                    (c, None)
                }
            };
            let slice = &items[..count];
            let mut layouts: Vec<IDWriteTextLayout> = slice.iter().map(|t| layout(dw, t, &text_format, cap, m.row)).collect::<Option<_>>()?;
            let mut widest = 0i32;
            for l in &layouts {
                widest = widest.max(measure_width(l)?);
            }
            let cl = candlayout::layout_vertical_cand(m, slice.len(), widest, footer, work_w, work_h);
            for (i, cell) in cl.cells.iter().enumerate() {
                layouts[i] = layout(dw, &slice[i], &text_format, cell.text_w, cell.text_h)?;
            }
            let frame = draw_cand_layout(d2d, dw, m, mode, &cl, &layouts, &number_format, selected, hover, theme, &props, opts)?;
            Some((frame, cl.regions))
        }
        Mode::VerticalCandExpand => {
            let max_measure = (work_w / 2).max(m.min_width).min(MAX_FRAME_DIM);
            let slice = &items[..items.len().min(27)];
            let mut widest = 0i32;
            for t in slice {
                let l = layout(dw, t, &text_format, max_measure, m.row)?;
                widest = widest.max(measure_width(&l)?);
            }
            let cl = candlayout::layout_vertical_expand(m, slice.len(), selected, widest, footer, work_w, work_h);
            let layouts: Vec<IDWriteTextLayout> = cl
                .cells
                .iter()
                .enumerate()
                .map(|(i, cell)| layout(dw, &slice[i], &text_format, cell.text_w, cell.text_h))
                .collect::<Option<_>>()?;
            let frame = draw_cand_layout(d2d, dw, m, mode, &cl, &layouts, &number_format, selected, hover, theme, &props, opts)?;
            Some((frame, cl.regions))
        }
        Mode::HorizontalCand => {
            let max_measure = (work_w / 2).max(m.min_width).min(MAX_FRAME_DIM);
            let (count, selected) = match selected {
                Some(sel) => {
                    let (c, s) = visible_bounds(items.len(), sel)?;
                    (c, Some(s))
                }
                None => {
                    let c = items.len().min(MAX_VISIBLE_ROWS);
                    if c == 0 {
                        return None;
                    }
                    (c, None)
                }
            };
            let slice = &items[..count];
            let mut raw_widths = Vec::with_capacity(slice.len());
            let mut layouts = Vec::with_capacity(slice.len());
            for t in slice {
                let l = layout(dw, t, &text_format, max_measure, m.block_h)?;
                raw_widths.push(measure_width(&l)?);
                layouts.push(l);
            }
            let cl = candlayout::layout_horizontal_cand(m, &raw_widths, footer, work_w, work_h);
            for (i, cell) in cl.cells.iter().enumerate() {
                if raw_widths[i] > cell.text_w {
                    layouts[i] = layout(dw, &slice[i], &text_format, cell.text_w, cell.text_h)?;
                }
            }
            let frame = draw_cand_layout(d2d, dw, m, mode, &cl, &layouts, &number_format, selected, hover, theme, &props, opts)?;
            Some((frame, cl.regions))
        }
        Mode::HorizontalCandExpand => {
            let max_measure = (work_w / 2).max(m.min_width).min(MAX_FRAME_DIM);
            let slice = &items[..items.len().min(45)];
            let mut raw_widths = Vec::with_capacity(slice.len());
            for t in slice {
                let l = layout(dw, t, &text_format, max_measure, m.row)?;
                raw_widths.push(measure_width(&l)?);
            }
            let cl = candlayout::layout_horizontal_expand(m, &raw_widths, selected, footer, work_w, work_h);
            let layouts: Vec<IDWriteTextLayout> = cl
                .cells
                .iter()
                .enumerate()
                .map(|(i, cell)| layout(dw, &slice[i], &text_format, cell.text_w, cell.text_h))
                .collect::<Option<_>>()?;
            let frame = draw_cand_layout(d2d, dw, m, mode, &cl, &layouts, &number_format, selected, hover, theme, &props, opts)?;
            Some((frame, cl.regions))
        }
        Mode::VerticalPred => {
            let cap = m.text_width((work_w / 2).min(MAX_FRAME_DIM));
            let (count, selected) = match selected {
                Some(sel) => {
                    let (c, s) = visible_bounds(items.len(), sel)?;
                    (c, Some(s))
                }
                None => {
                    let c = items.len().min(MAX_VISIBLE_ROWS);
                    if c == 0 {
                        return None;
                    }
                    (c, None)
                }
            };
            let visible = &items[..count];
            let layouts: Vec<IDWriteTextLayout> = visible.iter().map(|t| layout(dw, t, &text_format, cap, m.row)).collect::<Option<_>>()?;
            let mut widest = 0i32;
            for l in &layouts {
                widest = widest.max(measure_width(l)?);
            }
            let (width, height, cells) = candlayout::layout_vertical(m, visible.len(), widest, work_w);
            let frame = Frame::new(width, height)?;
            // SAFETY: software DC render target bound to `frame.dc` for this function.
            unsafe {
                let rt = d2d.CreateDCRenderTarget(&props).ok()?;
                rt.BindDC(frame.dc, &RECT { left: 0, top: 0, right: frame.w, bottom: frame.h }).ok()?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush: ID2D1SolidColorBrush = rt.CreateSolidColorBrush(&color(theme.border), None).ok()?;
                rt.BeginDraw();
                rt.Clear(Some(&D2D1_COLOR_F::default()));
                let outer = Rect { left: 0, top: 0, right: width, bottom: height };
                rt.FillRoundedRectangle(&rounded(outer, m.window_radius), &brush);
                brush.SetColor(&color(theme.window));
                let inner = Rect { left: m.border, top: m.border, right: width - m.border, bottom: height - m.border };
                rt.FillRoundedRectangle(&rounded(inner, (m.window_radius - m.border).max(0)), &brush);
                let passive = selected.is_none();
                for (i, l) in layouts.iter().enumerate() {
                    let block = cells[i];
                    let on = selected == Some(i);
                    let hovered = !on && hover == Some(HitTarget::Item(i));
                    if on {
                        brush.SetColor(&color(theme.selected));
                        rt.FillRoundedRectangle(&rounded(block, m.block_radius), &brush);
                        let mid = (block.top + block.bottom) / 2;
                        let bar = Rect { left: block.left, top: mid - m.bar_h / 2, right: block.left + m.bar_w, bottom: mid - m.bar_h / 2 + m.bar_h };
                        brush.SetColor(&color(theme.bar));
                        rt.FillRoundedRectangle(&rounded(bar, m.bar_w / 2), &brush);
                    } else if hovered {
                        brush.SetColor(&color(theme.hover));
                        rt.FillRoundedRectangle(&rounded(block, m.block_radius), &brush);
                    }
                    let top = m.row_top(i) as f32;
                    let label: Option<[u16; 1]> = if passive {
                        (i == 0).then_some(TAB_GLYPH)
                    } else {
                        candidate_digit_label(i)
                    };
                    if let Some(ch) = label {
                        if let Some(n) = layout(dw, &ch, &number_format, m.text_x - m.number_x, m.row) {
                            brush.SetColor(&color(if on { theme.number_selected } else { theme.number }));
                            rt.DrawTextLayout(origin((block.left + m.number_x) as f32, top), &n, &brush, opts);
                        }
                    }
                    brush.SetColor(&color(theme.text));
                    rt.DrawTextLayout(origin((block.left + m.text_x) as f32, top), l, &brush, opts);
                }
                rt.EndDraw(None, None).ok()?;
            }
            let regions = cells.into_iter().enumerate().map(|(i, rect)| HitRegion { rect, target: HitTarget::Item(i) }).collect();
            Some((frame, regions))
        }
        Mode::HorizontalPred => {
            let max_measure = (work_w / 2).max(m.min_width).min(MAX_FRAME_DIM);
            let (count, selected) = match selected {
                Some(sel) => {
                    let (c, s) = visible_bounds(items.len(), sel)?;
                    (c, Some(s))
                }
                None => {
                    let c = items.len().min(MAX_VISIBLE_ROWS);
                    if c == 0 {
                        return None;
                    }
                    (c, None)
                }
            };
            let visible = &items[..count];
            let mut raw_widths = Vec::with_capacity(visible.len());
            let mut layouts = Vec::with_capacity(visible.len());
            for t in visible {
                let l = layout(dw, t, &text_format, max_measure, m.block_h)?;
                raw_widths.push(measure_width(&l)?);
                layouts.push(l);
            }
            let entered = selected.is_some();
            let (width, height, hcells) = candlayout::layout_horizontal(m, &raw_widths, entered, work_w);
            for (i, hc) in hcells.iter().enumerate() {
                if raw_widths[i] > hc.text_w {
                    layouts[i] = layout(dw, &visible[i], &text_format, hc.text_w, m.block_h)?;
                }
            }
            let frame = Frame::new(width, height)?;
            // SAFETY: software DC render target bound to `frame.dc` for this function.
            unsafe {
                let rt = d2d.CreateDCRenderTarget(&props).ok()?;
                rt.BindDC(frame.dc, &RECT { left: 0, top: 0, right: frame.w, bottom: frame.h }).ok()?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush: ID2D1SolidColorBrush = rt.CreateSolidColorBrush(&color(theme.border), None).ok()?;
                rt.BeginDraw();
                rt.Clear(Some(&D2D1_COLOR_F::default()));
                let outer = Rect { left: 0, top: 0, right: width, bottom: height };
                rt.FillRoundedRectangle(&rounded(outer, m.window_radius), &brush);
                brush.SetColor(&color(theme.window));
                let inner = Rect { left: m.border, top: m.border, right: width - m.border, bottom: height - m.border };
                rt.FillRoundedRectangle(&rounded(inner, (m.window_radius - m.border).max(0)), &brush);
                for (i, hc) in hcells.iter().enumerate() {
                    let on = selected == Some(i);
                    let hovered = !on && hover == Some(HitTarget::Item(i));
                    if on {
                        brush.SetColor(&color(theme.selected));
                        rt.FillRoundedRectangle(&rounded(hc.block, m.block_radius), &brush);
                        let mid = (hc.block.top + hc.block.bottom) / 2;
                        let bar = Rect { left: hc.block.left, top: mid - m.bar_h / 2, right: hc.block.left + m.bar_w, bottom: mid - m.bar_h / 2 + m.bar_h };
                        brush.SetColor(&color(theme.bar));
                        rt.FillRoundedRectangle(&rounded(bar, m.bar_w / 2), &brush);
                    } else if hovered {
                        brush.SetColor(&color(theme.hover));
                        rt.FillRoundedRectangle(&rounded(hc.block, m.block_radius), &brush);
                    }
                    let top = hc.block.top as f32;
                    if let Some(lx) = hc.label_x {
                        let label = if entered { candidate_digit_label(i) } else { Some(TAB_GLYPH) };
                        if let Some(ch) = label {
                            if let Some(n) = layout(dw, &ch, &number_format, m.horiz_num_w, m.block_h) {
                                brush.SetColor(&color(if on { theme.number_selected } else { theme.number }));
                                rt.DrawTextLayout(origin(lx as f32, top), &n, &brush, opts);
                            }
                        }
                    }
                    brush.SetColor(&color(theme.text));
                    rt.DrawTextLayout(origin(hc.text_x as f32, top), &layouts[i], &brush, opts);
                }
                rt.EndDraw(None, None).ok()?;
            }
            let regions = hcells.into_iter().enumerate().map(|(i, c)| HitRegion { rect: c.block, target: HitTarget::Item(i) }).collect();
            Some((frame, regions))
        }
    }
}

/// Draws the compact `"空白：英文斷開"` hint bar for an open English run.
#[cfg(windows)]
fn draw_hint(d2d: &ID2D1Factory, dw: &IDWriteFactory, m: &Metrics, light: bool, work_w: i32) -> Option<Frame> {
    // 空白：英文斷開
    const HINT_TEXT: [u16; 7] = [0x7A7A, 0x767D, 0xFF1A, 0x82F1, 0x6587, 0x65B7, 0x958B];
    let theme = if light { &LIGHT } else { &DARK };
    let (_, number_format) = formats(dw, m)?;
    let cap = (work_w / 2).max(1);
    let hint_layout = layout(dw, &HINT_TEXT, &number_format, cap, m.block_h)?;
    let mut tm = DWRITE_TEXT_METRICS::default();
    // SAFETY: live layout and valid out pointer.
    unsafe { hint_layout.GetMetrics(&mut tm) }.ok()?;
    let (width, height) = m.hint_size(tm.widthIncludingTrailingWhitespace.ceil() as i32, work_w);
    let frame = Frame::new(width, height)?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    // SAFETY: software DC render target bound to `frame.dc` within this function.
    unsafe {
        let rt = d2d.CreateDCRenderTarget(&props).ok()?;
        rt.BindDC(frame.dc, &RECT { left: 0, top: 0, right: frame.w, bottom: frame.h }).ok()?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush: ID2D1SolidColorBrush = rt.CreateSolidColorBrush(&color(theme.border), None).ok()?;
        let opts = D2D1_DRAW_TEXT_OPTIONS(D2D1_DRAW_TEXT_OPTIONS_CLIP.0 | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT.0);
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F::default()));
        let outer = Rect { left: 0, top: 0, right: width, bottom: height };
        rt.FillRoundedRectangle(&rounded(outer, m.window_radius), &brush);
        brush.SetColor(&color(theme.window));
        let inner = Rect { left: m.border, top: m.border, right: width - m.border, bottom: height - m.border };
        rt.FillRoundedRectangle(&rounded(inner, (m.window_radius - m.border).max(0)), &brush);
        brush.SetColor(&color(theme.number));
        let text_x = (m.border + m.padding + m.text_pad_right) as f32;
        rt.DrawTextLayout(origin(text_x, m.border as f32), &hint_layout, &brush, opts);
        rt.EndDraw(None, None).ok()?;
    }
    Some(frame)
}

/// Hands `frame` to the layered window at (`x`, `y`).
#[cfg(windows)]
fn present(hwnd: HWND, frame: &Frame, x: i32, y: i32) -> bool {
    let dst = POINT { x, y };
    let size = SIZE { cx: frame.w, cy: frame.h };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    // SAFETY: window of this thread and live memory DC.
    unsafe { UpdateLayeredWindow(hwnd, None, Some(&dst), Some(&size), Some(frame.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA) }.is_ok()
}

// ---- show and hide (coordinated with uielem.rs) ----

#[cfg(windows)]
fn announce(hwnd: HWND, event: u32) {
    // SAFETY: plain notification for this thread's window; no text goes with it.
    unsafe { NotifyWinEvent(event, hwnd, OBJID_CLIENT.0, 0) };
}

/// Makes or finds this thread's window for `owner`; one with another owner is destroyed first (an owner cannot be changed later). New windows
/// start at (`x`, `y`), 1 x 1, hidden, so their DPI is the DPI of the monitor they will open on.
#[cfg(windows)]
fn ensure_window(owner: HWND, x: i32, y: i32) -> Option<HWND> {
    if let Some((h, o, _)) = state() {
        if mine(h) && o == owner {
            return Some(h);
        }
        destroy_window();
    }
    if !register_class() {
        return None;
    }
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED;
    // SAFETY: window of this DLL's class, no title (R2), zero `GWLP_USERDATA` / `cbWndExtra` (W8-02).
    let hwnd = unsafe { CreateWindowExW(ex, CLASS_NAME, PCWSTR::null(), WS_POPUP, x, y, 1, 1, (!owner.0.is_null()).then_some(owner), None, Some(dll::module().into()), None) }.ok()?;
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            *g = Some(State {
                hwnd,
                owner,
                shown: false,
                passive: false,
                waiting: false,
                mode: None,
                multi_page: false,
                regions: Vec::new(),
                pressed: None,
                hover: None,
                tracking_leave: false,
                wheel_accum: 0,
                on_action: None,
                hover_snap: None,
            });
        }
    });
    Some(hwnd)
}

/// Presents `v` through `ITfUIElementMgr` (when `selected.is_some()`) and/or the DLL's D2D popup,
/// strictly outside any edit session (W8-04, W8-07).
/// - Passive prediction rows (`selected.is_none()`) NEVER call `BeginUIElement`; any prior UIElement is ended first.
/// - When UILess returns `Decision::HostDraws` (`bshow == FALSE`), hides D2D without ending the UIElement.
/// - When UILess returns `Decision::DrawD2D` (`bshow == TRUE`, fallback, or no manager), draws the D2D popup.
#[cfg(windows)]
pub fn present_ui(mgr: Option<&ITfUIElementMgr>, v: Show, on_action: Option<ActionCb>) {
    uielem::bump_hide_gen_and_cancel();
    if let Some(sel) = v.selected {
        match uielem::update_or_begin(mgr, &v.items, sel, v.columns, v.doc_mgr.clone()) {
            uielem::Decision::HostDraws => {
                hide_d2d_only();
                return;
            }
            uielem::Decision::DrawD2D => {}
        }
    } else {
        uielem::end_active();
    }
    show_with_action(v, on_action);
}

/// Draws `v` directly in the D2D popup window without an action callback (used by tests).
#[cfg(windows)]
#[cfg_attr(not(test), allow(dead_code))]
pub fn show(v: Show) {
    show_with_action(v, None);
}

/// Draws `v` and shows/moves the D2D window, registering `on_action` in thread-local `STATE`.
/// On any failure (including `rect.is_none()` under `Decision::DrawD2D` or a caught panic),
/// hides D2D, zeroes both caches, and ends any orphaned `DrawD2D` UIElement (W8-04, W8-07).
#[cfg(windows)]
pub fn show_with_action(v: Show, on_action: Option<ActionCb>) {
    uielem::bump_hide_gen_and_cancel();
    if !guard::run(false, || show_inner(v, on_action), || {
        hide_d2d_only();
        uielem::clear_cache_now();
    }) {
        hide_d2d_only();
        uielem::end_active();
    }
}

#[cfg(windows)]
fn show_inner(v: Show, on_action: Option<ActionCb>) -> bool {
    let Some(v_rect) = v.rect else { return false };
    let t_first = timing::now_us();
    let _dpi = DpiScope::enter();
    let Some((d2d, dw)) = factories() else { return false };
    let owner = pick_owner(v.owner);
    let fresh = state().is_none();
    let Some(hwnd) = ensure_window(owner, v_rect.left, v_rect.bottom) else { return false };
    if fresh && !FIRST_DONE.swap(true, Ordering::Relaxed) {
        timing::record(timing::EV_CAND_FIRST, t_first, timing::now_us());
    }
    // SAFETY: plain queries and move of this thread's window.
    let (work, dpi) = unsafe {
        let _ = SetWindowPos(hwnd, None, v_rect.left, v_rect.bottom, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW);
        let mon = MonitorFromRect(&v_rect, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        (mi.rcWork, GetDpiForWindow(hwnd))
    };
    let work = Rect { left: work.left, top: work.top, right: work.right, bottom: work.bottom };
    let work_w = work.right.saturating_sub(work.left);
    let work_h = work.bottom.saturating_sub(work.top);
    let m = Metrics::new(dpi);
    let light = light_theme();
    let footer = FooterSpec::from_parts(v.mode, v.candidate_first, v.candidate_total, v.key_scheme, v.show_settings);
    let Some((frame, regions)) = draw_mode(&d2d, &dw, &m, v.mode, &v.items, v.selected, None, footer, light, work_w, work_h) else {
        return false;
    };
    let comp = Rect { left: v_rect.left, top: v_rect.top, right: v_rect.right, bottom: v_rect.bottom };
    let (x, y) = candlayout::place(comp, frame.w, frame.h, work);
    if !present(hwnd, &frame, x, y) {
        return false;
    }
    let passive = matches!(v.mode, Mode::VerticalPred | Mode::HorizontalPred) && v.selected.is_none();
    let multi_page = v.mode.is_candidate_window() && footer.multi_page;
    let hover_snap = HoverSnap {
        items: v.items.clone(),
        mode: v.mode,
        selected: v.selected,
        footer,
        metrics: m,
        light,
        work_w,
        work_h,
        x,
        y,
    };
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            if let Some(st) = g.as_mut() {
                if let Some(mut old) = st.hover_snap.replace(hover_snap) {
                    old.clear_and_zero();
                }
                st.passive = passive;
                st.waiting = false;
                st.mode = Some(v.mode);
                st.multi_page = multi_page;
                st.regions = regions;
                // Clear interactive click/hover/wheel state on every update/page change (W8-02).
                st.pressed = None;
                st.hover = None;
                st.tracking_leave = false;
                st.wheel_accum = 0;
                st.on_action = on_action;
            }
        }
    });
    let was_shown = state().is_some_and(|(_, _, s)| s);
    if !was_shown {
        // SAFETY: this thread's window; shown without activation (`SWP_NOACTIVATE`).
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        set_shown(true);
    }
    announce(hwnd, if was_shown { EVENT_OBJECT_IME_CHANGE } else { EVENT_OBJECT_IME_SHOW });
    timing::record(timing::EV_CAND_UPDATE, v.t_out, timing::now_us());
    // Event 68: the composition rectangle and the window's corner, six lines of one number each (i32 as u32, so a monitor left of or above the primary one fits).
    for n in [v_rect.left, v_rect.top, v_rect.right, v_rect.bottom, x, y] {
        timing::diag_value(timing::EV_CAND_POS, u64::from(n as u32));
    }
    true
}

/// Draws the `"空白：英文斷開"` hint bar and shows the D2D popup without opening a candidate list or UIElement.
/// Cancels pending `hide_later`, ends any active `uielem`, and clears `HoverSnap`/interactive `STATE` so
/// `wnd_proc` mouse/hover/wheel handlers ignore events on the hint bar (WIN-W3 §1.3, W8-02, W8-04).
#[cfg(windows)]
pub fn show_hint(v: HintShow) {
    uielem::bump_hide_gen_and_cancel();
    uielem::end_active();
    if !guard::run(false, || show_hint_inner(v), || {
        hide_d2d_only();
        uielem::clear_cache_now();
    }) {
        hide_d2d_only();
        uielem::end_active();
    }
}

#[cfg(windows)]
fn show_hint_inner(v: HintShow) -> bool {
    let t_first = timing::now_us();
    let _dpi = DpiScope::enter();
    let Some((d2d, dw)) = factories() else { return false };
    let owner = pick_owner(v.owner);
    let fresh = state().is_none();
    let Some(hwnd) = ensure_window(owner, v.rect.left, v.rect.bottom) else { return false };
    if fresh && !FIRST_DONE.swap(true, Ordering::Relaxed) {
        timing::record(timing::EV_CAND_FIRST, t_first, timing::now_us());
    }
    // SAFETY: plain queries and move of this thread's window.
    let (work, dpi) = unsafe {
        let _ = SetWindowPos(hwnd, None, v.rect.left, v.rect.bottom, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW);
        let mon = MonitorFromRect(&v.rect, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        (mi.rcWork, GetDpiForWindow(hwnd))
    };
    let work = Rect { left: work.left, top: work.top, right: work.right, bottom: work.bottom };
    let work_w = work.right.saturating_sub(work.left);
    let m = Metrics::new(dpi);
    let Some(frame) = draw_hint(&d2d, &dw, &m, light_theme(), work_w) else { return false };
    let comp = Rect { left: v.rect.left, top: v.rect.top, right: v.rect.right, bottom: v.rect.bottom };
    let (x, y) = candlayout::place(comp, frame.w, frame.h, work);
    if !present(hwnd, &frame, x, y) {
        return false;
    }
    // Clear HoverSnap & all interactive state so wnd_proc ignores mouse/hover/wheel on the hint bar.
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            if let Some(st) = g.as_mut() {
                st.passive = false;
                st.mode = None;
                st.clear_interactive_and_zero();
            }
        }
    });
    let was_shown = state().is_some_and(|(_, _, s)| s);
    if !was_shown {
        // SAFETY: this thread's window; shown without activation (`SWP_NOACTIVATE`).
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        set_shown(true);
    }
    announce(hwnd, if was_shown { EVENT_OBJECT_IME_CHANGE } else { EVENT_OBJECT_IME_SHOW });
    timing::record(timing::EV_CAND_UPDATE, v.t_out, timing::now_us());
    for n in [v.rect.left, v.rect.top, v.rect.right, v.rect.bottom, x, y] {
        timing::diag_value(timing::EV_CAND_POS, u64::from(n as u32));
    }
    true
}

/// Synchronously clears and zeroes D2D hover/interactive state (safe inside edit sessions and panic paths).
#[cfg(windows)]
fn clear_d2d_state_and_zero_now() {
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            if let Some(st) = g.as_mut() {
                st.clear_interactive_and_zero();
            }
        }
    });
}

/// Hides only the D2D layered popup window (and zeroes its hover cache), without touching `uielem`
/// (used when UILess returns `bshow == FALSE` or by the `hide_later` timer after `uielem::end_active()`).
#[cfg(windows)]
fn hide_d2d_only() {
    let Some((h, _, shown)) = state() else { return };
    set_shown(false);
    if !shown || !mine(h) {
        return;
    }
    if let Some(blank) = Frame::new(1, 1) {
        let _ = present_blank(h, &blank);
    }
    // SAFETY: this thread's window.
    unsafe {
        let _ = ShowWindow(h, SW_HIDE);
    }
    announce(h, EVENT_OBJECT_IME_HIDE);
}

/// Hides both UILess (`EndUIElement`) and the D2D popup window, zeroing all caches (strictly outside edit sessions).
#[cfg(windows)]
pub fn hide() {
    guard::run(
        (),
        || {
            uielem::end_active();
            hide_d2d_only();
        },
        || {
            clear_d2d_state_and_zero_now();
            uielem::clear_cache_now();
        },
    )
}

#[cfg(windows)]
fn present_blank(h: HWND, blank: &Frame) -> bool {
    let size = SIZE { cx: blank.w, cy: blank.h };
    let src = POINT { x: 0, y: 0 };
    let b = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    // SAFETY: as `present`, keeping the window where it is.
    unsafe { UpdateLayeredWindow(h, None, None, Some(&size), Some(blank.dc), Some(&src), COLORREF(0), Some(&b), ULW_ALPHA) }.is_ok()
}

/// Deferred hide for code running INSIDE a TSF edit session (`OnCompositionTerminated`, `PollSession::give_up`):
/// 1. Synchronously zeroes & clears BOTH the UILess candidate cache AND the D2D hover/click cache immediately (W8-04).
/// 2. Schedules an HWND-independent generation-guarded UI thread timer (`SetTimer(None, ...)`) via `uielem`
///    so UILess (`bshow == FALSE`, no D2D `HWND`) ALWAYS calls `EndUIElement` once outside the edit session,
///    and a newer `show`/`BeginUIElement`/`hide_now`/`destroy` cancels any stale timer (Blocker #1, W8-07).
#[cfg(windows)]
pub fn hide_later() {
    uielem::clear_cache_now();
    clear_d2d_state_and_zero_now();
    if uielem::has_active() || is_d2d_shown() {
        uielem::schedule_hide_later(hide_d2d_only);
    }
}

/// The text service is deactivated: end UIElement, hide and destroy this thread's window, zeroing all caches.
#[cfg(windows)]
pub fn destroy() {
    guard::run(
        (),
        || {
            uielem::end_active();
            hide_d2d_only();
            destroy_window();
        },
        || {
            clear_d2d_state_and_zero_now();
            uielem::clear_cache_now();
        },
    )
}

/// For tests: this thread's window, if it exists.
#[cfg(all(windows, test))]
pub fn window_for_test() -> Option<(HWND, bool)> {
    state().map(|(h, _, s)| (h, s))
}

/// For tests: verifies `HoverSnap` and interactive click/hover regions are empty (used by `r2_tests::child_modehint_and_cjk_spacing_and_break_hint`).
#[cfg(all(windows, test))]
pub fn interactive_cache_empty_for_test() -> bool {
    STATE.with(|s| {
        s.try_borrow().ok().is_none_or(|g| {
            g.as_ref()
                .is_none_or(|st| st.hover_snap.is_none() && st.regions.is_empty() && st.on_action.is_none() && !st.multi_page && st.mode.is_none())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::cell::RefCell;
    #[cfg(windows)]
    use windows::Win32::UI::WindowsAndMessaging::{GetClassLongPtrW, GetWindowLongPtrW, SendMessageW, GCL_CBWNDEXTRA, GWLP_USERDATA};

    #[cfg(windows)]
    fn make_lparam(x: i16, y: i16) -> LPARAM {
        let low = (x as u16) as usize;
        let high = ((y as u16) as usize) << 16;
        LPARAM((low | high) as isize)
    }

    #[cfg(windows)]
    fn make_wheel_wparam(delta: i16) -> WPARAM {
        WPARAM(((delta as u16) as usize) << 16)
    }

    #[cfg(windows)]
    fn sample_show(mode: Mode, count: usize, total: u32) -> Show {
        let items: Vec<Vec<u16>> = (0..count).map(|i| format!("字{i}").encode_utf16().collect()).collect();
        Show {
            rect: Some(RECT { left: 100, top: 100, right: 160, bottom: 124 }),
            owner: HWND::default(),
            doc_mgr: None,
            items,
            selected: Some(0),
            mode,
            columns: match mode {
                Mode::VerticalCandExpand => 3,
                Mode::HorizontalCandExpand => 9,
                _ => 0,
            },
            candidate_first: 0,
            candidate_total: total,
            key_scheme: 1,
            show_settings: false,
            t_out: 0,
        }
    }

    #[test]
    fn digit_label_is_bounded_to_1_through_9() {
        for idx in 0..=8 {
            let expected = [u16::from(b'1') + idx as u16];
            assert_eq!(candidate_digit_label(idx), Some(expected));
        }
        for idx in 9..=30 {
            assert_eq!(candidate_digit_label(idx), None, "idx {idx} must not overflow ASCII");
        }
        assert_eq!(candidate_digit_label(usize::MAX), None);
    }

    #[test]
    fn visible_bounds_caps_rows_and_clamps_selection() {
        assert_eq!(visible_bounds(0, 0), None);
        assert_eq!(visible_bounds(5, 2), Some((5, 2)));
        assert_eq!(visible_bounds(5, 10), Some((5, 4)));
        assert_eq!(visible_bounds(27, 15), Some((9, 8)));
    }

    #[test]
    fn password_and_pin_input_scopes_suppress_prediction_row() {
        for blocked in [31, 63, 64, 65, 66] {
            assert!(is_password_scope_id(blocked), "scope {blocked} must suppress popup");
        }
        for allowed in [0, 1, 47, 52, 61] {
            assert!(!is_password_scope_id(allowed), "scope {allowed} must not be treated as password/PIN");
        }
    }

    /// W8-07 / §3.1: `Frame::new` strictly enforces `1..=8192` px.
    #[cfg(windows)]
    #[test]
    fn frame_cap_enforces_8192_px_limit() {
        let _gdi = crate::GDI_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(Frame::new(0, 10).is_none());
        assert!(Frame::new(10, 0).is_none());
        assert!(Frame::new(-1, 10).is_none());
        assert!(Frame::new(MAX_FRAME_DIM + 1, 10).is_none());
        assert!(Frame::new(10, MAX_FRAME_DIM + 1).is_none());
        assert!(Frame::new(16, 16).is_some());
    }

    /// W8-02 / §3.1: verifies `GWLP_USERDATA == 0`, `GCL_CBWNDEXTRA == 0`, unpaired/hidden/cross-page
    /// `WM_LBUTTONUP` is ignored, paired click fires once, and spoofed `WM_MOUSEWHEEL` (`32760`, `i16::MIN`)
    /// fires at most 1 `CandAction::Page` per message.
    #[cfg(windows)]
    #[test]
    fn wnd_proc_security_invariants_click_pairing_and_wheel_cap() {
        let _gdi = crate::GDI_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let log: Rc<RefCell<Vec<CandAction>>> = Rc::new(RefCell::new(Vec::new()));
        let log_cb = log.clone();
        let cb: ActionCb = Rc::new(move |act| log_cb.borrow_mut().push(act));

        show_with_action(sample_show(Mode::VerticalCand, 9, 30), Some(cb.clone()));
        let (hwnd, shown) = window_for_test().expect("candidate window created");
        assert!(shown);

        // SAFETY: querying our own thread's window attributes (W8-02).
        unsafe {
            assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), 0, "GWLP_USERDATA must always be 0");
            assert_eq!(GetClassLongPtrW(hwnd, GCL_CBWNDEXTRA), 0, "GCL_CBWNDEXTRA must always be 0");
        }

        // Read item 0 and item 1 client coordinates from STATE.
        let (p0, p1) = STATE.with(|s| {
            let g = s.borrow();
            let st = g.as_ref().unwrap();
            let r0 = st.regions.iter().find(|r| r.target == HitTarget::Item(0)).unwrap().rect;
            let r1 = st.regions.iter().find(|r| r.target == HitTarget::Item(1)).unwrap().rect;
            (((r0.left + 2) as i16, (r0.top + 2) as i16), ((r1.left + 2) as i16, (r1.top + 2) as i16))
        });

        // SAFETY: synchronously dispatching mouse/wheel messages to our own thread's window.
        unsafe {
            // 1. Unpaired WM_LBUTTONUP does nothing.
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            assert!(log.borrow().is_empty(), "unpaired WM_LBUTTONUP must not fire");

            // 2. Mismatched DOWN(0) -> UP(1) does nothing.
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(make_lparam(p1.0, p1.1)));
            assert!(log.borrow().is_empty(), "mismatched DOWN/UP must not fire");

            // 3. DOWN(0) -> WM_CANCELMODE -> UP(0) does nothing.
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            let _ = SendMessageW(hwnd, WM_CANCELMODE, Some(WPARAM(0)), Some(LPARAM(0)));
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            assert!(log.borrow().is_empty(), "WM_CANCELMODE must clear pressed target");

            // 4. DOWN(0) -> page update -> UP(0) does nothing (cross-page misclick blocked).
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            show_with_action(sample_show(Mode::VerticalCand, 9, 30), Some(cb.clone()));
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            assert!(log.borrow().is_empty(), "page update must clear pressed target");

            // 5. Paired DOWN(0) -> UP(0) fires Pick(0) exactly once.
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            assert_eq!(&*log.borrow(), &[CandAction::Pick(0)]);
            log.borrow_mut().clear();

            // 6. Spoofed WM_MOUSEWHEEL delta = 32760 emits AT MOST 1 Page(-1); delta = i16::MIN emits AT MOST 1 Page(+1).
            let _ = SendMessageW(hwnd, WM_MOUSEWHEEL, Some(make_wheel_wparam(32760)), Some(LPARAM(0)));
            assert_eq!(&*log.borrow(), &[CandAction::Page(-1)], "delta=32760 emits at most 1 page");
            log.borrow_mut().clear();
            let _ = SendMessageW(hwnd, WM_MOUSEWHEEL, Some(make_wheel_wparam(i16::MIN)), Some(LPARAM(0)));
            assert_eq!(&*log.borrow(), &[CandAction::Page(1)], "delta=i16::MIN emits at most 1 page without overflow");
            log.borrow_mut().clear();

            // 7. Hidden window ignores DOWN/UP and wheel.
            hide();
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            let _ = SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(make_lparam(p0.0, p0.1)));
            let _ = SendMessageW(hwnd, WM_MOUSEWHEEL, Some(make_wheel_wparam(-120)), Some(LPARAM(0)));
            assert!(log.borrow().is_empty(), "hidden window must ignore clicks and wheel");
        }
        destroy();
    }
}
