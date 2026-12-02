//! Focusless layered Win32 popup for the temporary ASCII / Zhuyin mode hint (`「英」` / `「注」`, WIN-W3 §1.3).
//!
//! - Uses `WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED`.
//! - Auto-hides after 1.0 s via `WM_TIMER`.
//! - Never logs any text, never sets a window title, and is completely suppressed on `PASSWORD_OR_PIN`
//!   input scopes, Edit/RichEdit `ES_PASSWORD`, `FAIL_CLOSED` sampling errors, `PASSWORD_MANAGERS`, and `TF_TMAE_SECUREMODE`.
//! - Protected against DLL unload via `modehint::attempted()` in `dll::DllCanUnloadNow()` and cleaned up
//!   via `modehint::destroy()` in `tip::deactivate()`.

use crate::candlayout::{self, Metrics, Rect};
use crate::dll;
use crate::guard;
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};
use std::sync::{Mutex, Once, PoisonError};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1SolidColorBrush, D2D1_DEBUG_LEVEL_NONE, D2D1_DRAW_TEXT_OPTIONS, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, MonitorFromRect, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::TextServices::{ITfComposition, ITfContext, TF_AE_NONE, TF_DEFAULT_SELECTION, TF_SELECTION, TF_SELECTIONSTYLE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, GetWindowThreadProcessId, IsWindow, KillTimer, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, UpdateLayeredWindow,
    GA_ROOT, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_MOUSEACTIVATE, WM_NCDESTROY,
    WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[cfg(feature = "release-ids")]
const CLASS_NAME: PCWSTR = w!("ShanjieModeHint");
#[cfg(not(feature = "release-ids"))]
const CLASS_NAME: PCWSTR = w!("ShanjieDevModeHint");

const FONT: PCWSTR = w!("Microsoft JhengHei UI");
const LOCALE: PCWSTR = w!("zh-TW");
const HIDE_TIMER: usize = 1;
const AUTO_HIDE_MS: u32 = 1000;

/// Target screen position and owner window read inside an edit session.
pub struct HintTarget {
    pub rect: RECT,
    pub owner: HWND,
}

/// Captures the caret/composition rectangle inside an edit session (`comp.is_none()` reads `GetSelection`
/// and cleanly releases `ManuallyDrop`). Suppresses `GetTextExt` and returns `None` in password/PIN fields,
/// Win32 Edit/RichEdit `ES_PASSWORD` controls, fail-closed `InputScope` errors, and password-manager processes
/// (`privacy_gate` + `appinfo`).
pub fn capture_from_context(ec: u32, ctx: &ITfContext, comp: Option<&ITfComposition>) -> Option<HintTarget> {
    if crate::appinfo::process_info().is_none_or(|i| i.privacy_blocked) {
        return None;
    }
    // SAFETY: live TSF interfaces inside a valid edit session `ec`.
    unsafe {
        let comp_range = comp.and_then(|c| c.GetRange().ok());
        if comp.is_some() && comp_range.is_none() {
            return None;
        }
        if crate::privacy_gate::sample_context(ec, ctx, comp_range.as_ref()).blocks_hint() {
            return None;
        }
        let range = match comp_range {
            Some(r) => r,
            None => {
                let mut sel = [TF_SELECTION {
                    range: ManuallyDrop::new(None),
                    style: TF_SELECTIONSTYLE { ase: TF_AE_NONE, fInterimChar: false.into() },
                }];
                let mut fetched = 0u32;
                let ok = ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched).is_ok();
                let r = ManuallyDrop::take(&mut sel[0].range);
                if !ok || fetched == 0 {
                    return None;
                }
                r?
            }
        };
        let view = ctx.GetActiveView().ok()?;
        let mut rect = RECT::default();
        let mut clipped = BOOL(0);
        view.GetTextExt(ec, &range, &mut rect, &mut clipped).ok()?;
        let owner = view.GetWnd().unwrap_or_default();
        Some(HintTarget { rect, owner })
    }
}

struct Theme {
    window: u32,
    border: u32,
    text: u32,
    accent: u32,
}

