//! Windows taskbar input-indicator mode icon (「解」/「英」) and native 14-item TSF right-click menu
//! (`ITfLangBarItem` / `ITfLangBarItemButton` / `ITfSource` with `GUID_LBI_INPUTMODE`; WIN-W12 §§1–3).
//!
//! Pure logic (`may_register_langbar`, `MenuCmd`, `build_menu_spec`, cookie allocation, static labels)
//! compiles and tests on every platform; COM/TSF/Direct2D/GDI code lives under `#[cfg(windows)]`.
//!
//! Security invariants (WIN-W12 S1–S11):
//! - S1: Zero HKCU `Software\Shanjie` writes, zero `ShellExecuteW`, zero `comctl32.dll`, zero `winhttp.dll`.
//!   All settings mutations and UI launches go through host `T_MENU_ACTION (0x0C)`.
//! - S2: `InitMenu` / `OnClick(TF_LBI_CLK_RIGHT)` disable toggle/launch items when caller token fails `may_menu_action`.
//! - S6: `may_register_langbar` rejects Session 0, service accounts, `>= SYSTEM_RID`, or `!client::may_connect()`;
//!   every COM method checks `active && !detached`.
//! - S8: Every COM method runs inside `guard::com`; all `RefCell` borrows are dropped before any external COM,
//!   modal menu loop, or pipe call (`try_borrow` / `try_borrow_mut`); `menu_open` guards `OnClick(TF_LBI_CLK_RIGHT)`
//!   against re-entrant nested popups; `OnMenuSelect` and `OnClick(TF_LBI_CLK_RIGHT)` dispatch only closed
//!   `MenuCmd::from_id`; `AdviseSink` caps at 16 sinks, verifies `ITfLangBarItemSink::IID`, and never issues `0` or
//!   `TF_INVALID_COOKIE`.
//! - S9: `GetIcon` returns a fresh caller-owned `HICON` and immediately `DeleteObject`s intermediate `HBITMAP`s
//!   (pixel cache holds bytes only, zero GDI handles at rest); `MenuGuard` / `HwndGuard` destroy transient popup
//!   `HMENU` / `HWND` handles on every exit path; `LangBarButton` tracks `dll::OBJECTS`;
//!   `detach()` breaks the back-reference to `TextService`, clears sinks, and drops cached pixels.
//! - S11: Static compile-time labels only (except numeric `{M}.{m}.{p}` and the 5 fixed pack names).

use shanjie_win_proto::settings::{PACK_ACG, PACK_BEAUTY, PACK_IT, PACK_MEME, PACK_QUOTES};
#[cfg(test)]
use shanjie_win_proto::APP_CHAT_FORMAL;
use shanjie_win_proto::{
    ClientConfig, MenuAction, APP_CHAT_CHAT, APP_CHAT_HIDDEN, LEARNING_STATUS_CANNOT_SAVE, LEARNING_STATUS_UNAVAILABLE,
};

/// `SECURITY_MANDATORY_SYSTEM_RID` (mirrored portably for cross-platform tests).
pub const SYSTEM_RID: u32 = 0x4000;
/// `TF_INVALID_COOKIE` (`0xFFFF_FFFF`).
pub const INVALID_COOKIE: u32 = u32::MAX;
/// Maximum simultaneous `ITfLangBarItemSink` advisees per `LangBarButton` (WIN-W12 S8).
pub const MAX_SINKS: usize = 16;

/// Non-clickable status/header menu IDs (outside `MenuCmd`, always ignored by `MenuCmd::from_id`).
const ID_STATUS_LEARNING_PAUSED: u32 = 201;
const ID_HEADER_LOADED_PACKS: u32 = 202;
const ID_STATUS_CANNOT_SAVE: u32 = 203;
const ID_PACK_BASE: u32 = 210;

/// Pure language-bar registration gate (WIN-W12 S6):
/// rejects Session 0, service accounts, `integrity >= SYSTEM_RID`, or callers ineligible to connect.
pub const fn may_register_langbar(session: u32, is_service_account: bool, integrity: u32, may_connect: bool) -> bool {
    session != 0 && !is_service_account && integrity < SYSTEM_RID && may_connect
}

/// Closed command-ID mapping for native TSF `ITfMenu` items (WIN-W12 S8).
/// Headers, separators, disabled status rows, pack names, and unknown IDs map to `None`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
#[repr(u32)]
pub enum MenuCmd {
    LayoutStandard = 101,
    LayoutEten = 102,
    ToggleDemoteSensitive = 103,
    TogglePrediction = 104,
    ToggleAbbreviation = 105,
    ToggleEnglish = 106,
    ToggleRerank = 107,
    ToggleThisAppChat = 108,
    OpenUpdatePage = 109,
    OpenSettings = 110,
    OpenClearLearning = 111,
}

impl MenuCmd {
    pub const fn id(self) -> u32 {
        self as u32
    }

    pub const fn from_id(id: u32) -> Option<Self> {
        match id {
            101 => Some(Self::LayoutStandard),
            102 => Some(Self::LayoutEten),
            103 => Some(Self::ToggleDemoteSensitive),
            104 => Some(Self::TogglePrediction),
            105 => Some(Self::ToggleAbbreviation),
            106 => Some(Self::ToggleEnglish),
            107 => Some(Self::ToggleRerank),
            108 => Some(Self::ToggleThisAppChat),
            109 => Some(Self::OpenUpdatePage),
            110 => Some(Self::OpenSettings),
            111 => Some(Self::OpenClearLearning),
            _ => None,
        }
    }

    pub const fn to_proto_action(self) -> MenuAction {
        match self {
            Self::LayoutStandard => MenuAction::SetLayoutStandard,
            Self::LayoutEten => MenuAction::SetLayoutEten,
            Self::ToggleDemoteSensitive => MenuAction::ToggleDemoteSensitive,
            Self::TogglePrediction => MenuAction::TogglePrediction,
            Self::ToggleAbbreviation => MenuAction::ToggleAbbreviation,
            Self::ToggleEnglish => MenuAction::ToggleEnglish,
            Self::ToggleRerank => MenuAction::ToggleRerank,
            Self::ToggleThisAppChat => MenuAction::ToggleThisAppChat,
            Self::OpenUpdatePage => MenuAction::OpenUpdatePage,
            Self::OpenSettings => MenuAction::OpenSettings,
            Self::OpenClearLearning => MenuAction::OpenClearLearning,
        }
    }
}

/// Static learning-pause status shown as Item 1 (never carries any app name or path).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum LearningPause {
    None,
    SecureInput,
    ThisApp,
}

/// Inputs for building the 14-item native TSF right-click menu (WIN-W12 §1.2).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MenuInputs {
    pub learning_pause: LearningPause,
    pub may_menu_action: bool,
    pub release_ids: bool,
    pub timing: bool,
    pub app_version: (u16, u16, u16),
}

/// One entry in the native `ITfMenu` built by `build_menu_spec`.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum MenuEntry {
    Separator,
    Item {
        id: u32,
        label: String,
        checked: bool,
        enabled: bool,
    },
}

/// Fixed display order of the 5 word packs for Item 9 (WIN-W12 §1.2):
/// `動漫與遊戲詞`, `經典台詞`, `資訊與 AI 詞`, `美妝與保養詞`, `迷因與實況用語`.
pub const PACK_MENU_ORDER: [(u8, &str); 5] = [
    (PACK_ACG as u8, "動漫與遊戲詞"),
    (PACK_QUOTES as u8, "經典台詞"),
    (PACK_IT as u8, "資訊與 AI 詞"),
    (PACK_BEAUTY as u8, "美妝與保養詞"),
    (PACK_MEME as u8, "迷因與實況用語"),
];

