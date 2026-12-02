//! Shared fail-closed privacy gate for the Windows TSF text service (WIN-W4 / WIN-W5 §1.1, F3, F8).
//!
//! Pure classification rules, HRESULT classification helpers, the 9-class Edit/RichEdit allowlist
//! (with its 8-class RichEdit subset), and the 10-entry password-manager list build and test on every
//! platform. On Windows, compile-time assertions bind all ten sensitive `InputScope` numeric values,
//! historical guard codes (`47` `IS_HANJA`, `52` `IS_SEARCH_INCREMENTAL`), HRESULT constants, and
//! `ES_PASSWORD` directly to `windows::Win32::*` so SDK constant drift is impossible.
//!
//! R2: no process name, window class, or document text is ever logged or transmitted to the resident host.

/// Unified upper bound on `ITfInputScope::GetInputScopes` count: counts above 256 fail closed.
pub const MAX_INPUT_SCOPES: usize = 256;

/// Windows SDK `InputScope` integer values (`InputScope.h` / `windows::Win32::UI::TextServices::IS_*`).
/// Verified at compile time against the Windows SDK constants on `#[cfg(windows)]`.
///
/// Five `PASSWORD_OR_PIN` codes (`allow_learning = false, suppress_cand = true`):
pub const IS_PASSWORD_CODE: i32 = 31;
pub const IS_NUMERIC_PASSWORD_CODE: i32 = 63;
pub const IS_NUMERIC_PIN_CODE: i32 = 64;
pub const IS_ALPHANUMERIC_PIN_CODE: i32 = 65;
pub const IS_ALPHANUMERIC_PIN_SET_CODE: i32 = 66;

/// Five `PRIVATE_ONLY` codes (`allow_learning = false, suppress_cand = false`):
pub const IS_EMAIL_USERNAME_CODE: i32 = 4;
pub const IS_EMAIL_SMTPEMAILADDRESS_CODE: i32 = 5;
pub const IS_LOGINNAME_CODE: i32 = 6;
pub const IS_EMAILNAME_OR_ADDRESS_CODE: i32 = 60;
pub const IS_PRIVATE_CODE: i32 = 61;

/// `S_OK` (`0x0000_0000`), returned by `windows_core::Error::empty().code()` when COM
/// returns `S_FALSE` with a null out-interface pointer (absent app property).
pub const HRESULT_S_OK: i32 = 0x0000_0000;
/// `E_NOTIMPL` (`0x8000_4001`), treated as absent/unsupported property.
pub const HRESULT_E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
/// `E_FAIL` (`0x8000_4005`), returned by Win32 RichEdit (`RichEditD2DPT`, e.g., Win11 MSIX
/// Notepad) from `ITfReadOnlyProperty::GetValue(&GUID_PROP_INPUTSCOPE)` when no `InputScope`
/// is registered; only allowed on verified non-password RichEdit windows (`allow_e_fail == true`).
pub const HRESULT_E_FAIL: i32 = 0x8000_4005u32 as i32;

/// Win32 `ES_PASSWORD` window style bit (`0x0020`), valid on Edit / RichEdit controls.
pub const ES_PASSWORD_STYLE: u32 = 0x0020;

/// Buffer length (in UTF-16 code units, including NUL) passed to `GetClassNameW`.
/// Any return length `>= CLASS_NAME_BUF_LEN - 1` is treated as truncated and rejected.
pub const CLASS_NAME_BUF_LEN: usize = 64;

/// Win32 RichEdit class names (lowercase ASCII) whose initial `GetValue(&GUID_PROP_INPUTSCOPE)`
/// `E_FAIL` may be treated as absent `InputScope` when `GWL_STYLE != 0` and `ES_PASSWORD` is
/// clear (Narrowed Option 2; strict subset of `EDIT_PASSWORD_CLASSES`, excluding `"edit"`).
pub const RICHEDIT_CLASSES: [&str; 8] = [
    "richedit",
    "richedit20a",
    "richedit20w",
    "richedit50a",
    "richedit50w",
    "richedit60w",
    "richeditd2d",
    "richeditd2dpt",
];

/// Win32 Edit / RichEdit class names (lowercase ASCII) whose `GWL_STYLE` carries `ES_PASSWORD`.
pub const EDIT_PASSWORD_CLASSES: [&str; 9] = [
    "edit",
    "richedit",
    "richedit20a",
    "richedit20w",
    "richedit50a",
    "richedit50w",
    "richedit60w",
    "richeditd2d",
    "richeditd2dpt",
];

/// Unified 10 password-manager executable basenames (lowercase ASCII, shared by WIN-W4 and WIN-W5).
/// Never bypassed by `AppProfiles`.
pub const PASSWORD_MANAGERS: [&str; 10] = [
    "1password.exe",
    "bitwarden.exe",
    "keepassxc.exe",
    "keepass.exe",
    "enpass.exe",
    "dashlane.exe",
    "lastpass.exe",
    "protonpass.exe",
    "roboform.exe",
    "nordpass.exe",
];

/// Compile-time SDK equality assertions on Windows (never confuse `47` `IS_HANJA` or `52` `IS_SEARCH_INCREMENTAL`).
#[cfg(windows)]
const _: () = {
    use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, S_OK};
    use windows::Win32::UI::TextServices::{
        IS_ALPHANUMERIC_PIN, IS_ALPHANUMERIC_PIN_SET, IS_EMAILNAME_OR_ADDRESS,
        IS_EMAIL_SMTPEMAILADDRESS, IS_EMAIL_USERNAME, IS_HANJA, IS_LOGINNAME,
        IS_NUMERIC_PASSWORD, IS_NUMERIC_PIN, IS_PASSWORD, IS_PRIVATE, IS_SEARCH_INCREMENTAL,
    };
    use windows::Win32::UI::WindowsAndMessaging::ES_PASSWORD;

    assert!(IS_EMAIL_USERNAME.0 == IS_EMAIL_USERNAME_CODE);
    assert!(IS_EMAIL_SMTPEMAILADDRESS.0 == IS_EMAIL_SMTPEMAILADDRESS_CODE);
    assert!(IS_LOGINNAME.0 == IS_LOGINNAME_CODE);
    assert!(IS_PASSWORD.0 == IS_PASSWORD_CODE);
    assert!(IS_EMAILNAME_OR_ADDRESS.0 == IS_EMAILNAME_OR_ADDRESS_CODE);
    assert!(IS_PRIVATE.0 == IS_PRIVATE_CODE);
    assert!(IS_NUMERIC_PASSWORD.0 == IS_NUMERIC_PASSWORD_CODE);
    assert!(IS_NUMERIC_PIN.0 == IS_NUMERIC_PIN_CODE);
    assert!(IS_ALPHANUMERIC_PIN.0 == IS_ALPHANUMERIC_PIN_CODE);
    assert!(IS_ALPHANUMERIC_PIN_SET.0 == IS_ALPHANUMERIC_PIN_SET_CODE);
    assert!(IS_HANJA.0 == 47);
    assert!(IS_SEARCH_INCREMENTAL.0 == 52);
    assert!(S_OK.0 == HRESULT_S_OK);
    assert!(E_NOTIMPL.0 == HRESULT_E_NOTIMPL);
    assert!(E_FAIL.0 == HRESULT_E_FAIL);
    assert!((ES_PASSWORD as u32) == ES_PASSWORD_STYLE);
};