const LIGHT: Theme = Theme { window: 0xF9F9F9, border: 0xEAEAEA, text: 0x1A1A1A, accent: 0x0067C0 };
const DARK: Theme = Theme { window: 0x2C2C2C, border: 0x1F1F1F, text: 0xFFFFFF, accent: 0x4CC2FF };

static LIGHT_THEME: AtomicI8 = AtomicI8::new(-1);

fn light_theme() -> bool {
    match LIGHT_THEME.load(Ordering::Relaxed) {
        -1 => {
            let mut data = 1u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            // SAFETY: `data` and `size` are valid locals sized for one DWORD; strings are NUL-terminated.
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

fn color(rgb: u32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a: 1.0 }
}

fn rect_f(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left as f32, top: r.top as f32, right: r.right as f32, bottom: r.bottom as f32 }
}

fn rounded(r: Rect, radius: i32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect_f(r), radiusX: radius.max(0) as f32, radiusY: radius.max(0) as f32 }
}

fn origin<T>(x: f32, y: f32) -> T {
    const { assert!(std::mem::size_of::<T>() == 8) };
    // SAFETY: `T` is `windows_numerics::Vector2` (two `f32`, `repr(C)`).
    unsafe { std::mem::transmute_copy(&[x, y]) }
}

struct State {
    hwnd: HWND,
    owner: HWND,
    shown: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

static CLASS: Once = Once::new();
static CLASS_OK: AtomicBool = AtomicBool::new(false);

/// Returns `true` once the mode hint window class registration has been attempted (guards `DllCanUnloadNow`).
pub fn attempted() -> bool {
    CLASS.is_completed()
}

fn mine(h: HWND) -> bool {
    // SAFETY: plain queries on a handle that may be stale.
    unsafe { !h.0.is_null() && IsWindow(Some(h)).as_bool() && GetWindowThreadProcessId(h, None) == GetCurrentThreadId() }
}

fn state() -> Option<(HWND, HWND, bool)> {
    STATE.with(|s| s.try_borrow().ok().and_then(|g| g.as_ref().map(|st| (st.hwnd, st.owner, st.shown))))
}

fn set_shown(shown: bool) {
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            if let Some(st) = g.as_mut() {
                st.shown = shown;
            }
        }
    });
}

fn pick_owner(hint: HWND) -> HWND {
    let root = |h: HWND| -> HWND {
        if h.0.is_null() {
            return HWND::default();
        }
        // SAFETY: plain query.
        let r = unsafe { GetAncestor(h, GA_ROOT) };
        if mine(r) { r } else { HWND::default() }
    };
    let a = root(hint);
    if !a.0.is_null() {
        return a;
    }
    // SAFETY: plain query.
    root(unsafe { GetFocus() })
}

struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    fn enter() -> Self {
        // SAFETY: returns previous DPI awareness context.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: restores previous thread DPI awareness context.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

fn register_class() -> bool {
    CLASS.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: dll::module().into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: class belongs to this DLL, never unregistered while DLL stays loaded (`attempted()`).
        CLASS_OK.store(unsafe { RegisterClassExW(&wc) } != 0, Ordering::Release);
    });
    CLASS_OK.load(Ordering::Acquire)
}

const fn utf16<const N: usize>(s: [u8; N]) -> [u16; N] {
    let mut o = [0u16; N];
    let mut i = 0;
    while i < N {
        o[i] = s[i] as u16;
        i += 1;
    }
    o
}

fn is_immersive_color_set(lparam: LPARAM) -> bool {
    const NAME: [u16; 17] = utf16(*b"ImmersiveColorSet");
    let p = lparam.0 as *const u16;
    if p.is_null() {
        return false;
    }
    for (i, want) in NAME.iter().enumerate() {
        // SAFETY: system-provided NUL-terminated string.
        if unsafe { *p.add(i) } != *want {
            return false;
        }
    }
    // SAFETY: all 17 prefix units matched.
    unsafe { *p.add(NAME.len()) == 0 }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guard::run(
        LRESULT(0),
        || match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCDESTROY => {
                STATE.with(|s| {
                    if let Ok(mut g) = s.try_borrow_mut() {
                        if g.as_ref().is_some_and(|st| st.hwnd == hwnd) {
                            *g = None;
                        }
                    }
                });
                // SAFETY: default procedure for this window message.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_SETTINGCHANGE => {
                if is_immersive_color_set(lparam) {
                    LIGHT_THEME.store(-1, Ordering::Relaxed);
                    crate::langbar::notify_theme_changed_on_thread();
                }
                // SAFETY: default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_TIMER if wparam.0 == HIDE_TIMER => {
                // SAFETY: own timer.
                unsafe {
                    let _ = KillTimer(Some(hwnd), HIDE_TIMER);
                }
                hide_now();
                LRESULT(0)
            }
            // SAFETY: default procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        },
        || {},
    )
}