/// Builds the exact ordered native TSF right-click menu entries from `ClientConfig` and `MenuInputs` (WIN-W12 §1.2).
pub fn build_menu_spec(cfg: &ClientConfig, inp: MenuInputs) -> Vec<MenuEntry> {
    let mut items = Vec::with_capacity(20);
    let act = inp.may_menu_action;

    // 1. Learning paused status (static literals only, never carries app name).
    match inp.learning_pause {
        LearningPause::None => {}
        LearningPause::SecureInput => items.push(MenuEntry::Item {
            id: ID_STATUS_LEARNING_PAUSED,
            label: "學習已暫停（安全輸入）".to_owned(),
            checked: false,
            enabled: false,
        }),
        LearningPause::ThisApp => items.push(MenuEntry::Item {
            id: ID_STATUS_LEARNING_PAUSED,
            label: "學習已暫停（此 App）".to_owned(),
            checked: false,
            enabled: false,
        }),
    }

    // 2. 標準鍵盤
    items.push(MenuEntry::Item {
        id: MenuCmd::LayoutStandard.id(),
        label: "標準鍵盤".to_owned(),
        checked: cfg.layout == 0,
        enabled: act,
    });

    // 3. 倚天鍵盤
    items.push(MenuEntry::Item {
        id: MenuCmd::LayoutEten.id(),
        label: "倚天鍵盤".to_owned(),
        checked: cfg.layout == 1,
        enabled: act,
    });

    // 4. 避免把敏感字詞排在前面
    items.push(MenuEntry::Item {
        id: MenuCmd::ToggleDemoteSensitive.id(),
        label: "避免把敏感字詞排在前面".to_owned(),
        checked: cfg.demote_sensitive,
        enabled: act,
    });

    // 5. 即時預測
    items.push(MenuEntry::Item {
        id: MenuCmd::TogglePrediction.id(),
        label: "即時預測".to_owned(),
        checked: cfg.prediction,
        enabled: act,
    });

    // 6. 可省略韻母 (grayed out when !prediction, preserving checkmark)
    items.push(MenuEntry::Item {
        id: MenuCmd::ToggleAbbreviation.id(),
        label: "可省略韻母".to_owned(),
        checked: cfg.abbreviation,
        enabled: act && cfg.prediction,
    });

    // 7. 中英混打（實驗） (grayed out when layout == 1 ETen, preserving checkmark)
    items.push(MenuEntry::Item {
        id: MenuCmd::ToggleEnglish.id(),
        label: "中英混打（實驗）".to_owned(),
        checked: cfg.english,
        enabled: act && cfg.layout != 1,
    });

    // 8. 語意校正 (grayed out when !demote_sensitive || rerank_levels_mask == 0, preserving checkmark)
    items.push(MenuEntry::Item {
        id: MenuCmd::ToggleRerank.id(),
        label: "語意校正".to_owned(),
        checked: cfg.rerank,
        enabled: act && cfg.demote_sensitive && cfg.rerank_levels_mask != 0,
    });

    // 9. 已開啟的詞包 block (only when loaded_packs_mask != 0)
    if cfg.loaded_packs_mask != 0 {
        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Item {
            id: ID_HEADER_LOADED_PACKS,
            label: "已開啟的詞包".to_owned(),
            checked: false,
            enabled: false,
        });
        for (idx, &(bit, name)) in PACK_MENU_ORDER.iter().enumerate() {
            if (cfg.loaded_packs_mask & bit) != 0 {
                items.push(MenuEntry::Item {
                    id: ID_PACK_BASE + idx as u32,
                    label: name.to_owned(),
                    checked: false,
                    enabled: false,
                });
            }
        }
        items.push(MenuEntry::Separator);
    }

    // 10. 這個 App 用聊天設定 (hidden when app_chat_state == 0; grayed out when profile_mode != 0)
    if cfg.app_chat_state != APP_CHAT_HIDDEN {
        let checked = match cfg.profile_mode {
            1 => true,
            2 => false,
            _ => cfg.app_chat_state == APP_CHAT_CHAT,
        };
        items.push(MenuEntry::Item {
            id: MenuCmd::ToggleThisAppChat.id(),
            label: "這個 App 用聊天設定".to_owned(),
            checked,
            enabled: act && cfg.profile_mode == 0,
        });
    }

    // 11. 有新版本 <M>.<m>.<p>，按此更新… (release-ids && !timing && update_avail > APP_VERSION)
    if inp.release_ids && !inp.timing && cfg.update_avail != (0, 0, 0) && cfg.update_avail > inp.app_version {
        let (ma, mi, pa) = cfg.update_avail;
        items.push(MenuEntry::Item {
            id: MenuCmd::OpenUpdatePage.id(),
            label: format!("有新版本 {ma}.{mi}.{pa}，按此更新…"),
            checked: false,
            enabled: act,
        });
    }

    // 12. 善解輸入法設定…
    items.push(MenuEntry::Item {
        id: MenuCmd::OpenSettings.id(),
        label: "善解輸入法設定…".to_owned(),
        checked: false,
        enabled: act,
    });

    // 13. 清除選字記憶…
    items.push(MenuEntry::Item {
        id: MenuCmd::OpenClearLearning.id(),
        label: "清除選字記憶…".to_owned(),
        checked: false,
        enabled: act,
    });

    // 14. 選字記憶無法存檔 (shown when either bit0 unavailable or bit1 cannot_save is set)
    if (cfg.learning_status_flags & (LEARNING_STATUS_UNAVAILABLE | LEARNING_STATUS_CANNOT_SAVE)) != 0 {
        items.push(MenuEntry::Item {
            id: ID_STATUS_CANNOT_SAVE,
            label: "選字記憶無法存檔".to_owned(),
            checked: false,
            enabled: false,
        });
    }

    items
}

/// Allocates a non-zero, non-`TF_INVALID_COOKIE` sink cookie not currently in use (WIN-W12 S8).
pub fn alloc_cookie(next: &mut u32, is_used: impl Fn(u32) -> bool) -> Option<u32> {
    for _ in 0..=MAX_SINKS + 2 {
        let c = *next;
        *next = c.wrapping_add(1);
        if c == 0 || c == INVALID_COOKIE || is_used(c) {
            continue;
        }
        return Some(c);
    }
    None
}

/// Static mode glyph for taskbar icon and `GetText` (`"解"` Chinese / `"英"` English).
pub const fn icon_glyph(ascii: bool) -> &'static str {
    if ascii {
        "英"
    } else {
        "解"
    }
}

/// Static tooltip text (compile-time literals only, WIN-W12 S11).
pub const fn tooltip_text(ascii: bool) -> &'static str {
    if cfg!(feature = "release-ids") {
        if ascii {
            "善解輸入法（英文）"
        } else {
            "善解輸入法（中文）"
        }
    } else if ascii {
        "善解輸入法（開發版）（英文）"
    } else {
        "善解輸入法（開發版）（中文）"
    }
}