/// Classification of the active TSF view window (`GetClassNameW` + `GWL_STYLE`) for privacy gating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HwndEditKind {
    /// Confirmed Win32 `Edit` or `RichEdit` control with `ES_PASSWORD` set -> block immediately.
    Password,
    /// Confirmed Win32 `RichEdit` control (one of `RICHEDIT_CLASSES`) with a valid non-zero
    /// `GWL_STYLE` (`style != 0`) and `ES_PASSWORD` clear -> initial `GetValue` `E_FAIL` may be
    /// treated as absent `InputScope`.
    RichEditNonPassword,
    /// Any other window class, plain Win32 `Edit` without `ES_PASSWORD`, failed/truncated
    /// `GetClassNameW`, failed `GetWindowLongW` (`style == 0`), or unavailable `HWND` ->
    /// fail-closed on `GetValue` `E_FAIL`.
    Other,
}

/// Outcome of sampling privacy signals on the current TSF context/range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeVerdict {
    /// Whether this field allows learning, left-context reads, and `CjkSpacing` (`false` on all 10
    /// sensitive `InputScope` values, `ES_PASSWORD`, or any sampling error / `n > MAX_INPUT_SCOPES`).
    pub allow_learning: bool,
    /// Whether the candidate window must be suppressed (`true` on the 5 password/PIN codes or
    /// `ES_PASSWORD`; `false` on `PRIVATE_ONLY` and `FAIL_CLOSED`).
    pub suppress_cand: bool,
    /// Whether sampling failed closed (unexpected COM error, invalid `VARIANT`, missing selection,
    /// or `n > MAX_INPUT_SCOPES`), distinguishing errors from explicit `PRIVATE_ONLY` scopes.
    pub fail_closed: bool,
}

impl ScopeVerdict {
    pub const NORMAL: Self = Self { allow_learning: true, suppress_cand: false, fail_closed: false };
    pub const PRIVATE_ONLY: Self = Self { allow_learning: false, suppress_cand: false, fail_closed: false };
    pub const PASSWORD_OR_PIN: Self = Self { allow_learning: false, suppress_cand: true, fail_closed: false };
    /// Sampling failure, invalid `VARIANT`, or `n > MAX_INPUT_SCOPES`: fail-closed on learning, left-context,
    /// `CjkSpacing`, and non-essential hint popups (`modehint` / English break hint).
    pub const FAIL_CLOSED: Self = Self { allow_learning: false, suppress_cand: false, fail_closed: true };

    /// Returns `true` when `CjkSpacing` must be suppressed and `LastCharKind` reset to `Unknown`
    /// (`PASSWORD_OR_PIN`, `PRIVATE_ONLY`, `ES_PASSWORD`, and `FAIL_CLOSED`).
    pub const fn blocks_cjk_spacing(self) -> bool {
        !self.allow_learning
    }

    /// Returns `true` when hint popups (`modehint`, `"空白：英文斷開"`) must be suppressed
    /// (`PASSWORD_OR_PIN`, `ES_PASSWORD`, and `FAIL_CLOSED`; allows `NORMAL` and `PRIVATE_ONLY`).
    pub const fn blocks_hint(self) -> bool {
        self.suppress_cand || self.fail_closed
    }
}

/// Single source of truth for classifying a slice of `InputScope` integer codes (checked against `MAX_INPUT_SCOPES`).
pub fn classify_scopes(scopes: &[i32]) -> ScopeVerdict {
    if scopes.len() > MAX_INPUT_SCOPES {
        return ScopeVerdict::FAIL_CLOSED;
    }
    let mut allow_learning = true;
    let mut suppress_cand = false;
    for &code in scopes {
        match code {
            IS_PASSWORD_CODE
            | IS_NUMERIC_PASSWORD_CODE
            | IS_NUMERIC_PIN_CODE
            | IS_ALPHANUMERIC_PIN_CODE
            | IS_ALPHANUMERIC_PIN_SET_CODE => {
                allow_learning = false;
                suppress_cand = true;
            }
            IS_EMAIL_USERNAME_CODE
            | IS_EMAIL_SMTPEMAILADDRESS_CODE
            | IS_LOGINNAME_CODE
            | IS_EMAILNAME_OR_ADDRESS_CODE
            | IS_PRIVATE_CODE => {
                allow_learning = false;
            }
            _ => {}
        }
    }
    ScopeVerdict { allow_learning, suppress_cand, fail_closed: false }
}

/// Returns `true` if `code` is one of the ten sensitive Win32 `InputScope` values.
pub fn is_sensitive_input_scope(code: i32) -> bool {
    !classify_scopes(&[code]).allow_learning
}

/// Evaluates the result of `GetInputScopes` fail-closed:
/// - `Err(())` -> `true` (blocked)
/// - `slice.len() > MAX_INPUT_SCOPES` (256) -> `true` (blocked)
/// - any element in the 10 sensitive `InputScope` codes -> `true` (blocked)
pub fn scopes_blocked(result: Result<&[i32], ()>) -> bool {
    match result {
        Err(()) => true,
        Ok(scopes) => !classify_scopes(scopes).allow_learning,
    }
}

/// Classifies an `Err` HRESULT returned by `ITfContext::GetAppProperty(&GUID_PROP_INPUTSCOPE)`.
///
/// - `S_OK` (`0`, produced by `windows_core::Error::empty()` when COM returns `S_FALSE` with a `NULL` out-pointer)
///   or `E_NOTIMPL` (`0x80004001`): app does not expose `GUID_PROP_INPUTSCOPE` -> treat InputScope as absent
///   (`ScopeVerdict::NORMAL`; still protected by `TF_TMAE_SECUREMODE`, process image gate, host token gate, and `ES_PASSWORD`).
/// - Any other HRESULT (`E_FAIL`, `TF_E_DISCONNECTED`, `TF_E_NOLOCK`, `E_OUTOFMEMORY`, etc.) -> `ScopeVerdict::FAIL_CLOSED`.
pub fn classify_get_app_property_err(hresult: i32) -> ScopeVerdict {
    if matches!(hresult, HRESULT_S_OK | HRESULT_E_NOTIMPL) {
        ScopeVerdict::NORMAL
    } else {
        ScopeVerdict::FAIL_CLOSED
    }
}

/// Boolean view of `classify_get_app_property_err` for left-context sensitivity gating (`true` = fail-closed).
pub fn get_app_property_err_is_sensitive(hr: i32) -> bool {
    !classify_get_app_property_err(hr).allow_learning
}