struct Factories {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
}

static FACTORIES: Mutex<Option<Factories>> = Mutex::new(None);

fn factories() -> Option<(ID2D1Factory, IDWriteFactory)> {
    let mut g = FACTORIES.lock().unwrap_or_else(PoisonError::into_inner);
    if g.is_none() {
        let opts = D2D1_FACTORY_OPTIONS { debugLevel: D2D1_DEBUG_LEVEL_NONE };
        // SAFETY: plain factory creation with debug layer off.
        let made = unsafe {
            let d2d = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_MULTI_THREADED, Some(&opts)).ok();
            let dw = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED).ok();
            d2d.zip(dw)
        };
        *g = made.map(|(d2d, dw)| Factories { d2d, dw });
    }
    g.as_ref().map(|f| (f.d2d.clone(), f.dw.clone()))
}

struct Frame {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Frame {
    fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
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
        // SAFETY: creates a compatible memory DC + 32-bpp DIB section; cleaned up on any failure or drop.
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

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: restores old bitmap and deletes DC/bitmap once.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

fn text_format(dw: &IDWriteFactory, px: i32) -> Option<IDWriteTextFormat> {
    // SAFETY: DirectWrite calls with live arguments.
    unsafe {
        let f = dw.CreateTextFormat(FONT, None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px.max(1) as f32, LOCALE).ok()?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).ok()?;
        f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER).ok()?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER).ok()?;
        Some(f)
    }
}

fn draw(d2d: &ID2D1Factory, dw: &IDWriteFactory, m: &Metrics, ascii: bool, light: bool) -> Option<Frame> {
    let theme = if light { &LIGHT } else { &DARK };
    let (w, h) = m.mode_hint_size();
    let frame = Frame::new(w, h)?;
    let glyph: [u16; 1] = [if ascii { 0x82F1 } else { 0x6CE8 }]; // '英' / '注'
    let fmt = text_format(dw, m.number_font_px)?;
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
        let layout = dw.CreateTextLayout(&glyph, &fmt, w as f32, h as f32).ok()?;
        let rt = d2d.CreateDCRenderTarget(&props).ok()?;
        rt.BindDC(frame.dc, &RECT { left: 0, top: 0, right: w, bottom: h }).ok()?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush: ID2D1SolidColorBrush = rt.CreateSolidColorBrush(&color(theme.border), None).ok()?;
        let opts = D2D1_DRAW_TEXT_OPTIONS(D2D1_DRAW_TEXT_OPTIONS_CLIP.0 | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT.0);
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F::default()));
        let outer = Rect { left: 0, top: 0, right: w, bottom: h };
        rt.FillRoundedRectangle(&rounded(outer, m.window_radius), &brush);
        brush.SetColor(&color(theme.window));
        let inner = Rect { left: m.border, top: m.border, right: w - m.border, bottom: h - m.border };
        rt.FillRoundedRectangle(&rounded(inner, (m.window_radius - m.border).max(0)), &brush);
        brush.SetColor(&color(if ascii { theme.accent } else { theme.text }));
        rt.DrawTextLayout(origin(0.0, 0.0), &layout, &brush, opts);
        rt.EndDraw(None, None).ok()?;
    }
    Some(frame)
}