/// Clamps a screen popup anchor point into the target monitor's work area (`rcWork`).
pub const fn clamp_menu_point(x: i32, y: i32, left: i32, top: i32, right: i32, bottom: i32) -> (i32, i32) {
    let cx = if right >= left {
        if x < left {
            left
        } else if x > right {
            right
        } else {
            x
        }
    } else {
        x
    };
    let cy = if bottom >= top {
        if y < top {
            top
        } else if y > bottom {
            bottom
        } else {
            y
        }
    } else {
        y
    };
    (cx, cy)
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::client;
    use crate::guard;
    use crate::guids::{CLSID_SHANJIE, PROFILE_NAME};
    use crate::tip::TextService;
    use crate::token;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::{w, BOOL, BSTR, GUID, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_MORE_DATA, ERROR_SUCCESS, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HWND, LPARAM, POINT, RECT, TRUE, WPARAM,
    };
    use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F};
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Factory, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, MonitorFromPoint, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenCurrentUser, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_QUERY_VALUE, KEY_READ, REG_DWORD, REG_LINK, REG_OPTION_OPEN_LINK, REG_VALUE_TYPE,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus};
    use windows::Win32::UI::TextServices::{
        ITfLangBarItemButton, ITfLangBarItemButton_Impl, ITfLangBarItemSink, ITfLangBarItem_Impl, ITfMenu, ITfSource, ITfSource_Impl, TfLBIClick, GUID_LBI_INPUTMODE,
        TF_INVALID_COOKIE, TF_LANGBARITEMINFO, TF_LBI_CLK_LEFT, TF_LBI_CLK_RIGHT, TF_LBI_ICON, TF_LBI_STATUS_HIDDEN, TF_LBI_STYLE_BTN_BUTTON, TF_LBI_STYLE_SHOWNINTRAY,
        TF_LBI_TOOLTIP, TF_LBMENUF_CHECKED, TF_LBMENUF_GRAYED, TF_LBMENUF_SEPARATOR,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DestroyMenu, DestroyWindow, GetSystemMetrics, GetWindowThreadProcessId, InsertMenuItemW, IsWindow, PostMessageW,
        SetForegroundWindow, TrackPopupMenuEx, HICON, HMENU, ICONINFO, MENUITEMINFOW, MFS_CHECKED, MFS_ENABLED, MFS_GRAYED, MFS_UNCHECKED, MFT_SEPARATOR, MFT_STRING,
        MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, SM_CXSMICON, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_LEFTBUTTON, TPM_NONOTIFY, TPM_RETURNCMD, WM_NULL, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows_core::{implement, ComObject, Error, IUnknown, IUnknownImpl, Interface, Ref, Result};

    const _: () = {
        assert!(SYSTEM_RID == token::SYSTEM_RID);
        assert!(INVALID_COOKIE == TF_INVALID_COOKIE);
    };

    /// `CONNECT_E_NOCONNECTION` (`0x80040200`), `CONNECT_E_ADVISELIMIT` (`0x80040201`), `CONNECT_E_CANNOTCONNECT` (`0x80040202`).
    const CONNECT_E_NOCONNECTION: HRESULT = HRESULT(0x8004_0200u32 as i32);
    const CONNECT_E_ADVISELIMIT: HRESULT = HRESULT(0x8004_0201u32 as i32);
    const CONNECT_E_CANNOTCONNECT: HRESULT = HRESULT(0x8004_0202u32 as i32);

    /// Process-level S6 gate checked BEFORE querying `ITfLangBarItemMgr` or creating any icon.
    pub fn process_may_register_langbar() -> bool {
        let Some(f) = token::process_facts() else {
            return false;
        };
        may_register_langbar(f.session, token::is_service_account(&f.user), f.integrity, client::may_connect())
    }

    // ---- Anti-link read-only `SystemUsesLightTheme` reader (WIN-W12 §1.1) ----

    struct RegKey(HKEY);
    impl Drop for RegKey {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: opened by `RegOpenCurrentUser` or `RegOpenKeyExW` below.
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    fn is_symlink(h: HKEY) -> bool {
        let mut ty = REG_VALUE_TYPE::default();
        let mut cb = 0u32;
        // SAFETY: read-only query on opened key handle.
        let rc = unsafe { RegQueryValueExW(h, w!("SymbolicLinkValue"), None, Some(&mut ty), None, Some(&mut cb)) };
        (rc == ERROR_SUCCESS || rc == ERROR_MORE_DATA) && ty == REG_LINK
    }

    fn open_layer_nolink(parent: HKEY, layer: &str) -> std::result::Result<RegKey, u32> {
        let wname: Vec<u16> = layer.encode_utf16().chain([0]).collect();
        let mut h = HKEY::default();
        // SAFETY: NUL-terminated layer name; `REG_OPTION_OPEN_LINK` opens a symlink itself without following it.
        let rc = unsafe { RegOpenKeyExW(parent, PCWSTR(wname.as_ptr()), Some(REG_OPTION_OPEN_LINK.0), KEY_QUERY_VALUE, &mut h) };
        if rc != ERROR_SUCCESS {
            return Err(rc.0);
        }
        let key = RegKey(h);
        if is_symlink(key.0) {
            return Err(ERROR_ACCESS_DENIED.0);
        }
        Ok(key)
    }

    /// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\SystemUsesLightTheme`
    /// without following any `REG_LINK`. Returns `false` for dark taskbar (`0`), and safely falls back to
    /// `true` (light taskbar) on `AppContainer` access denial, missing key, symlink, or unexpected type (§1.1).
    pub fn system_uses_light_theme() -> bool {
        let mut hkcu_raw = HKEY::default();
        // SAFETY: valid out pointer; closed by `RegKey`.
        if unsafe { RegOpenCurrentUser(KEY_READ.0, &mut hkcu_raw) } != ERROR_SUCCESS {
            return true;
        }
        let hkcu = RegKey(hkcu_raw);
        let mut cur: Option<RegKey> = None;
        for layer in ["Software", "Microsoft", "Windows", "CurrentVersion", "Themes", "Personalize"] {
            let parent = cur.as_ref().map_or(hkcu.0, |k| k.0);
            let Ok(next) = open_layer_nolink(parent, layer) else {
                return true;
            };
            cur = Some(next);
        }
        let Some(key) = cur else {
            return true;
        };
        let mut ty = REG_VALUE_TYPE::default();
        let mut data = 1u32;
        let mut cb = std::mem::size_of::<u32>() as u32;
        // SAFETY: 4-byte out buffer and static NUL-terminated value name.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                w!("SystemUsesLightTheme"),
                None,
                Some(&mut ty),
                Some((&mut data as *mut u32).cast::<u8>()),
                Some(&mut cb),
            )
        };
        if rc == ERROR_SUCCESS && ty == REG_DWORD && cb == 4 {
            data != 0
        } else {
            true
        }
    }

    // ---- Crisp Direct2D / DirectWrite 32-bpp ARGB icon renderer (zero GDI leak, S9) ----

    struct DcGuard(HDC);
    impl Drop for DcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: memory DC created by `CreateCompatibleDC`.
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    struct GdiObjGuard(HGDIOBJ);
    impl Drop for GdiObjGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: GDI bitmap owned by this guard, not selected into any DC.
                unsafe {
                    let _ = DeleteObject(self.0);
                }
            }
        }
    }

    struct SelectGuard {
        dc: HDC,
        prev: HGDIOBJ,
    }
    impl Drop for SelectGuard {
        fn drop(&mut self) {
            if !self.dc.is_invalid() && !self.prev.is_invalid() {
                // SAFETY: restores the original bitmap into `self.dc` before deleting our DIBSection.
                unsafe {
                    let _ = SelectObject(self.dc, self.prev);
                }
            }
        }
    }

    /// Taskbar small-icon pixel dimension at the primary monitor's effective DPI (`16` @100%, `24` @150%, `32` @200%).
    fn icon_pixel_size() -> i32 {
        // SAFETY: read-only monitor / system metrics queries.
        let px = unsafe {
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            if !mon.is_invalid() && GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x >= 96 {
                GetSystemMetricsForDpi(SM_CXSMICON, dpi_x)
            } else {
                GetSystemMetrics(SM_CXSMICON)
            }
        };
        px.clamp(16, 64)
    }

    /// Constructs `windows_numerics::Vector2` (`[f32; 2]`) without adding a new crate dependency to `Cargo.lock`.
    fn d2d_origin<T>(x: f32, y: f32) -> T {
        const { assert!(std::mem::size_of::<T>() == 8) };
        // SAFETY: `T` is `windows_numerics::Vector2` (two `f32`, `repr(C)`, X then Y).
        unsafe { std::mem::transmute_copy(&[x, y]) }
    }

    /// Renders the rounded-square 「解」/「英」 taskbar mode icon matching `scripts/make-icon.swift` proportions
    /// into a premultiplied BGRA byte buffer (`size * size * 4` bytes). All GDI/D2D resources are released
    /// strictly before returning.
    fn render_icon_bgra(size: i32, ascii: bool, light_theme: bool) -> Option<Vec<u8>> {
        let byte_len = (size as usize).checked_mul(size as usize)?.checked_mul(4)?;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // SAFETY: RAII guards guarantee `SelectObject` restore, `DeleteObject`, and `DeleteDC` on every exit path.
        unsafe {
            let dc = DcGuard(CreateCompatibleDC(None));
            if dc.0.is_invalid() {
                return None;
            }
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp_raw = CreateDIBSection(Some(dc.0), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let bmp = GdiObjGuard(HGDIOBJ(bmp_raw.0));
            if bits.is_null() {
                return None;
            }
            let prev = SelectObject(dc.0, bmp.0);
            let _sel = SelectGuard { dc: dc.0, prev };

            // Keep D2D/DWrite COM objects in an inner scope so `ID2D1DCRenderTarget` releases its DC binding
            // BEFORE `SelectGuard` restores the old bitmap and `DeleteObject`/`DeleteDC` run.
            {
                let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
                let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let rt = d2d.CreateDCRenderTarget(&props).ok()?;
                let rc = RECT { left: 0, top: 0, right: size, bottom: size };
                rt.BindDC(dc.0, &rc).ok()?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

                let fg = if light_theme {
                    D2D1_COLOR_F { r: 0.10, g: 0.10, b: 0.10, a: 1.0 }
                } else {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
                };
                let brush = rt.CreateSolidColorBrush(&fg, None).ok()?;

                let s = size as f32;
                let scale = s / 16.0;
                let inset = 1.0 * scale;
                let radius = 3.0 * scale;
                let stroke = 1.2 * scale;
                let font_size = 10.5 * scale;

                let format = dw
                    .CreateTextFormat(
                        w!("Microsoft JhengHei UI"),
                        None,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        font_size,
                        w!("zh-TW"),
                    )
                    .ok()?;
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let glyph_w: Vec<u16> = icon_glyph(ascii).encode_utf16().collect();
                let layout = dw.CreateTextLayout(&glyph_w, &format, s, s).ok()?;

                let rounded = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: inset, top: inset, right: s - inset, bottom: s - inset },
                    radiusX: radius,
                    radiusY: radius,
                };

                rt.BeginDraw();
                rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
                rt.DrawRoundedRectangle(&rounded, &brush, stroke, None);
                // Slight upward optical nudge (-0.35 * scale) centers CJK glyphs visually inside the rounded seal.
                rt.DrawTextLayout(d2d_origin(0.0, -0.35 * scale), &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                rt.EndDraw(None, None).ok()?;
            }

            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), byte_len).to_vec();
            Some(pixels)
        }
    }

    /// Creates a fresh caller-owned 32-bpp ARGB `HICON` from premultiplied BGRA pixels and immediately
    /// `DeleteObject`s both intermediate `HBITMAP`s (`hbmColor` and `hbmMask`) before returning (WIN-W12 S9).
    fn create_hicon_from_bgra(size: i32, pixels: &[u8]) -> Option<HICON> {
        if size <= 0 {
            return None;
        }
        let expected = (size as usize).checked_mul(size as usize)?.checked_mul(4)?;
        if pixels.len() != expected {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mask_stride = (size as usize).div_ceil(16) * 2;
        let mask_bits = vec![0u8; mask_stride.checked_mul(size as usize)?];
        // SAFETY: RAII `GdiObjGuard` destroys both intermediate HBITMAPs immediately before return (zero GDI leak).
        unsafe {
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm_color: HBITMAP = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let _color_guard = GdiObjGuard(HGDIOBJ(hbm_color.0));
            if bits.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), expected);

            let hbm_mask: HBITMAP = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
            if hbm_mask.is_invalid() {
                return None;
            }
            let _mask_guard = GdiObjGuard(HGDIOBJ(hbm_mask.0));

            let info = ICONINFO {
                fIcon: TRUE,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let icon = CreateIconIndirect(&info).ok()?;
            if icon.is_invalid() {
                return None;
            }
            Some(icon)
        }
    }

    // ---- Native Win32 popup menu helpers for `OnClick(TF_LBI_CLK_RIGHT)` (WIN-W12 §1.2) ----

    /// RAII wrapper ensuring `DestroyMenu` runs on every exit path (zero USER handle leak, S9).
    struct MenuGuard(HMENU);
    impl Drop for MenuGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: popup menu created by `CreatePopupMenu`.
                unsafe {
                    let _ = DestroyMenu(self.0);
                }
            }
        }
    }

    /// RAII wrapper destroying a transient fallback owner window right after `TrackPopupMenuEx` returns (S9).
    struct HwndGuard(HWND);
    impl Drop for HwndGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: transient hidden popup window on this thread, created by `CreateWindowExW`.
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    /// RAII reset guard for `LangBarButton::menu_open` so rapid right-clicks never nest modal menus.
    struct MenuOpenGuard<'a>(&'a Cell<bool>);
    impl Drop for MenuOpenGuard<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    /// Builds a native Win32 `HMENU` matching `build_menu_spec` entries.
    fn build_hmenu_from_entries(entries: &[MenuEntry]) -> Option<MenuGuard> {
        // SAFETY: creates a fresh empty popup menu handle owned by `MenuGuard`.
        let raw = unsafe { CreatePopupMenu() }.ok()?;
        if raw.is_invalid() {
            return None;
        }
        let menu = MenuGuard(raw);
        for (idx, entry) in entries.iter().enumerate() {
            let pos = u32::try_from(idx).ok()?;
            match entry {
                MenuEntry::Separator => {
                    let mii = MENUITEMINFOW {
                        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_FTYPE,
                        fType: MFT_SEPARATOR,
                        ..Default::default()
                    };
                    // SAFETY: `menu.0` is a valid `HMENU` and `mii.cbSize` is initialized.
                    unsafe {
                        InsertMenuItemW(menu.0, pos, true, &mii).ok()?;
                    }
                }
                MenuEntry::Item { id, label, checked, enabled } => {
                    let mut text: Vec<u16> = label.encode_utf16().chain([0]).collect();
                    let f_state = (if *checked { MFS_CHECKED } else { MFS_UNCHECKED }) | (if *enabled { MFS_ENABLED } else { MFS_GRAYED });
                    let mii = MENUITEMINFOW {
                        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_STRING,
                        fType: MFT_STRING,
                        fState: f_state,
                        wID: *id,
                        dwTypeData: PWSTR(text.as_mut_ptr()),
                        ..Default::default()
                    };
                    // SAFETY: `menu.0` is valid and `text` remains alive and NUL-terminated across `InsertMenuItemW`.
                    unsafe {
                        InsertMenuItemW(menu.0, pos, true, &mii).ok()?;
                    }
                }
            }
        }
        Some(menu)
    }

    fn is_current_thread_window(hwnd: HWND) -> bool {
        if hwnd.is_invalid() {
            return false;
        }
        // SAFETY: read-only validity and thread-ownership queries on an HWND.
        unsafe { IsWindow(Some(hwnd)).as_bool() && GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() }
    }

    /// Chooses a current-thread owner `HWND` for `TrackPopupMenuEx`, falling back to a transient
    /// 0x0 hidden `WS_POPUP | WS_EX_TOOLWINDOW` `STATIC` window (never `HWND_MESSAGE`).
    fn resolve_popup_owner(svc: Option<&ComObject<TextService>>) -> Option<(HWND, Option<HwndGuard>)> {
        if let Some(h) = svc.and_then(|s| s.popup_owner_hwnd()) {
            if is_current_thread_window(h) {
                return Some((h, None));
            }
        }
        // SAFETY: thread-local focus window query.
        let focus = unsafe { GetFocus() };
        if is_current_thread_window(focus) {
            return Some((focus, None));
        }
        // SAFETY: thread-local active window query.
        let active = unsafe { GetActiveWindow() };
        if is_current_thread_window(active) {
            return Some((active, None));
        }
        // SAFETY: zero-sized hidden popup window on the current thread; destroyed immediately after `TrackPopupMenuEx`.
        let transient = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        if transient.is_invalid() {
            return None;
        }
        Some((transient, Some(HwndGuard(transient))))
    }

    fn clamp_to_monitor_work_area(pt: POINT) -> (i32, i32) {
        // SAFETY: read-only monitor lookup.
        let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        if mon.is_invalid() {
            return (pt.x, pt.y);
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `mon` is valid and `mi.cbSize` is initialized.
        if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
            clamp_menu_point(pt.x, pt.y, mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
        } else {
            (pt.x, pt.y)
        }
    }

    // ---- `LangBarButton` COM implementation (`ITfLangBarItemButton` + `ITfSource`) ----

    struct LangBarState {
        svc: Option<ComObject<TextService>>,
        active: bool,
        detached: bool,
        ascii: bool,
        light_theme: bool,
        sinks: Vec<(u32, ITfLangBarItemSink)>,
        next_cookie: u32,
        /// Pure heap byte cache `(size, ascii, light_theme) -> BGRA bytes` (holds ZERO GDI handles).
        pixel_cache: Option<((i32, bool, bool), Vec<u8>)>,
    }

    static ATTEMPTED: AtomicBool = AtomicBool::new(false);

    /// Returns `true` once the thread-local `ACTIVE_LANGBAR` slot has been touched (guards `DllCanUnloadNow` against unloading while a TLS destructor is registered).
    pub(crate) fn attempted() -> bool {
        ATTEMPTED.load(Ordering::Acquire)
    }

    thread_local! {
        /// Active `LangBarButton` on this UI thread for `WM_SETTINGCHANGE` theme updates; cleared on `detach()`.
        static ACTIVE_LANGBAR: RefCell<Option<ComObject<LangBarButton>>> = const { RefCell::new(None) };
    }

    #[implement(ITfLangBarItemButton, ITfSource)]
    pub struct LangBarButton {
        state: RefCell<LangBarState>,
        menu_open: Cell<bool>,
    }

    impl LangBarButton {
        pub fn new(svc: ComObject<TextService>, initial_ascii: bool) -> Self {
            crate::dll::OBJECTS.fetch_add(1, Ordering::AcqRel);
            Self {
                state: RefCell::new(LangBarState {
                    svc: Some(svc),
                    active: true,
                    detached: false,
                    ascii: initial_ascii,
                    light_theme: system_uses_light_theme(),
                    sinks: Vec::new(),
                    next_cookie: 1,
                    pixel_cache: None,
                }),
                menu_open: Cell::new(false),
            }
        }

        #[cfg(test)]
        pub(crate) fn new_standalone_for_test(initial_ascii: bool, light_theme: bool) -> Self {
            crate::dll::OBJECTS.fetch_add(1, Ordering::AcqRel);
            Self {
                state: RefCell::new(LangBarState {
                    svc: None,
                    active: true,
                    detached: false,
                    ascii: initial_ascii,
                    light_theme,
                    sinks: Vec::new(),
                    next_cookie: 1,
                    pixel_cache: None,
                }),
                menu_open: Cell::new(false),
            }
        }
    }

    impl Drop for LangBarButton {
        fn drop(&mut self) {
            if let Ok(mut st) = self.state.try_borrow_mut() {
                st.detached = true;
                st.active = false;
                st.svc = None;
                st.sinks.clear();
                st.pixel_cache = None;
            }
            crate::dll::OBJECTS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl LangBarButton_Impl {
        /// Records this button as the thread's active button for `WM_SETTINGCHANGE` notifications.
        pub fn register_thread_active(&self) {
            ATTEMPTED.store(true, Ordering::Release);
            let obj = self.to_object();
            let _ = ACTIVE_LANGBAR.try_with(|c| {
                if let Ok(mut slot) = c.try_borrow_mut() {
                    *slot = Some(obj);
                }
            });
        }

        /// Detaches this button from `TextService`, clears all sinks & cached pixels, and removes the
        /// thread-local reference (breaks reference cycles cleanly, WIN-W12 S9).
        pub fn detach(&self) {
            ATTEMPTED.store(true, Ordering::Release);
            let my_ptr = self as *const Self as usize;
            let _ = ACTIVE_LANGBAR.try_with(|c| {
                if let Ok(mut slot) = c.try_borrow_mut() {
                    if slot.as_ref().is_some_and(|b| (&**b as *const Self as usize) == my_ptr) {
                        *slot = None;
                    }
                }
            });
            // Drop any COM references (svc, sinks) AFTER releasing `self.state` borrow to prevent re-entrant borrow panics.
            let (old_svc, old_sinks) = match self.state.try_borrow_mut() {
                Ok(mut st) => {
                    st.detached = true;
                    st.active = false;
                    st.pixel_cache = None;
                    (st.svc.take(), std::mem::take(&mut st.sinks))
                }
                Err(_) => (None, Vec::new()),
            };
            drop(old_sinks);
            drop(old_svc);
        }

        fn is_live(&self) -> bool {
            let Ok(st) = self.state.try_borrow() else {
                return false;
            };
            if !st.active || st.detached {
                return false;
            }
            st.svc.as_ref().map_or(true, |svc| svc.is_active())
        }

        /// Notifies all advised `ITfLangBarItemSink`s with ZERO `RefCell` borrows held (S8 re-entrancy safe).
        pub fn notify_update(&self, flags: u32) {
            let sinks: Vec<ITfLangBarItemSink> = {
                let Ok(st) = self.state.try_borrow() else {
                    return;
                };
                if !st.active || st.detached {
                    return;
                }
                st.sinks.iter().map(|(_, s)| s.clone()).collect()
            };
            for sink in sinks {
                // SAFETY: live COM sink advised via `ITfSource::AdviseSink`; zero RefCell borrow held.
                unsafe {
                    let _ = sink.OnUpdate(flags);
                }
            }
        }

        /// Updates mode (`ascii`) and re-checks `SystemUsesLightTheme`; notifies TSF iff changed (zero borrow held across `OnUpdate`).
        pub fn sync_state(&self, ascii: bool, force_notify: bool) {
            let light = system_uses_light_theme();
            let changed = {
                let Ok(mut st) = self.state.try_borrow_mut() else {
                    return;
                };
                if !st.active || st.detached {
                    return;
                }
                let diff = st.ascii != ascii || st.light_theme != light;
                st.ascii = ascii;
                st.light_theme = light;
                diff
            };
            if changed || force_notify {
                self.notify_update(TF_LBI_ICON | TF_LBI_TOOLTIP);
            }
        }

        /// Re-checks `SystemUsesLightTheme` and fires `OnUpdate(TF_LBI_ICON)` if the taskbar theme flipped.
        pub fn refresh_theme(&self) {
            let light = system_uses_light_theme();
            let changed = {
                let Ok(mut st) = self.state.try_borrow_mut() else {
                    return;
                };
                if !st.active || st.detached {
                    return;
                }
                let diff = st.light_theme != light;
                st.light_theme = light;
                diff
            };
            if changed {
                self.notify_update(TF_LBI_ICON);
            }
        }

        /// Refreshes host config and builds the ordered 14-item menu spec with ZERO `RefCell` borrows held across pipe/COM calls (S8).
        fn collect_menu_entries(&self) -> Vec<MenuEntry> {
            let svc = self.state.try_borrow().ok().and_then(|st| st.svc.clone());
            // Refresh host config (40 ms timeout, never trips key breaker; §1.2).
            if client::ready() {
                client::get_config();
            }
            let cfg = client::config().or_else(client::last_config).unwrap_or_default();
            let learning_pause = svc.as_ref().map_or(LearningPause::None, |s| s.sample_learning_pause_for_menu());
            build_menu_spec(
                &cfg,
                MenuInputs {
                    learning_pause,
                    may_menu_action: client::may_menu_action(),
                    release_ids: cfg!(feature = "release-ids"),
                    timing: cfg!(feature = "timing"),
                    app_version: shanjie_win_proto::APP_VERSION.tuple(),
                },
            )
        }

        /// Shared command dispatcher for `InitMenu`/`OnMenuSelect` and `OnClick(TF_LBI_CLK_RIGHT)` (S2, S8).
        fn dispatch_menu_cmd(&self, wid: u32) {
            if !self.is_live() {
                return;
            }
            // Closed command enum: silently ignores unknown/header/separator/status IDs (S8).
            let Some(cmd) = MenuCmd::from_id(wid) else {
                return;
            };
            // Client-side defense-in-depth token gate (host enforces S2 authoritatively).
            if !client::may_menu_action() {
                return;
            }
            let svc = self.state.try_borrow().ok().and_then(|st| st.svc.clone());
            // Zero RefCell borrow held across 40 ms pipe round-trip (S8).
            if client::menu_action(cmd.to_proto_action()).is_some() {
                if let Some(svc) = svc {
                    svc.sync_langbar_icon(true);
                } else {
                    self.notify_update(TF_LBI_ICON | TF_LBI_TOOLTIP);
                }
            }
        }

        /// Shows the native Win32 popup menu on `OnClick(TF_LBI_CLK_RIGHT)` for Windows 10/11 taskbar `InputIndicator` (WIN-W12 §1.2).
        fn show_popup_menu(&self, pt: POINT) -> Result<()> {
            if self.menu_open.replace(true) {
                return Ok(());
            }
            let _open_guard = MenuOpenGuard(&self.menu_open);

            let entries = self.collect_menu_entries();
            let Some(menu) = build_hmenu_from_entries(&entries) else {
                return Ok(());
            };
            let svc = self.state.try_borrow().ok().and_then(|st| st.svc.clone());
            let Some((owner, transient_owner)) = resolve_popup_owner(svc.as_ref()) else {
                return Ok(());
            };
            drop(svc);

            let (x, y) = clamp_to_monitor_work_area(pt);
            let flags = (TPM_NONOTIFY | TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_LEFTBUTTON).0;
            // SAFETY: Win32 KB135788 foreground + `WM_NULL` pattern around `TrackPopupMenuEx`;
            // zero `RefCell` borrows held across the modal message loop.
            let cmd_id = unsafe {
                let _ = SetForegroundWindow(owner);
                let ret = TrackPopupMenuEx(menu.0, flags, x, y, owner, None);
                let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
                ret.0
            };
            drop(menu);
            drop(transient_owner);

            if !self.is_live() {
                return Ok(());
            }
            self.refresh_theme();
            if cmd_id > 0 {
                self.dispatch_menu_cmd(cmd_id as u32);
            }
            Ok(())
        }
    }

    /// Invoked by `cand.rs` / `modehint.rs` on `WM_SETTINGCHANGE` to refresh taskbar icon contrast live.
    pub fn notify_theme_changed_on_thread() {
        ATTEMPTED.store(true, Ordering::Release);
        let btn = ACTIVE_LANGBAR
            .try_with(|c| c.try_borrow().ok().and_then(|s| s.clone()))
            .ok()
            .flatten();
        if let Some(btn) = btn {
            btn.refresh_theme();
        }
    }

    impl ITfLangBarItem_Impl for LangBarButton_Impl {
        fn GetInfo(&self, pinfo: *mut TF_LANGBARITEMINFO) -> Result<()> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                if pinfo.is_null() {
                    return Err(Error::from_hresult(E_POINTER));
                }
                let mut desc = [0u16; 32];
                for (i, u) in PROFILE_NAME.encode_utf16().take(31).enumerate() {
                    desc[i] = u;
                }
                let info = TF_LANGBARITEMINFO {
                    clsidService: CLSID_SHANJIE,
                    guidItem: GUID_LBI_INPUTMODE,
                    dwStyle: TF_LBI_STYLE_SHOWNINTRAY | TF_LBI_STYLE_BTN_BUTTON,
                    ulSort: 0,
                    szDescription: desc,
                };
                // SAFETY: `pinfo` checked non-null; TSF passes a writable `TF_LANGBARITEMINFO` out pointer.
                unsafe {
                    *pinfo = info;
                }
                Ok(())
            })
        }

        fn GetStatus(&self) -> Result<u32> {
            guard::com(|| {
                if !self.is_live() {
                    return Ok(TF_LBI_STATUS_HIDDEN);
                }
                Ok(0)
            })
        }

        fn Show(&self, _fshow: BOOL) -> Result<()> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                Ok(())
            })
        }

        fn GetTooltipString(&self) -> Result<BSTR> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                let ascii = self.state.try_borrow().map_err(|_| guard::fail())?.ascii;
                Ok(BSTR::from(tooltip_text(ascii)))
            })
        }
    }

    impl ITfLangBarItemButton_Impl for LangBarButton_Impl {
        fn OnClick(&self, click: TfLBIClick, pt: &POINT, _prcarea: *const RECT) -> Result<()> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                if click == TF_LBI_CLK_LEFT {
                    // Clone `svc` and drop `self.state` borrow BEFORE calling into `TextService` / TSF / pipe (S8).
                    let svc = {
                        let st = self.state.try_borrow().map_err(|_| guard::fail())?;
                        st.svc.clone()
                    };
                    if let Some(svc) = svc {
                        svc.toggle_ascii_from_langbar();
                    }
                    return Ok(());
                }
                if click == TF_LBI_CLK_RIGHT {
                    return self.show_popup_menu(*pt);
                }
                Ok(())
            })
        }

        fn InitMenu(&self, pmenu: Ref<'_, ITfMenu>) -> Result<()> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                let menu = pmenu.ok()?.clone();
                let entries = self.collect_menu_entries();
                for entry in entries {
                    match entry {
                        MenuEntry::Separator => {
                            // SAFETY: live `ITfMenu`, separator entry takes empty text and null submenu pointer.
                            unsafe {
                                let _ = menu.AddMenuItem(0, TF_LBMENUF_SEPARATOR, HBITMAP::default(), HBITMAP::default(), &[], std::ptr::null_mut());
                            }
                        }
                        MenuEntry::Item { id, label, checked, enabled } => {
                            let mut flags = 0u32;
                            if checked {
                                flags |= TF_LBMENUF_CHECKED;
                            }
                            if !enabled {
                                flags |= TF_LBMENUF_GRAYED;
                            }
                            let text: Vec<u16> = label.encode_utf16().collect();
                            // SAFETY: live `ITfMenu` and live UTF-16 slice (not NUL-terminated; `AddMenuItem` passes length).
                            unsafe {
                                let _ = menu.AddMenuItem(id, flags, HBITMAP::default(), HBITMAP::default(), &text, std::ptr::null_mut());
                            }
                        }
                    }
                }
                self.refresh_theme();
                Ok(())
            })
        }

        fn OnMenuSelect(&self, wid: u32) -> Result<()> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                self.dispatch_menu_cmd(wid);
                Ok(())
            })
        }

        fn GetIcon(&self) -> Result<HICON> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                let size = icon_pixel_size();
                let light = system_uses_light_theme();
                let (ascii, cached_pixels) = {
                    let mut st = self.state.try_borrow_mut().map_err(|_| guard::fail())?;
                    st.light_theme = light;
                    let key = (size, st.ascii, light);
                    let hit = st.pixel_cache.as_ref().and_then(|(k, v)| (*k == key).then(|| v.clone()));
                    (st.ascii, hit)
                };
                let pixels = match cached_pixels {
                    Some(p) => p,
                    None => {
                        let rendered = render_icon_bgra(size, ascii, light).ok_or_else(guard::fail)?;
                        if let Ok(mut st) = self.state.try_borrow_mut() {
                            if !st.detached {
                                st.pixel_cache = Some(((size, ascii, light), rendered.clone()));
                            }
                        }
                        rendered
                    }
                };
                create_hicon_from_bgra(size, &pixels).ok_or_else(guard::fail)
            })
        }

        fn GetText(&self) -> Result<BSTR> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                let ascii = self.state.try_borrow().map_err(|_| guard::fail())?.ascii;
                Ok(BSTR::from(icon_glyph(ascii)))
            })
        }
    }

    impl ITfSource_Impl for LangBarButton_Impl {
        fn AdviseSink(&self, riid: *const GUID, punk: Ref<'_, IUnknown>) -> Result<u32> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                if riid.is_null() {
                    return Err(Error::from_hresult(E_INVALIDARG));
                }
                // SAFETY: checked non-null above.
                if unsafe { *riid } != ITfLangBarItemSink::IID {
                    return Err(Error::from_hresult(CONNECT_E_CANNOTCONNECT));
                }
                let unk = punk.ok()?;
                let sink: ITfLangBarItemSink = unk.cast().map_err(|_| Error::from_hresult(E_NOINTERFACE))?;
                let mut st = self.state.try_borrow_mut().map_err(|_| guard::fail())?;
                if !st.active || st.detached {
                    return Err(Error::from_hresult(E_FAIL));
                }
                if st.sinks.len() >= MAX_SINKS {
                    return Err(Error::from_hresult(CONNECT_E_ADVISELIMIT));
                }
                let used = |c: u32| st.sinks.iter().any(|(k, _)| *k == c);
                let mut next = st.next_cookie;
                let cookie = alloc_cookie(&mut next, used).ok_or_else(|| Error::from_hresult(CONNECT_E_ADVISELIMIT))?;
                st.next_cookie = next;
                st.sinks.push((cookie, sink));
                Ok(cookie)
            })
        }

        fn UnadviseSink(&self, dwcookie: u32) -> Result<()> {
            guard::com(|| {
                if !self.is_live() {
                    return Err(Error::from_hresult(E_FAIL));
                }
                if dwcookie == 0 || dwcookie == TF_INVALID_COOKIE {
                    return Err(Error::from_hresult(CONNECT_E_NOCONNECTION));
                }
                let removed = {
                    let mut st = self.state.try_borrow_mut().map_err(|_| guard::fail())?;
                    if let Some(pos) = st.sinks.iter().position(|(k, _)| *k == dwcookie) {
                        Some(st.sinks.remove(pos))
                    } else {
                        None
                    }
                };
                // Drop sink interface outside `self.state` borrow.
                if removed.is_some() {
                    drop(removed);
                    Ok(())
                } else {
                    Err(Error::from_hresult(CONNECT_E_NOCONNECTION))
                }
            })
        }
    }

    #[cfg(test)]
    mod win_tests {
        use super::*;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
        use windows::Win32::UI::TextServices::{ITfLangBarItem, ITfLangBarItemSink_Impl};
        use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetMenuItemCount, GetMenuItemInfoW};

        #[implement(ITfLangBarItemSink)]
        struct ReentrantSink {
            btn: RefCell<Option<ComObject<LangBarButton>>>,
            cookie: Cell<u32>,
            calls: Cell<u32>,
            got_icon: Cell<bool>,
            unadvised_ok: Cell<bool>,
        }

        impl ITfLangBarItemSink_Impl for ReentrantSink_Impl {
            fn OnUpdate(&self, _dwflags: u32) -> Result<()> {
                self.calls.set(self.calls.get() + 1);
                if let Some(btn) = self.btn.borrow().clone() {
                    let button_if: ITfLangBarItemButton = btn.to_interface();
                    // Re-entrantly call GetIcon() and UnadviseSink() synchronously from inside OnUpdate!
                    // SAFETY: live COM interface on this thread.
                    if let Ok(hicon) = unsafe { button_if.GetIcon() } {
                        self.got_icon.set(!hicon.is_invalid());
                        // SAFETY: caller-owned HICON returned by GetIcon.
                        unsafe {
                            let _ = DestroyIcon(hicon);
                        }
                    }
                    let c = self.cookie.get();
                    if c != 0 {
                        let src: ITfSource = btn.to_interface();
                        // SAFETY: live COM interface on this thread.
                        if unsafe { src.UnadviseSink(c) }.is_ok() {
                            self.unadvised_ok.set(true);
                        }
                    }
                }
                Ok(())
            }
        }

        /// WIN-W12 S9 / §3.1: 1,000 `GetIcon` + `DestroyIcon` calls produce zero net `GR_GDIOBJECTS` leak.
        #[test]
        fn get_icon_1000_iterations_zero_gdi_leak() {
            let _gdi = crate::GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let btn = ComObject::new(LangBarButton::new_standalone_for_test(false, true));
            let iface: ITfLangBarItemButton = btn.to_interface();
            // Warm up D2D/DWrite once for BOTH Chinese ('解') and English ('英') so first-call
            // lazy system/font-cache allocations don't skew the process-wide GR_GDIOBJECTS delta.
            for ascii in [false, true] {
                btn.sync_state(ascii, false);
                // SAFETY: live COM interface.
                let warm = unsafe { iface.GetIcon() }.expect("warm GetIcon");
                // SAFETY: caller-owned HICON.
                unsafe {
                    assert!(DestroyIcon(warm).is_ok());
                }
            }
            btn.sync_state(false, false);

            // SAFETY: current process pseudo-handle.
            let before = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            for i in 0..1000 {
                if i == 500 {
                    btn.sync_state(true, false);
                }
                // SAFETY: live COM interface.
                let h = unsafe { iface.GetIcon() }.expect("GetIcon");
                assert!(!h.is_invalid());
                // SAFETY: caller-owned HICON destroyed immediately.
                unsafe {
                    assert!(DestroyIcon(h).is_ok());
                }
            }
            // Also exercise fresh D2D/DirectWrite + GDI DC/DIBSection render cycles directly.
            let size = icon_pixel_size();
            let light = system_uses_light_theme();
            for ascii in [false, true] {
                for _ in 0..5 {
                    assert!(render_icon_bgra(size, ascii, light).is_some());
                }
            }
            // SAFETY: current process pseudo-handle.
            let after = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            assert_eq!(after, before, "1000 GetIcon + DestroyIcon calls must leak 0 GDI objects");
            btn.detach();
        }

        /// WIN-W12 S8 / §3.1: synchronous re-entrant `OnUpdate` calling `GetIcon` + `UnadviseSink` never panics on `RefCell`.
        #[test]
        fn synchronous_reentrant_on_update_never_panics() {
            let _gdi = crate::GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let btn = ComObject::new(LangBarButton::new_standalone_for_test(false, false));
            let sink = ComObject::new(ReentrantSink {
                btn: RefCell::new(Some(btn.clone())),
                cookie: Cell::new(0),
                calls: Cell::new(0),
                got_icon: Cell::new(false),
                unadvised_ok: Cell::new(false),
            });
            let src: ITfSource = btn.to_interface();
            let unk: IUnknown = sink.to_interface::<ITfLangBarItemSink>().cast().unwrap();
            // SAFETY: live COM interface.
            let cookie = unsafe { src.AdviseSink(&ITfLangBarItemSink::IID, &unk) }.expect("AdviseSink");
            assert!(cookie != 0 && cookie != TF_INVALID_COOKIE);
            sink.cookie.set(cookie);

            btn.notify_update(TF_LBI_ICON);
            assert_eq!(sink.calls.get(), 1);
            assert!(sink.got_icon.get(), "re-entrant GetIcon succeeded");
            assert!(sink.unadvised_ok.get(), "re-entrant UnadviseSink succeeded");

            // After UnadviseSink inside OnUpdate, a second notify does not call the sink again.
            btn.notify_update(TF_LBI_ICON);
            assert_eq!(sink.calls.get(), 1);

            *sink.btn.borrow_mut() = None;
            btn.detach();
        }

        /// WIN-W12 S6, S8, S9 / §3.1: `dll::OBJECTS` tracks `LangBarButton` lifecycle, `GetInfo` uses identity GUIDs,
        /// `AdviseSink` enforces 16-sink cap & IID check, and detached button rejects all COM callbacks.
        #[test]
        fn objects_lifecycle_advise_cap_and_detached_rejection() {
            let obj_before = crate::dll::OBJECTS.load(Ordering::Acquire);
            let btn = ComObject::new(LangBarButton::new_standalone_for_test(false, true));
            assert_eq!(crate::dll::OBJECTS.load(Ordering::Acquire), obj_before + 1);

            // S9: GetInfo uses CLSID_SHANJIE + GUID_LBI_INPUTMODE + PROFILE_NAME.
            let item: ITfLangBarItem = btn.to_interface::<ITfLangBarItemButton>().into();
            let mut info = TF_LANGBARITEMINFO::default();
            // SAFETY: valid out pointer.
            unsafe { item.GetInfo(&mut info) }.expect("GetInfo");
            assert_eq!(info.clsidService, CLSID_SHANJIE);
            assert_eq!(info.guidItem, GUID_LBI_INPUTMODE);
            let nul = info.szDescription.iter().position(|&u| u == 0).unwrap_or(info.szDescription.len());
            assert_eq!(String::from_utf16_lossy(&info.szDescription[..nul]), PROFILE_NAME);

            // S8: Wrong IID rejected; cap at 16 sinks enforced.
            let src: ITfSource = btn.to_interface();
            let dummy = ComObject::new(ReentrantSink {
                btn: RefCell::new(None),
                cookie: Cell::new(0),
                calls: Cell::new(0),
                got_icon: Cell::new(false),
                unadvised_ok: Cell::new(false),
            });
            let unk: IUnknown = dummy.to_interface::<ITfLangBarItemSink>().cast().unwrap();
            // SAFETY: live COM interface.
            assert!(unsafe { src.AdviseSink(&IUnknown::IID, &unk) }.is_err(), "wrong IID rejected");
            let mut cookies = Vec::new();
            for _ in 0..MAX_SINKS {
                // SAFETY: live COM interface.
                let c = unsafe { src.AdviseSink(&ITfLangBarItemSink::IID, &unk) }.expect("sink within cap");
                assert!(c != 0 && c != TF_INVALID_COOKIE);
                cookies.push(c);
            }
            // 17th sink refused.
            // SAFETY: live COM interface.
            assert!(unsafe { src.AdviseSink(&ITfLangBarItemSink::IID, &unk) }.is_err(), "17th sink exceeds MAX_SINKS");

            // S6 / S9: After detach, every COM callback rejects/hides safely and drop restores OBJECTS.
            btn.detach();
            // SAFETY: live COM interfaces on detached object.
            unsafe {
                assert!(item.GetInfo(&mut info).is_err());
                assert_eq!(item.GetStatus().unwrap(), TF_LBI_STATUS_HIDDEN);
                assert!(item.GetTooltipString().is_err());
                let button: ITfLangBarItemButton = btn.to_interface();
                assert!(button.GetIcon().is_err());
                assert!(button.GetText().is_err());
                assert!(button.OnClick(TF_LBI_CLK_RIGHT, POINT::default(), std::ptr::null()).is_err());
                assert!(button.OnMenuSelect(MenuCmd::OpenSettings.id()).is_err());
                assert!(src.AdviseSink(&ITfLangBarItemSink::IID, &unk).is_err());
            }
            drop(src);
            drop(item);
            drop(btn);
            assert_eq!(crate::dll::OBJECTS.load(Ordering::Acquire), obj_before, "dll::OBJECTS restored cleanly");
        }

        /// WIN-W12 S9 / §1.2: `build_hmenu_from_entries` populates an `HMENU` matching `build_menu_spec`
        /// (count, separators, checked/grayed states, IDs, UTF-16 labels) and leaks zero USER handles over 200 cycles.
        #[test]
        fn build_hmenu_from_entries_matches_menu_spec_and_leaks_zero_user_objects() {
            let _gdi = crate::GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let cfg = ClientConfig {
                config_gen: 1,
                key_scheme: 1,
                layout: 1,
                punct_layout: 0,
                half_punct_mask: 0,
                english: true,
                shift_toggle: false,
                shift_side: 0,
                cjk_spacing: false,
                prediction: false,
                browser_first_syllable: false,
                abbreviation: true,
                candidate_vertical: true,
                profile_mode: 0,
                diag_log: false,
                rerank_levels_mask: 0,
                learning_status_flags: LEARNING_STATUS_UNAVAILABLE,
                demote_sensitive: true,
                rerank: true,
                loaded_packs_mask: 0x1F,
                app_chat_state: APP_CHAT_CHAT,
                update_avail: (2, 1, 0),
            };
            let entries = build_menu_spec(
                &cfg,
                MenuInputs {
                    learning_pause: LearningPause::SecureInput,
                    may_menu_action: true,
                    release_ids: true,
                    timing: false,
                    app_version: (1, 0, 0),
                },
            );

            let menu = build_hmenu_from_entries(&entries).expect("build_hmenu_from_entries");
            // SAFETY: live `HMENU` owned by `menu`.
            let count = unsafe { GetMenuItemCount(Some(menu.0)) };
            assert_eq!(count, entries.len() as i32);

            for (idx, entry) in entries.iter().enumerate() {
                let mut buf = [0u16; 128];
                let mut mii = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_STRING,
                    dwTypeData: PWSTR(buf.as_mut_ptr()),
                    cch: buf.len() as u32,
                    ..Default::default()
                };
                // SAFETY: `menu.0` is live, `mii.cbSize` is set, and `buf` is valid for `cch` WCHARs.
                unsafe { GetMenuItemInfoW(menu.0, idx as u32, true, &mut mii) }.expect("GetMenuItemInfoW");
                match entry {
                    MenuEntry::Separator => {
                        assert_ne!(mii.fType.0 & MFT_SEPARATOR.0, 0, "idx {idx} must be separator");
                    }
                    MenuEntry::Item { id, label, checked, enabled } => {
                        assert_eq!(mii.fType.0 & MFT_SEPARATOR.0, 0, "idx {idx} must not be separator");
                        assert_eq!(mii.wID, *id, "idx {idx} wID");
                        assert_eq!((mii.fState.0 & MFS_CHECKED.0) != 0, *checked, "idx {idx} checked");
                        assert_eq!((mii.fState.0 & MFS_GRAYED.0) != 0, !*enabled, "idx {idx} grayed");
                        let n = (mii.cch as usize).min(buf.len());
                        assert_eq!(String::from_utf16_lossy(&buf[..n]), *label, "idx {idx} label");
                    }
                }
            }
            drop(menu);

            // SAFETY: current process pseudo-handle.
            let before = unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) };
            for _ in 0..200 {
                let m = build_hmenu_from_entries(&entries).expect("build_hmenu_from_entries loop");
                drop(m);
            }
            // SAFETY: current process pseudo-handle.
            let after = unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) };
            assert_eq!(after, before, "200 build/destroy popup menu cycles must leak 0 USER objects");
        }

        /// WIN-W12 S8 / §1.2: re-entrant `OnClick(TF_LBI_CLK_RIGHT)` returns `Ok(())` immediately while `menu_open` is set.
        #[test]
        fn right_click_reentrancy_guard_returns_without_nesting() {
            let btn = ComObject::new(LangBarButton::new_standalone_for_test(false, true));
            btn.menu_open.set(true);
            let iface: ITfLangBarItemButton = btn.to_interface();
            // SAFETY: live COM interface; `menu_open` is set so no modal menu is entered.
            unsafe { iface.OnClick(TF_LBI_CLK_RIGHT, POINT::default(), std::ptr::null()) }.expect("re-entrant OnClick returns Ok");
            assert!(btn.menu_open.get(), "early re-entrant exit must not clear outer menu_open");
            btn.menu_open.set(false);
            btn.detach();
        }
    }
}