/// Classifies an `Err` HRESULT returned by the initial `ITfReadOnlyProperty::GetValue(ec, range)`.
///
/// - `E_NOTIMPL` (`0x80004001`): property value unsupported -> `ScopeVerdict::NORMAL`.
/// - `E_FAIL` (`0x80004005`) ONLY when `allow_e_fail` is `true` (active view HWND classified as
///   `HwndEditKind::RichEditNonPassword`, e.g., Win11 MSIX Notepad `RichEditD2DPT`) -> `ScopeVerdict::NORMAL`.
/// - Any other HRESULT (including `E_FAIL` when `allow_e_fail == false`, `S_OK`, `S_FALSE`, `TF_E_*`,
///   `E_OUTOFMEMORY`, `E_INVALIDARG`, `E_ACCESSDENIED`) -> `ScopeVerdict::FAIL_CLOSED`.
pub fn classify_get_value_err(hresult: i32, allow_e_fail: bool) -> ScopeVerdict {
    match hresult {
        HRESULT_E_NOTIMPL => ScopeVerdict::NORMAL,
        HRESULT_E_FAIL if allow_e_fail => ScopeVerdict::NORMAL,
        _ => ScopeVerdict::FAIL_CLOSED,
    }
}

/// Boolean view of `classify_get_value_err` for left-context sensitivity gating (`true` = fail-closed).
pub fn get_value_err_is_sensitive(hresult: i32, allow_e_fail: bool) -> bool {
    !classify_get_value_err(hresult, allow_e_fail).allow_learning
}

/// Returns `true` if `lower_exe` matches the unified 10-entry Windows password manager blocklist.
pub fn is_password_manager(lower_exe: &str) -> bool {
    PASSWORD_MANAGERS.contains(&lower_exe)
}

/// Fail-closed process-level privacy check: unknown/empty executable basename OR password manager -> blocked (`true`).
pub fn is_app_blocked(lower_exe: Option<&str>) -> bool {
    match lower_exe {
        None | Some("") => true,
        Some(exe) => is_password_manager(exe),
    }
}

/// Evaluates whether a process image path allows learning.
/// Returns `false` (fail-closed) if the image path is unavailable/empty/trailing-slash or matches `PASSWORD_MANAGERS`.
pub fn process_allows_learning(image_path: Option<&[u16]>) -> bool {
    let Some(path) = image_path.filter(|p| !p.is_empty()) else {
        return false;
    };
    let start = path
        .iter()
        .rposition(|&c| c == u16::from(b'\\') || c == u16::from(b'/'))
        .map_or(0, |i| i + 1);
    let base = &path[start..];
    if base.is_empty() {
        return false;
    }
    let mut lower = String::with_capacity(base.len());
    for &u in base {
        if u > 0x7F {
            // Non-ASCII basename cannot match any ASCII password-manager executable name.
            return true;
        }
        lower.push((u as u8 as char).to_ascii_lowercase());
    }
    !is_app_blocked(Some(&lower))
}

/// Queries the current host process's Win32 image path once (cached in `Me`) and returns whether learning is allowed.
/// Unavailable image path fails closed (`false`). The path is never logged or transmitted.
#[cfg(windows)]
pub fn query_current_process_allows_learning() -> bool {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    };

    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: pseudo handle of current process; `buf` holds `len` UTF-16 code units.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            GetCurrentProcess(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok();
    if !ok || len == 0 || len as usize > buf.len() {
        return false;
    }
    process_allows_learning(Some(&buf[..len as usize]))
}

fn matches_ascii_ci(class_name: &[u16], expected: &str) -> bool {
    class_name.len() == expected.len()
        && class_name
            .iter()
            .zip(expected.bytes())
            .all(|(&u, b)| u <= 0x7F && (u as u8).to_ascii_lowercase() == b)
}

/// Returns `true` if a UTF-16 Win32 window class name matches one of the 8 RichEdit
/// control classes (ASCII case-insensitive, exact match).
pub fn is_richedit_class_utf16(class_name: &[u16]) -> bool {
    if class_name.is_empty() || class_name.len() >= CLASS_NAME_BUF_LEN - 1 {
        return false;
    }
    RICHEDIT_CLASSES
        .iter()
        .any(|&expected| matches_ascii_ci(class_name, expected))
}

/// Returns `true` if a UTF-16 Win32 window class name matches one of the 9 Edit/RichEdit
/// control classes (ASCII case-insensitive, exact match, rejecting truncated `len >= 63`).
pub fn is_edit_class_utf16(class_name: &[u16]) -> bool {
    if class_name.is_empty() || class_name.len() >= CLASS_NAME_BUF_LEN - 1 {
        return false;
    }
    EDIT_PASSWORD_CLASSES
        .iter()
        .any(|&expected| matches_ascii_ci(class_name, expected))
}

/// Alias for `is_edit_class_utf16` used by WIN-W4 tests/callers.
pub fn is_edit_password_class(class_name: &[u16]) -> bool {
    is_edit_class_utf16(class_name)
}

/// Validates a `GetClassNameW` return count `n` against `buf`, rejecting undersized buffers
/// (`buf.len() < 2`), failed queries (`n <= 0`), and any potentially truncated result
/// (`n >= buf.len() - 1`).
pub fn class_name_from_buf(buf: &[u16], n: i32) -> Option<&[u16]> {
    if buf.len() < 2 || n <= 0 || (n as usize) >= buf.len() - 1 {
        return None;
    }
    Some(&buf[..n as usize])
}

/// Validates a `GetClassNameW` return count `n` against `buf` (rejecting `n <= 0` and any
/// potentially truncated result where `n >= buf.len() - 1`) and tests whether the populated
/// prefix matches one of the 9 Edit/RichEdit classes.
pub fn class_buf_is_edit(buf: &[u16], n: i32) -> bool {
    class_name_from_buf(buf, n).is_some_and(is_edit_class_utf16)
}

/// Pure classifier for a Win32 window class name and `GWL_STYLE`:
/// - Any of the 8 `RICHEDIT_CLASSES`:
///   - `ES_PASSWORD` set -> `HwndEditKind::Password`
///   - `style != 0` and `ES_PASSWORD` clear -> `HwndEditKind::RichEditNonPassword`
///   - `style == 0` (`GetWindowLongW` error sentinel / no styles) -> `HwndEditKind::Other`
/// - Plain Win32 `"edit"`:
///   - `ES_PASSWORD` set -> `HwndEditKind::Password`
///   - otherwise -> `HwndEditKind::Other` (never relaxes `GetValue` `E_FAIL`)
/// - Any other class, empty, non-ASCII, or truncated (`len >= CLASS_NAME_BUF_LEN - 1`) -> `HwndEditKind::Other`.
pub fn classify_edit_kind(class_name: &[u16], style: u32) -> HwndEditKind {
    if is_richedit_class_utf16(class_name) {
        if (style & ES_PASSWORD_STYLE) != 0 {
            HwndEditKind::Password
        } else if style != 0 {
            HwndEditKind::RichEditNonPassword
        } else {
            HwndEditKind::Other
        }
    } else if class_name.len() < CLASS_NAME_BUF_LEN - 1 && matches_ascii_ci(class_name, "edit") {
        if (style & ES_PASSWORD_STYLE) != 0 {
            HwndEditKind::Password
        } else {
            HwndEditKind::Other
        }
    } else {
        HwndEditKind::Other
    }
}