fn present(hwnd: HWND, frame: &Frame, x: i32, y: i32) -> bool {
    let dst = POINT { x, y };
    let size = SIZE { cx: frame.w, cy: frame.h };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    // SAFETY: live window of this thread and live memory DC.
    unsafe { UpdateLayeredWindow(hwnd, None, Some(&dst), Some(&size), Some(frame.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA) }.is_ok()
}

fn destroy_window() {
    let taken = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut g| g.take()));
    if let Some(st) = taken {
        if mine(st.hwnd) {
            // SAFETY: window of this thread.
            unsafe {
                let _ = KillTimer(Some(st.hwnd), HIDE_TIMER);
                let _ = DestroyWindow(st.hwnd);
            }
        }
    }
}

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
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT;
    // SAFETY: window of this DLL's class, empty title (R2), no creation param.
    let hwnd = unsafe { CreateWindowExW(ex, CLASS_NAME, PCWSTR::null(), WS_POPUP, x, y, 1, 1, (!owner.0.is_null()).then_some(owner), None, Some(dll::module().into()), None) }.ok()?;
    STATE.with(|s| {
        if let Ok(mut g) = s.try_borrow_mut() {
            *g = Some(State { hwnd, owner, shown: false });
        }
    });
    Some(hwnd)
}

/// Shows `"英"` (`ascii == true`) or `"注"` (`ascii == false`) near `target`, auto-hiding after 1.0 s.
pub fn show(target: HintTarget, ascii: bool) {
    if !guard::run(false, || show_inner(target, ascii), hide_now) {
        hide();
    }
}

fn show_inner(target: HintTarget, ascii: bool) -> bool {
    if let Some((h, _, _)) = state() {
        if mine(h) {
            // SAFETY: own window timer.
            unsafe {
                let _ = KillTimer(Some(h), HIDE_TIMER);
            }
        }
    }
    let _dpi = DpiScope::enter();
    let Some((d2d, dw)) = factories() else { return false };
    let owner = pick_owner(target.owner);
    let Some(hwnd) = ensure_window(owner, target.rect.left, target.rect.bottom) else { return false };
    // SAFETY: moves window to target monitor to read DPI and monitor work area.
    let (work, dpi) = unsafe {
        let _ = SetWindowPos(hwnd, None, target.rect.left, target.rect.bottom, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW);
        let mon = MonitorFromRect(&target.rect, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        (mi.rcWork, GetDpiForWindow(hwnd))
    };
    let work = Rect { left: work.left, top: work.top, right: work.right, bottom: work.bottom };
    let m = Metrics::new(dpi);
    let Some(frame) = draw(&d2d, &dw, &m, ascii, light_theme()) else { return false };
    let anchor = Rect { left: target.rect.left, top: target.rect.top, right: target.rect.right, bottom: target.rect.bottom };
    let (x, y) = candlayout::place(anchor, frame.w, frame.h, work);
    if !present(hwnd, &frame, x, y) {
        return false;
    }
    let was_shown = state().is_some_and(|(_, _, s)| s);
    if !was_shown {
        // SAFETY: non-activating topmost show.
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        set_shown(true);
    }
    // SAFETY: own window timer.
    unsafe {
        let _ = SetTimer(Some(hwnd), HIDE_TIMER, AUTO_HIDE_MS, None);
    }
    true
}

/// Hides the mode hint popup if currently visible.
pub fn hide() {
    guard::run((), hide_now, || {});
}

fn hide_now() {
    let Some((h, _, shown)) = state() else { return };
    if !shown || !mine(h) {
        return;
    }
    set_shown(false);
    // SAFETY: own timer and window.
    unsafe {
        let _ = KillTimer(Some(h), HIDE_TIMER);
    }
    if let Some(blank) = Frame::new(1, 1) {
        let size = SIZE { cx: blank.w, cy: blank.h };
        let src = POINT { x: 0, y: 0 };
        let b = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        // SAFETY: own window and blank DIB DC.
        unsafe {
            let _ = UpdateLayeredWindow(h, None, None, Some(&size), Some(blank.dc), Some(&src), COLORREF(0), Some(&b), ULW_ALPHA);
        }
    }
    // SAFETY: own window.
    unsafe {
        let _ = ShowWindow(h, SW_HIDE);
    }
}

/// Stops timers and destroys this thread's mode hint popup on `Deactivate`.
pub fn destroy() {
    guard::run((), || {
        hide_now();
        destroy_window();
    }, || {});
}

/// For `r2_tests`: returns `(hwnd, shown)` if the window currently exists on this thread.
#[cfg(test)]
pub fn window_for_test() -> Option<(HWND, bool)> {
    state().map(|(h, _, s)| (h, s))
}