#[cfg(windows)]
pub(crate) use win_impl::attempted;
#[cfg(windows)]
pub use win_impl::{notify_theme_changed_on_thread, process_may_register_langbar, system_uses_light_theme, LangBarButton};

#[cfg(test)]
mod tests {
    use super::*;

    fn default_inputs() -> MenuInputs {
        MenuInputs {
            learning_pause: LearningPause::None,
            may_menu_action: true,
            release_ids: true,
            timing: false,
            app_version: (1, 0, 0),
        }
    }

    fn base_cfg() -> ClientConfig {
        ClientConfig {
            config_gen: 1,
            key_scheme: 1,
            layout: 0,
            punct_layout: 0,
            half_punct_mask: 0,
            english: true,
            shift_toggle: false,
            shift_side: 0,
            cjk_spacing: false,
            prediction: true,
            browser_first_syllable: false,
            abbreviation: false,
            candidate_vertical: true,
            profile_mode: 0,
            diag_log: true,
            rerank_levels_mask: 0b111,
            learning_status_flags: 0,
            demote_sensitive: true,
            rerank: true,
            loaded_packs_mask: 0,
            app_chat_state: APP_CHAT_FORMAL,
            update_avail: (0, 0, 0),
        }
    }

    #[test]
    fn may_register_langbar_enforces_s6_gate() {
        assert!(may_register_langbar(1, false, 0x2000, true));
        assert!(may_register_langbar(2, false, 0x3000, true));
        assert!(may_register_langbar(1, false, 0x1000, true));
        assert!(!may_register_langbar(0, false, 0x2000, true), "session 0 refused");
        assert!(!may_register_langbar(1, true, 0x2000, true), "service account refused");
        assert!(!may_register_langbar(1, false, SYSTEM_RID, true), "SYSTEM_RID refused");
        assert!(!may_register_langbar(1, false, 0x5000, true), "above SYSTEM_RID refused");
        assert!(!may_register_langbar(1, false, 0x2000, false), "!may_connect refused");
    }