/// Classifies a Win32 `HWND` via read-only `GetClassNameW` and `GetWindowLongW(GWL_STYLE)`.
/// NEVER calls `SendMessage`.
#[cfg(windows)]
pub fn classify_hwnd_edit(hwnd: windows::Win32::Foundation::HWND) -> HwndEditKind {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowLongW, GWL_STYLE};

    if hwnd.0.is_null() {
        return HwndEditKind::Other;
    }
    let mut cls = [0u16; CLASS_NAME_BUF_LEN];
    // SAFETY: plain read-only window query on a buffer of 64 UTF-16 units; never sends messages.
    let n = unsafe { GetClassNameW(hwnd, &mut cls) };
    let Some(name) = class_name_from_buf(&cls, n) else {
        return HwndEditKind::Other;
    };
    if !is_edit_class_utf16(name) {
        return HwndEditKind::Other;
    }
    // SAFETY: plain read-only style query; never sends messages.
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    classify_edit_kind(name, style)
}

/// Classifies the active TSF view's `HWND` (`ctx.GetActiveView()?.GetWnd()`) once for privacy
/// gating. Any failure to obtain the view or `HWND` returns `HwndEditKind::Other` (fail-closed:
/// never relaxes `GetValue` `E_FAIL`).
///
/// # Safety
/// `ctx` must be a live `ITfContext`.
#[cfg(windows)]
pub unsafe fn classify_context_edit(
    ctx: &windows::Win32::UI::TextServices::ITfContext,
) -> HwndEditKind {
    // SAFETY: caller contract; read-only TSF COM queries (zero `SendMessage`).
    match unsafe { ctx.GetActiveView().and_then(|v| v.GetWnd()) } {
        Ok(hwnd) => classify_hwnd_edit(hwnd),
        Err(_) => HwndEditKind::Other,
    }
}

/// Checks whether `hwnd` is one of the 9 Win32 Edit/RichEdit controls with `ES_PASSWORD` set
/// in `GWL_STYLE`. Only reads window class name and style; NEVER calls `SendMessage`.
#[cfg(windows)]
pub fn hwnd_is_edit_password(hwnd: windows::Win32::Foundation::HWND) -> bool {
    classify_hwnd_edit(hwnd) == HwndEditKind::Password
}

/// Samples `GUID_PROP_INPUTSCOPE` via `ITfContext::GetAppProperty` on `range` inside an active TSF edit session.
/// Single shared implementation for both `sample_context` (WIN-W4 learning + candidate suppression)
/// and `range_is_sensitive` (WIN-W5 left-context gating).
///
/// - `GetAppProperty` returning `S_OK` (`Error::empty()`, i.e. COM `S_FALSE` + `NULL` out-pointer) or `E_NOTIMPL`
///   -> `ScopeVerdict::NORMAL` (InputScope absent; other privacy gates still apply). Any other error (including `E_FAIL`) -> `ScopeVerdict::FAIL_CLOSED`.
/// - Initial `GetValue` returning `E_NOTIMPL`, or `E_FAIL` strictly when `allow_e_fail == true` (caller verified
///   active view HWND as `HwndEditKind::RichEditNonPassword`) -> `ScopeVerdict::NORMAL`; any other error -> `ScopeVerdict::FAIL_CLOSED`.
/// - `VT_EMPTY` on a non-empty `range` (`IsEmpty == FALSE`): clones and collapses to `TF_ANCHOR_START` and re-queries
///   (collapsed re-query stays UNCONDITIONALLY `ScopeVerdict::FAIL_CLOSED` on any error); only if still empty -> `ScopeVerdict::NORMAL`.
/// - Non-empty `VARIANT` with cast failure, `GetInputScopes` failure, null pointer with `n > 0`, or `n > 256` -> `ScopeVerdict::FAIL_CLOSED`.
///
/// # Safety
/// `ec` is the cookie of the running edit session and `range` belongs to `ctx`.
#[cfg(windows)]
pub unsafe fn sample_range(
    ec: u32,
    ctx: &windows::Win32::UI::TextServices::ITfContext,
    range: &windows::Win32::UI::TextServices::ITfRange,
    allow_e_fail: bool,
) -> ScopeVerdict {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::TextServices::{
        ITfInputScope, InputScope, GUID_PROP_INPUTSCOPE, TF_ANCHOR_START,
    };
    use windows_core::Interface;

    struct CoTaskMemGuard<T>(*mut T);
    impl<T> Drop for CoTaskMemGuard<T> {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: CoTaskMem allocation returned by `ITfInputScope::GetInputScopes`.
                unsafe { CoTaskMemFree(Some(self.0.cast())) };
            }
        }
    }

    // SAFETY: caller contract; `GUID_PROP_INPUTSCOPE` is a read-only app property.
    let prop = match unsafe { ctx.GetAppProperty(&GUID_PROP_INPUTSCOPE) } {
        Ok(p) => p,
        Err(e) => return classify_get_app_property_err(e.code().0),
    };
    // SAFETY: caller contract.
    let value = match unsafe { prop.GetValue(ec, range) } {
        Ok(v) => v,
        Err(e) => return classify_get_value_err(e.code().0, allow_e_fail),
    };
    let value = if value.is_empty() {
        // `VT_EMPTY` / `S_FALSE` on a non-empty range can indicate multiple property values
        // across the selection; collapse to `TF_ANCHOR_START` and re-query before allowing.
        // SAFETY: caller contract.
        let is_empty_range = match unsafe { range.IsEmpty(ec) } {
            Ok(b) => b.as_bool(),
            Err(_) => return ScopeVerdict::FAIL_CLOSED,
        };
        if is_empty_range {
            return ScopeVerdict::NORMAL;
        }
        // SAFETY: caller contract; clone and collapse to start anchor to read the point property value.
        let Ok(collapsed) = (unsafe { range.Clone() }) else {
            return ScopeVerdict::FAIL_CLOSED;
        };
        // SAFETY: `collapsed` is a fresh range in `ctx` under edit cookie `ec`.
        if unsafe { collapsed.Collapse(ec, TF_ANCHOR_START) }.is_err() {
            return ScopeVerdict::FAIL_CLOSED;
        }
        // SAFETY: `collapsed` is a valid empty range in `ctx` under edit cookie `ec`.
        // Collapsed re-query stays unconditionally FAIL_CLOSED on ANY error (never relaxed by
        // `allow_e_fail` or `E_NOTIMPL`, because the initial `GetValue` already succeeded).
        let Ok(re_val) = (unsafe { prop.GetValue(ec, &collapsed) }) else {
            return ScopeVerdict::FAIL_CLOSED;
        };
        if re_val.is_empty() {
            return ScopeVerdict::NORMAL;
        }
        re_val
    } else {
        value
    };

    // A non-empty VARIANT was stored in `GUID_PROP_INPUTSCOPE`: strictly fail closed if it
    // cannot be extracted as `IUnknown` or cast to `ITfInputScope`.
    let Ok(unknown) = windows_core::IUnknown::try_from(&value) else {
        return ScopeVerdict::FAIL_CLOSED;
    };
    let Ok(scope) = unknown.cast::<ITfInputScope>() else {
        return ScopeVerdict::FAIL_CLOSED;
    };
    let mut scopes: *mut InputScope = std::ptr::null_mut();
    let mut n = 0u32;
    // SAFETY: `scope` is a live `ITfInputScope`; `_guard` frees `scopes` on every exit path including unwind.
    let res = unsafe { scope.GetInputScopes(&mut scopes, &mut n) };
    let _guard = CoTaskMemGuard(scopes);
    if res.is_err() || (n as usize) > MAX_INPUT_SCOPES || (n > 0 && scopes.is_null()) {
        return ScopeVerdict::FAIL_CLOSED;
    }
    if n == 0 {
        return ScopeVerdict::NORMAL;
    }
    let count = n as usize;
    let mut codes = [0i32; MAX_INPUT_SCOPES];
    // SAFETY: `GetInputScopes` succeeded with `1 <= count <= MAX_INPUT_SCOPES` and non-null `scopes`.
    let slice = unsafe { std::slice::from_raw_parts(scopes, count) };
    for (dst, src) in codes[..count].iter_mut().zip(slice.iter()) {
        *dst = src.0;
    }
    classify_scopes(&codes[..count])
}