    #[test]
    fn menu_cmd_from_id_is_strictly_closed_and_ignores_headers_separators_unknown() {
        for (id, expected) in [
            (101, MenuCmd::LayoutStandard),
            (102, MenuCmd::LayoutEten),
            (103, MenuCmd::ToggleDemoteSensitive),
            (104, MenuCmd::TogglePrediction),
            (105, MenuCmd::ToggleAbbreviation),
            (106, MenuCmd::ToggleEnglish),
            (107, MenuCmd::ToggleRerank),
            (108, MenuCmd::ToggleThisAppChat),
            (109, MenuCmd::OpenUpdatePage),
            (110, MenuCmd::OpenSettings),
            (111, MenuCmd::OpenClearLearning),
        ] {
            assert_eq!(MenuCmd::from_id(id), Some(expected));
            assert_eq!(expected.id(), id);
        }
        for ignored in [0u32, 1, 100, 112, 201, 202, 203, 210, 214, u32::MAX] {
            assert_eq!(MenuCmd::from_id(ignored), None, "id {ignored} must be ignored");
        }
    }

    #[test]
    fn menu_spec_full_14_items_order_labels_packs_and_rules() {
        let mut cfg = base_cfg();
        cfg.loaded_packs_mask = 0x1F; // all 5 packs loaded
        cfg.app_chat_state = APP_CHAT_CHAT;
        cfg.update_avail = (1, 2, 3);
        cfg.learning_status_flags = LEARNING_STATUS_UNAVAILABLE;

        let mut inp = default_inputs();
        inp.learning_pause = LearningPause::SecureInput;

        let entries = build_menu_spec(&cfg, inp);
        let labels: Vec<&str> = entries
            .iter()
            .map(|e| match e {
                MenuEntry::Separator => "---",
                MenuEntry::Item { label, .. } => label.as_str(),
            })
            .collect();

        assert_eq!(
            labels,
            vec![
                "學習已暫停（安全輸入）",
                "標準鍵盤",
                "倚天鍵盤",
                "避免把敏感字詞排在前面",
                "即時預測",
                "可省略韻母",
                "中英混打（實驗）",
                "語意校正",
                "---",
                "已開啟的詞包",
                "動漫與遊戲詞",
                "經典台詞",
                "資訊與 AI 詞",
                "美妝與保養詞",
                "迷因與實況用語",
                "---",
                "這個 App 用聊天設定",
                "有新版本 1.2.3，按此更新…",
                "善解輸入法設定…",
                "清除選字記憶…",
                "選字記憶無法存檔",
            ]
        );
    }

    #[test]
    fn menu_spec_item14_shows_for_both_unavailable_0x01_and_cannot_save_0x02_and_hides_for_0x00() {
        let inp = default_inputs();
        for (flags, want_shown) in [
            (0x00u8, false),
            (LEARNING_STATUS_UNAVAILABLE, true),
            (LEARNING_STATUS_CANNOT_SAVE, true),
            (LEARNING_STATUS_UNAVAILABLE | LEARNING_STATUS_CANNOT_SAVE, true),
        ] {
            let mut cfg = base_cfg();
            cfg.learning_status_flags = flags;
            let entries = build_menu_spec(&cfg, inp);
            let has_item14 = entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item { label, enabled: false, checked: false, .. } if label == "選字記憶無法存檔"));
            assert_eq!(has_item14, want_shown, "learning_status_flags={flags:#04x}");
        }
    }

    #[test]
    fn menu_spec_graying_and_hiding_rules_match_contract() {
        let inp = default_inputs();

        // Item 6 grayed when !prediction (checkmark preserved); Item 7 grayed when ETen; Item 8 grayed when !demote || rerank_levels_mask == 0.
        let mut cfg = base_cfg();
        cfg.prediction = false;
        cfg.abbreviation = true;
        cfg.layout = 1;
        cfg.english = true;
        cfg.demote_sensitive = true;
        cfg.rerank = true;
        cfg.rerank_levels_mask = 0;
        let entries = build_menu_spec(&cfg, inp);
        let find = |name: &str| {
            entries.iter().find_map(|e| match e {
                MenuEntry::Item { label, checked, enabled, .. } if label == name => Some((*checked, *enabled)),
                _ => None,
            })
        };
        assert_eq!(find("標準鍵盤"), Some((false, true)));
        assert_eq!(find("倚天鍵盤"), Some((true, true)));
        assert_eq!(find("可省略韻母"), Some((true, false)), "abbreviation preserves checkmark while grayed");
        assert_eq!(find("中英混打（實驗）"), Some((true, false)), "english preserves checkmark while grayed in ETen");
        assert_eq!(find("語意校正"), Some((true, false)), "rerank grayed when rerank_levels_mask == 0");

        // Item 8 also grayed when !demote_sensitive even if rerank_levels_mask != 0.
        cfg.demote_sensitive = false;
        cfg.rerank_levels_mask = 0b111;
        let entries2 = build_menu_spec(&cfg, inp);
        assert!(entries2.iter().any(|e| matches!(e, MenuEntry::Item { label, checked: true, enabled: false, .. } if label == "語意校正")));

        // Item 10 hidden when app_chat_state == 0; grayed and follows forced mode when profile_mode != 0.
        let mut c0 = base_cfg();
        c0.app_chat_state = APP_CHAT_HIDDEN;
        assert!(!build_menu_spec(&c0, inp).iter().any(|e| matches!(e, MenuEntry::Item { label, .. } if label == "這個 App 用聊天設定")));

        let mut c_forced_chat = base_cfg();
        c_forced_chat.app_chat_state = APP_CHAT_FORMAL;
        c_forced_chat.profile_mode = 1;
        assert!(build_menu_spec(&c_forced_chat, inp).iter().any(|e| matches!(e, MenuEntry::Item { label, checked: true, enabled: false, .. } if label == "這個 App 用聊天設定")));

        let mut c_forced_formal = base_cfg();
        c_forced_formal.app_chat_state = APP_CHAT_CHAT;
        c_forced_formal.profile_mode = 2;
        assert!(build_menu_spec(&c_forced_formal, inp).iter().any(|e| matches!(e, MenuEntry::Item { label, checked: false, enabled: false, .. } if label == "這個 App 用聊天設定")));

        // S2: when may_menu_action == false (AppContainer / Low / Restricted), ALL toggle and launch items are disabled.
        let mut ac_inp = default_inputs();
        ac_inp.may_menu_action = false;
        let mut c_ac = base_cfg();
        c_ac.update_avail = (2, 0, 0);
        let ac_entries = build_menu_spec(&c_ac, ac_inp);
        for e in &ac_entries {
            if let MenuEntry::Item { enabled, .. } = e {
                assert!(!enabled, "every menu item must be disabled when !may_menu_action");
            }
        }

        // S5: Item 11 hidden on dev (`!release_ids`), `timing`, or `update_avail <= app_version`.
        let mut c_upd = base_cfg();
        c_upd.update_avail = (2, 0, 0);
        let mut dev_inp = default_inputs();
        dev_inp.release_ids = false;
        assert!(!build_menu_spec(&c_upd, dev_inp).iter().any(|e| matches!(e, MenuEntry::Item { label, .. } if label.starts_with("有新版本"))));
        let mut tim_inp = default_inputs();
        tim_inp.timing = true;
        assert!(!build_menu_spec(&c_upd, tim_inp).iter().any(|e| matches!(e, MenuEntry::Item { label, .. } if label.starts_with("有新版本"))));
        c_upd.update_avail = (1, 0, 0);
        assert!(!build_menu_spec(&c_upd, default_inputs()).iter().any(|e| matches!(e, MenuEntry::Item { label, .. } if label.starts_with("有新版本"))));
    }

    #[test]
    fn alloc_cookie_skips_zero_invalid_and_in_use() {
        let mut next = INVALID_COOKIE;
        let c1 = alloc_cookie(&mut next, |_| false).unwrap();
        assert_eq!(c1, 1);
        let c2 = alloc_cookie(&mut next, |c| c == 2).unwrap();
        assert_eq!(c2, 3);
    }

    #[test]
    fn clamp_menu_point_clamps_into_work_area_and_handles_degenerate_rect() {
        assert_eq!(clamp_menu_point(500, 300, 0, 0, 1920, 1032), (500, 300));
        assert_eq!(clamp_menu_point(-20, -10, 0, 0, 1920, 1032), (0, 0));
        assert_eq!(clamp_menu_point(2500, 1080, 0, 0, 1920, 1032), (1920, 1032));
        // Secondary monitor with negative coordinates.
        assert_eq!(clamp_menu_point(-2000, 1200, -1920, 0, 0, 1040), (-1920, 1040));
        // Degenerate rect never panics.
        assert_eq!(clamp_menu_point(10, 20, 100, 100, 50, 50), (10, 20));
    }
}