/// Boolean sensitivity check for WIN-W5 left-context reads, derived directly from `sample_range`.
///
/// # Safety
/// `ec` is the cookie of the running edit session and `range` belongs to `ctx`.
#[cfg(windows)]
pub unsafe fn range_is_sensitive(
    ec: u32,
    ctx: &windows::Win32::UI::TextServices::ITfContext,
    range: &windows::Win32::UI::TextServices::ITfRange,
    allow_e_fail: bool,
) -> bool {
    // SAFETY: caller contract.
    !unsafe { sample_range(ec, ctx, range, allow_e_fail) }.allow_learning
}

/// Samples privacy signals before sending a key: classifies the active view HWND once (`classify_context_edit`),
/// immediately returning `PASSWORD_OR_PIN` on Edit/RichEdit `ES_PASSWORD` and setting `allow_e_fail` strictly for
/// `HwndEditKind::RichEditNonPassword`, then samples `GUID_PROP_INPUTSCOPE` via `GetAppProperty` on `comp_range`
/// (when composing in `ctx`) or the default selection range inside the active synchronous edit session.
/// Fails closed on any unexpected error.
///
/// # Safety
/// `ec` is the cookie of the running edit session on `ctx`, and `comp_range` (if `Some`) belongs to `ctx`.
#[cfg(windows)]
pub unsafe fn sample_context(
    ec: u32,
    ctx: &windows::Win32::UI::TextServices::ITfContext,
    comp_range: Option<&windows::Win32::UI::TextServices::ITfRange>,
) -> ScopeVerdict {
    use std::mem::ManuallyDrop;
    use windows::Win32::UI::TextServices::{TF_DEFAULT_SELECTION, TF_SELECTION};

    struct SelGuard([TF_SELECTION; 1]);
    impl Drop for SelGuard {
        fn drop(&mut self) {
            // SAFETY: `TF_SELECTION.range` is `ManuallyDrop<Option<ITfRange>>`; dropped once on every exit path (including unwind).
            unsafe {
                ManuallyDrop::drop(&mut self.0[0].range);
            }
        }
    }

    // SAFETY: caller contract.
    let allow_e_fail = match unsafe { classify_context_edit(ctx) } {
        HwndEditKind::Password => return ScopeVerdict::PASSWORD_OR_PIN,
        HwndEditKind::RichEditNonPassword => true,
        HwndEditKind::Other => false,
    };
    if let Some(range) = comp_range {
        // SAFETY: caller contract.
        return unsafe { sample_range(ec, ctx, range, allow_e_fail) };
    }
    let mut sel = SelGuard([TF_SELECTION::default()]);
    let mut fetched = 0u32;
    // SAFETY: `ec` is the running edit session cookie; `SelGuard` drops `sel.0[0].range` even on unwind.
    let ok = unsafe { ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel.0, &mut fetched) }.is_ok();
    let range = if ok && fetched > 0 { sel.0[0].range.as_ref().cloned() } else { None };
    drop(sel);
    match range {
        Some(r) => {
            // SAFETY: `r` belongs to `ctx` in edit session `ec`.
            unsafe { sample_range(ec, ctx, &r, allow_e_fail) }
        }
        None => ScopeVerdict::FAIL_CLOSED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn ten_sensitive_input_scopes_blocked_and_47_52_not_misclassified() {
        for code in [
            IS_EMAIL_USERNAME_CODE,
            IS_EMAIL_SMTPEMAILADDRESS_CODE,
            IS_LOGINNAME_CODE,
            IS_PASSWORD_CODE,
            IS_EMAILNAME_OR_ADDRESS_CODE,
            IS_PRIVATE_CODE,
            IS_NUMERIC_PASSWORD_CODE,
            IS_NUMERIC_PIN_CODE,
            IS_ALPHANUMERIC_PIN_CODE,
            IS_ALPHANUMERIC_PIN_SET_CODE,
        ] {
            assert!(is_sensitive_input_scope(code), "sensitive scope {code} must be blocked");
            assert!(scopes_blocked(Ok(&[0, code, 1])), "slice containing {code} must be blocked");
        }
        // `47` is IS_HANJA and `52` is IS_SEARCH_INCREMENTAL: must NEVER be treated as sensitive!
        for safe in [0, 1, 2, 3, 7, 29, 30, 32, 47, 52, 59, 62, 67] {
            assert!(!is_sensitive_input_scope(safe), "non-sensitive scope {safe} must NOT be blocked");
        }
        assert!(!scopes_blocked(Ok(&[0, 47, 52])));
        assert!(!scopes_blocked(Ok(&[])));
    }

    #[test]
    fn input_scope_codes_match_spec_and_split_password_vs_private_only() {
        // Empty scopes -> normal.
        assert_eq!(classify_scopes(&[]), ScopeVerdict::NORMAL);

        // Five password / PIN scopes disable learning AND suppress candidate window.
        for code in [
            IS_PASSWORD_CODE,
            IS_NUMERIC_PASSWORD_CODE,
            IS_NUMERIC_PIN_CODE,
            IS_ALPHANUMERIC_PIN_CODE,
            IS_ALPHANUMERIC_PIN_SET_CODE,
        ] {
            assert_eq!(classify_scopes(&[code]), ScopeVerdict::PASSWORD_OR_PIN, "code {code}");
            assert_eq!(classify_scopes(&[0, 50, code, 43]), ScopeVerdict::PASSWORD_OR_PIN, "mixed code {code}");
        }

        // Five PRIVATE_ONLY scopes (email/login/private) disable learning while ALLOWING candidate window.
        for code in [
            IS_EMAIL_USERNAME_CODE,
            IS_EMAIL_SMTPEMAILADDRESS_CODE,
            IS_LOGINNAME_CODE,
            IS_EMAILNAME_OR_ADDRESS_CODE,
            IS_PRIVATE_CODE,
        ] {
            assert_eq!(classify_scopes(&[code]), ScopeVerdict::PRIVATE_ONLY, "code {code}");
            assert_eq!(classify_scopes(&[0, code, 50]), ScopeVerdict::PRIVATE_ONLY, "mixed private code {code}");
        }

        // Combined PRIVATE_ONLY + PASSWORD_OR_PIN -> both learning off and candidate window suppressed.
        for priv_code in [
            IS_EMAIL_USERNAME_CODE,
            IS_EMAIL_SMTPEMAILADDRESS_CODE,
            IS_LOGINNAME_CODE,
            IS_EMAILNAME_OR_ADDRESS_CODE,
            IS_PRIVATE_CODE,
        ] {
            assert_eq!(classify_scopes(&[priv_code, IS_PASSWORD_CODE]), ScopeVerdict::PASSWORD_OR_PIN);
        }

        // Guard against historical wrong numbers 52 (IS_SEARCH_INCREMENTAL) and 47 (IS_HANJA): must stay NORMAL.
        assert_eq!(classify_scopes(&[52]), ScopeVerdict::NORMAL, "52 is IS_SEARCH_INCREMENTAL, not IS_PRIVATE");
        assert_eq!(classify_scopes(&[47]), ScopeVerdict::NORMAL, "47 is IS_HANJA, not a private/password scope");
        assert_eq!(classify_scopes(&[0, 1, 50, 52, 47, 58]), ScopeVerdict::NORMAL);
    }

    #[test]
    fn get_input_scopes_error_or_over_256_fails_closed() {
        assert!(scopes_blocked(Err(())), "GetInputScopes error must fail closed");
        let ok_256 = vec![0i32; MAX_INPUT_SCOPES];
        assert!(!scopes_blocked(Ok(&ok_256)), "exactly 256 non-sensitive scopes allowed");
        assert_eq!(classify_scopes(&ok_256), ScopeVerdict::NORMAL);
        let bad_257 = vec![0i32; MAX_INPUT_SCOPES + 1];
        assert!(scopes_blocked(Ok(&bad_257)), "257 scopes (> 256) must fail closed");
        assert_eq!(classify_scopes(&bad_257), ScopeVerdict::FAIL_CLOSED);
    }

    #[test]
    fn all_ten_password_managers_and_unknown_exe_fail_closed() {
        assert_eq!(PASSWORD_MANAGERS.len(), 10);
        for pm in [
            "1password.exe",
            "bitwarden.exe",
            "keepassxc.exe",
            "keepass.exe",
            "enpass.exe",
            "dashlane.exe",
            "lastpass.exe",
            "protonpass.exe",
            "roboform.exe",
            "nordpass.exe",
        ] {
            assert!(is_password_manager(pm), "{pm} must be in password manager blocklist");
            assert!(is_app_blocked(Some(pm)), "{pm} must be blocked");
            let p_lower = w(&format!(r"C:\Program Files\Vendor\{pm}"));
            let p_upper = w(&format!(r"C:\Program Files\Vendor\{}", pm.to_ascii_uppercase()));
            assert!(!process_allows_learning(Some(&p_lower)), "{pm} path blocked");
            assert!(!process_allows_learning(Some(&p_upper)), "{pm} uppercase path blocked");
        }
        assert!(is_app_blocked(None), "unknown exe must fail closed");
        assert!(is_app_blocked(Some("")), "empty exe must fail closed");
        assert!(!is_app_blocked(Some("notepad.exe")));
        assert!(!is_app_blocked(Some("discord.exe")));

        // Unavailable / empty / trailing-slash path -> fail-closed (`false`).
        assert!(!process_allows_learning(None), "missing image path fails closed");
        assert!(!process_allows_learning(Some(&[])), "empty image path fails closed");
        assert!(!process_allows_learning(Some(&w(r"C:\Program Files\"))), "trailing slash fails closed");

        // Normal apps (ASCII and non-ASCII) -> allowed.
        assert!(process_allows_learning(Some(&w(r"C:\Windows\System32\notepad.exe"))));
        assert!(process_allows_learning(Some(&w(r"C:\Apps\筆記本.exe"))));
        assert!(process_allows_learning(Some(&w(r"C:\Apps\not-1password.exe"))));
    }

    #[test]
    fn edit_and_richedit_classes_match_and_truncation_is_rejected() {
        assert_eq!(RICHEDIT_CLASSES.len(), 8);
        assert_eq!(EDIT_PASSWORD_CLASSES.len(), 9);
        assert_eq!(EDIT_PASSWORD_CLASSES[0], "edit");
        assert_eq!(&EDIT_PASSWORD_CLASSES[1..], &RICHEDIT_CLASSES[..]);

        for cls in [
            "Edit",
            "EDIT",
            "edit",
            "RichEdit",
            "RICHEDIT",
            "RichEdit20A",
            "richedit20a",
            "RichEdit20W",
            "RICHEDIT20W",
            "RichEdit50A",
            "RICHEDIT50A",
            "RichEdit50W",
            "RICHEDIT50W",
            "RichEdit60W",
            "RICHEDIT60W",
            "RichEditD2D",
            "richeditd2d",
            "RichEditD2DPT",
            "RICHEDITD2DPT",
        ] {
            let utf16 = w(cls);
            assert!(is_edit_class_utf16(&utf16), "{cls} must match Edit/RichEdit password classes");
            assert!(is_edit_password_class(&utf16), "{cls} alias must match");
            let mut buf = [0u16; CLASS_NAME_BUF_LEN];
            buf[..utf16.len()].copy_from_slice(&utf16);
            assert!(
                class_buf_is_edit(&buf, utf16.len() as i32),
                "{cls} in 64-unit buffer must match"
            );
        }

        for other in [
            "",
            "Button",
            "Edit2",
            "MyEdit",
            "RichEdit30W",
            "RichEdit70W",
            "RichEditD2DPT2",
            "Chrome_WidgetWin_1",
            "Static",
            "\u{FF25}dit",
            "記事本",
        ] {
            let utf16 = w(other);
            assert!(!is_edit_class_utf16(&utf16), "{other} must NOT match Edit/RichEdit");
            assert!(!is_edit_password_class(&utf16), "{other} alias must NOT match");
        }

        // Reject zero/negative length, truncated returns (n >= buf.len() - 1), and undersized buffers.
        let mut buf64 = [0u16; CLASS_NAME_BUF_LEN];
        let edit_w = w("Edit");
        buf64[..edit_w.len()].copy_from_slice(&edit_w);
        assert!(!class_buf_is_edit(&buf64, 0), "n == 0 must be rejected");
        assert!(!class_buf_is_edit(&buf64, -1), "negative n must be rejected");
        assert!(
            !class_buf_is_edit(&buf64, (CLASS_NAME_BUF_LEN - 1) as i32),
            "truncated n == buf.len() - 1 (63) must be rejected"
        );
        assert!(
            !class_buf_is_edit(&buf64, CLASS_NAME_BUF_LEN as i32),
            "n == buf.len() (64) must be rejected"
        );

        let trunc63 = vec![u16::from(b'a'); CLASS_NAME_BUF_LEN - 1];
        let trunc64 = vec![u16::from(b'a'); CLASS_NAME_BUF_LEN];
        assert!(!is_edit_password_class(&trunc63), "truncated len=63 must be rejected");
        assert!(!is_edit_password_class(&trunc64), "overlong len=64 must be rejected");

        // Simulate a class name like "Edit2" truncated into a 5-unit buffer (n == 4 == buf.len() - 1).
        let mut small_buf = [0u16; 5];
        small_buf[..4].copy_from_slice(&edit_w);
        assert!(
            !class_buf_is_edit(&small_buf, 4),
            "truncated buffer hitting n == buf.len() - 1 must be rejected even if prefix equals Edit"
        );
        assert!(!class_buf_is_edit(&[0u16; 1], 1), "buffer shorter than 2 units must be rejected");

        // Simulate "RichEditD2DPT2" truncated into a 14-unit buffer (n == 13 == buf.len() - 1).
        let rich_w = w("RichEditD2DPT");
        let mut rich_trunc_buf = [0u16; 14];
        rich_trunc_buf[..13].copy_from_slice(&rich_w);
        assert!(
            class_name_from_buf(&rich_trunc_buf, 13).is_none(),
            "truncated RichEditD2DPT2 hitting n == buf.len() - 1 must be rejected"
        );
    }

    #[test]
    fn classify_edit_kind_matrix_covers_richedit_plain_edit_password_zero_style_and_other() {
        const WS_CHILD_VISIBLE: u32 = 0x5000_0000;
        const STYLE_PW_ONLY: u32 = ES_PASSWORD_STYLE;
        const STYLE_CHILD_PW: u32 = WS_CHILD_VISIBLE | ES_PASSWORD_STYLE;

        // All 8 RichEdit classes (mixed/lower/upper case):
        // - non-zero style without ES_PASSWORD -> RichEditNonPassword
        // - ES_PASSWORD set -> Password
        // - style == 0 (GetWindowLongW error / zero style) -> Other (never RichEditNonPassword)
        for cls in [
            "RichEdit",
            "RICHEDIT",
            "richedit",
            "RichEdit20A",
            "richedit20a",
            "RichEdit20W",
            "RICHEDIT20W",
            "RichEdit50A",
            "richedit50a",
            "RichEdit50W",
            "RICHEDIT50W",
            "RichEdit60W",
            "richedit60w",
            "RichEditD2D",
            "RICHEDITD2D",
            "RichEditD2DPT",
            "richeditd2dpt",
            "RICHEDITD2DPT",
        ] {
            let utf16 = w(cls);
            assert!(is_richedit_class_utf16(&utf16), "{cls} must be a RichEdit class");
            assert_eq!(
                classify_edit_kind(&utf16, WS_CHILD_VISIBLE),
                HwndEditKind::RichEditNonPassword,
                "{cls} with non-zero non-password style must be RichEditNonPassword"
            );
            assert_eq!(
                classify_edit_kind(&utf16, 1),
                HwndEditKind::RichEditNonPassword,
                "{cls} with minimal non-zero style must be RichEditNonPassword"
            );
            assert_eq!(
                classify_edit_kind(&utf16, STYLE_PW_ONLY),
                HwndEditKind::Password,
                "{cls} with ES_PASSWORD must be Password"
            );
            assert_eq!(
                classify_edit_kind(&utf16, STYLE_CHILD_PW),
                HwndEditKind::Password,
                "{cls} with WS_CHILD|ES_PASSWORD must be Password"
            );
            assert_eq!(
                classify_edit_kind(&utf16, 0),
                HwndEditKind::Other,
                "{cls} with style == 0 must fail closed to Other (never RichEditNonPassword)"
            );
        }

        // Plain Win32 Edit: ES_PASSWORD -> Password; non-password -> Other (NEVER RichEditNonPassword).
        for cls in ["Edit", "EDIT", "edit"] {
            let utf16 = w(cls);
            assert!(!is_richedit_class_utf16(&utf16), "plain {cls} must NOT be in RICHEDIT_CLASSES");
            assert_eq!(
                classify_edit_kind(&utf16, WS_CHILD_VISIBLE),
                HwndEditKind::Other,
                "plain {cls} without ES_PASSWORD must be Other (not RichEditNonPassword)"
            );
            assert_eq!(
                classify_edit_kind(&utf16, 0),
                HwndEditKind::Other,
                "plain {cls} with style == 0 must be Other"
            );
            assert_eq!(
                classify_edit_kind(&utf16, STYLE_PW_ONLY),
                HwndEditKind::Password,
                "plain {cls} with ES_PASSWORD must be Password"
            );
            assert_eq!(
                classify_edit_kind(&utf16, STYLE_CHILD_PW),
                HwndEditKind::Password,
                "plain {cls} with WS_CHILD|ES_PASSWORD must be Password"
            );
        }

        // Non-Edit classes, empty, and non-ASCII: always Other regardless of style bits (0x0020 is class-specific).
        for cls in [
            "",
            "Edit2",
            "RichEdit30W",
            "RichEditD2DPT2",
            "Chrome_WidgetWin_1",
            "NotepadTextBox",
            "Static",
            "\u{FF25}dit",
            "\u{FF32}ichEditD2DPT",
            "記事本",
            "RichEdit\u{00E9}",
        ] {
            let utf16 = w(cls);
            for style in [0, WS_CHILD_VISIBLE, STYLE_PW_ONLY, STYLE_CHILD_PW] {
                assert_eq!(
                    classify_edit_kind(&utf16, style),
                    HwndEditKind::Other,
                    "non-edit class {cls:?} with style 0x{style:08x} must always be Other"
                );
            }
        }

        // Non-ASCII UTF-16 code points in 0x80..=0xFF range -> Other.
        let latin1: [u16; 2] = [0x00C3, 0x00A9];
        assert_eq!(classify_edit_kind(&latin1, WS_CHILD_VISIBLE), HwndEditKind::Other);
        assert_eq!(classify_edit_kind(&latin1, STYLE_CHILD_PW), HwndEditKind::Other);

        // Truncated buffer results: len >= 63 (= CLASS_NAME_BUF_LEN - 1) -> Other.
        let trunc63 = vec![u16::from(b'a'); CLASS_NAME_BUF_LEN - 1];
        let trunc64 = vec![u16::from(b'a'); CLASS_NAME_BUF_LEN];
        for buf in [&trunc63, &trunc64] {
            assert_eq!(classify_edit_kind(buf, WS_CHILD_VISIBLE), HwndEditKind::Other);
            assert_eq!(classify_edit_kind(buf, STYLE_CHILD_PW), HwndEditKind::Other);
        }
    }

    #[test]
    fn get_app_property_and_get_value_err_classification_matrix() {
        const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
        const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
        const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
        const TF_E_NOLOCK: i32 = 0x8004_0201u32 as i32;
        const TF_E_DISCONNECTED: i32 = 0x8004_0504u32 as i32;
        const S_FALSE: i32 = 0x0000_0001;

        // GetAppProperty: S_OK (Error::empty() from S_FALSE+NULL) and E_NOTIMPL -> absent (NORMAL / false).
        // E_FAIL and all other errors MUST stay fail-closed (FAIL_CLOSED / true).
        assert_eq!(classify_get_app_property_err(HRESULT_S_OK), ScopeVerdict::NORMAL);
        assert_eq!(classify_get_app_property_err(HRESULT_E_NOTIMPL), ScopeVerdict::NORMAL);
        assert!(!get_app_property_err_is_sensitive(HRESULT_S_OK));
        assert!(!get_app_property_err_is_sensitive(HRESULT_E_NOTIMPL));
        for hr in [
            HRESULT_E_FAIL,
            E_ACCESSDENIED,
            E_OUTOFMEMORY,
            E_INVALIDARG,
            TF_E_NOLOCK,
            TF_E_DISCONNECTED,
            S_FALSE,
        ] {
            assert_eq!(
                classify_get_app_property_err(hr),
                ScopeVerdict::FAIL_CLOSED,
                "GetAppProperty error 0x{:08x} must fail closed",
                hr as u32
            );
            assert!(
                get_app_property_err_is_sensitive(hr),
                "GetAppProperty error 0x{:08x} must be sensitive",
                hr as u32
            );
        }

        // GetValue with allow_e_fail == false (Other / default):
        // only E_NOTIMPL -> absent (NORMAL / false); E_FAIL and all other Err codes (incl. S_OK) fail closed.
        assert_eq!(classify_get_value_err(HRESULT_E_NOTIMPL, false), ScopeVerdict::NORMAL);
        assert!(!get_value_err_is_sensitive(HRESULT_E_NOTIMPL, false));
        for hr in [
            HRESULT_S_OK,
            HRESULT_E_FAIL,
            E_ACCESSDENIED,
            E_OUTOFMEMORY,
            E_INVALIDARG,
            TF_E_NOLOCK,
            TF_E_DISCONNECTED,
            S_FALSE,
        ] {
            assert_eq!(
                classify_get_value_err(hr, false),
                ScopeVerdict::FAIL_CLOSED,
                "GetValue(allow_e_fail=false) error 0x{:08x} must fail closed",
                hr as u32
            );
            assert!(
                get_value_err_is_sensitive(hr, false),
                "GetValue(allow_e_fail=false) error 0x{:08x} must be sensitive",
                hr as u32
            );
        }

        // GetValue with allow_e_fail == true (verified RichEditNonPassword):
        // E_NOTIMPL and E_FAIL -> absent (NORMAL / false); all other Err codes STILL fail closed.
        assert_eq!(classify_get_value_err(HRESULT_E_NOTIMPL, true), ScopeVerdict::NORMAL);
        assert_eq!(classify_get_value_err(HRESULT_E_FAIL, true), ScopeVerdict::NORMAL);
        assert!(!get_value_err_is_sensitive(HRESULT_E_NOTIMPL, true));
        assert!(!get_value_err_is_sensitive(HRESULT_E_FAIL, true));
        for hr in [
            HRESULT_S_OK,
            E_ACCESSDENIED,
            E_OUTOFMEMORY,
            E_INVALIDARG,
            TF_E_NOLOCK,
            TF_E_DISCONNECTED,
            S_FALSE,
        ] {
            assert_eq!(
                classify_get_value_err(hr, true),
                ScopeVerdict::FAIL_CLOSED,
                "GetValue(allow_e_fail=true) error 0x{:08x} must still fail closed",
                hr as u32
            );
            assert!(
                get_value_err_is_sensitive(hr, true),
                "GetValue(allow_e_fail=true) error 0x{:08x} must still be sensitive",
                hr as u32
            );
        }
    }

    #[test]
    fn scope_verdict_distinguishes_fail_closed_from_private_only_for_hints_and_cjk_spacing() {
        // FAIL_CLOSED MUST be distinct from PRIVATE_ONLY and fail closed on both hint popups and CjkSpacing.
        assert_ne!(ScopeVerdict::FAIL_CLOSED, ScopeVerdict::PRIVATE_ONLY);
        assert!(ScopeVerdict::FAIL_CLOSED.fail_closed);
        assert!(!ScopeVerdict::FAIL_CLOSED.allow_learning);
        assert!(!ScopeVerdict::FAIL_CLOSED.suppress_cand);
        assert!(ScopeVerdict::FAIL_CLOSED.blocks_hint());
        assert!(ScopeVerdict::FAIL_CLOSED.blocks_cjk_spacing());

        // PRIVATE_ONLY blocks CjkSpacing (and learning/left-context) while allowing non-password hints/candidates.
        assert!(!ScopeVerdict::PRIVATE_ONLY.fail_closed);
        assert!(!ScopeVerdict::PRIVATE_ONLY.allow_learning);
        assert!(!ScopeVerdict::PRIVATE_ONLY.suppress_cand);
        assert!(ScopeVerdict::PRIVATE_ONLY.blocks_cjk_spacing());
        assert!(!ScopeVerdict::PRIVATE_ONLY.blocks_hint());

        // PASSWORD_OR_PIN blocks both CjkSpacing and hints (and candidate window).
        assert!(!ScopeVerdict::PASSWORD_OR_PIN.fail_closed);
        assert!(!ScopeVerdict::PASSWORD_OR_PIN.allow_learning);
        assert!(ScopeVerdict::PASSWORD_OR_PIN.suppress_cand);
        assert!(ScopeVerdict::PASSWORD_OR_PIN.blocks_cjk_spacing());
        assert!(ScopeVerdict::PASSWORD_OR_PIN.blocks_hint());

        // NORMAL allows both CjkSpacing and hints.
        assert!(!ScopeVerdict::NORMAL.fail_closed);
        assert!(ScopeVerdict::NORMAL.allow_learning);
        assert!(!ScopeVerdict::NORMAL.suppress_cand);
        assert!(!ScopeVerdict::NORMAL.blocks_cjk_spacing());
        assert!(!ScopeVerdict::NORMAL.blocks_hint());

        // Verified RichEditNonPassword (e.g. Win11 MSIX Notepad RichEditD2DPT) initial GetValue E_FAIL -> NORMAL;
        // any other control (allow_e_fail == false) -> FAIL_CLOSED (blocks both hints and CjkSpacing).
        let notepad_e_fail = classify_get_value_err(HRESULT_E_FAIL, true);
        assert_eq!(notepad_e_fail, ScopeVerdict::NORMAL);
        assert!(!notepad_e_fail.blocks_hint());
        assert!(!notepad_e_fail.blocks_cjk_spacing());

        let other_e_fail = classify_get_value_err(HRESULT_E_FAIL, false);
        assert_eq!(other_e_fail, ScopeVerdict::FAIL_CLOSED);
        assert!(other_e_fail.blocks_hint());
        assert!(other_e_fail.blocks_cjk_spacing());

        // Over-limit InputScope list and GetAppProperty E_FAIL also fail closed on hints and CjkSpacing.
        let over_limit = classify_scopes(&vec![0i32; MAX_INPUT_SCOPES + 1]);
        assert_eq!(over_limit, ScopeVerdict::FAIL_CLOSED);
        assert!(over_limit.blocks_hint());
        assert!(over_limit.blocks_cjk_spacing());

        let app_prop_err = classify_get_app_property_err(HRESULT_E_FAIL);
        assert_eq!(app_prop_err, ScopeVerdict::FAIL_CLOSED);
        assert!(app_prop_err.blocks_hint());
        assert!(app_prop_err.blocks_cjk_spacing());
    }
}
