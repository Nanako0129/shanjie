//! Shared fail-closed privacy gate for the Windows TSF text service (WIN-W4 / WIN-W5 §1.1, F3).
//!
//! Pure predicates are compiled on every platform so unit tests run across all CI targets.
//! On Windows, compile-time assertions bind the ten sensitive `InputScope` numeric values
//! and HRESULT classification constants directly to `windows::Win32::*` so SDK constant drift
//! is impossible.

/// `IS_EMAIL_USERNAME` (`InputScope(4)`).
pub const IS_EMAIL_USERNAME_CODE: i32 = 4;
/// `IS_EMAIL_SMTPEMAILADDRESS` (`InputScope(5)`).
pub const IS_EMAIL_SMTPEMAILADDRESS_CODE: i32 = 5;
/// `IS_LOGINNAME` (`InputScope(6)`).
pub const IS_LOGINNAME_CODE: i32 = 6;
/// `IS_PASSWORD` (`InputScope(31)`).
pub const IS_PASSWORD_CODE: i32 = 31;
/// `IS_EMAILNAME_OR_ADDRESS` (`InputScope(60)`).
pub const IS_EMAILNAME_OR_ADDRESS_CODE: i32 = 60;
/// `IS_PRIVATE` (`InputScope(61)`).
pub const IS_PRIVATE_CODE: i32 = 61;
/// `IS_NUMERIC_PASSWORD` (`InputScope(63)`).
pub const IS_NUMERIC_PASSWORD_CODE: i32 = 63;
/// `IS_NUMERIC_PIN` (`InputScope(64)`).
pub const IS_NUMERIC_PIN_CODE: i32 = 64;
/// `IS_ALPHANUMERIC_PIN` (`InputScope(65)`).
pub const IS_ALPHANUMERIC_PIN_CODE: i32 = 65;
/// `IS_ALPHANUMERIC_PIN_SET` (`InputScope(66)`).
pub const IS_ALPHANUMERIC_PIN_SET_CODE: i32 = 66;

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

/// Unified upper bound on `ITfInputScope::GetInputScopes` count (shared with WIN-W4):
/// counts above this fail closed.
pub const MAX_INPUT_SCOPES: usize = 256;

/// Buffer length (in UTF-16 code units) passed to `GetClassNameW`.
pub const CLASS_NAME_BUF_LEN: usize = 64;

/// Win32 RichEdit class names (lowercase ASCII) whose initial `GetValue(&GUID_PROP_INPUTSCOPE)`
/// `E_FAIL` may be treated as absent `InputScope` when `GWL_STYLE` is non-zero and `ES_PASSWORD`
/// is clear (Narrowed Option 2; excludes plain Win32 `edit`).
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

/// Compile-time SDK equality assertions on Windows (never confuse `47` `IS_HANJA` or `52` `IS_SEARCH_INCREMENTAL`).
#[cfg(windows)]
const _: () = {
    use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, S_OK};
    use windows::Win32::UI::TextServices::{
        IS_ALPHANUMERIC_PIN, IS_ALPHANUMERIC_PIN_SET, IS_EMAILNAME_OR_ADDRESS,
        IS_EMAIL_SMTPEMAILADDRESS, IS_EMAIL_USERNAME, IS_LOGINNAME, IS_NUMERIC_PASSWORD,
        IS_NUMERIC_PIN, IS_PASSWORD, IS_PRIVATE,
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
    assert!(S_OK.0 == HRESULT_S_OK);
    assert!(E_NOTIMPL.0 == HRESULT_E_NOTIMPL);
    assert!(E_FAIL.0 == HRESULT_E_FAIL);
    assert!((ES_PASSWORD as u32) == ES_PASSWORD_STYLE);
};

/// Unified Windows password manager executable basename blocklist (lowercase ASCII, 100% shared with WIN-W4).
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

/// Returns `true` if `code` is one of the ten sensitive Win32 `InputScope` values.
pub fn is_sensitive_input_scope(code: i32) -> bool {
    matches!(
        code,
        IS_EMAIL_USERNAME_CODE
            | IS_EMAIL_SMTPEMAILADDRESS_CODE
            | IS_LOGINNAME_CODE
            | IS_PASSWORD_CODE
            | IS_EMAILNAME_OR_ADDRESS_CODE
            | IS_PRIVATE_CODE
            | IS_NUMERIC_PASSWORD_CODE
            | IS_NUMERIC_PIN_CODE
            | IS_ALPHANUMERIC_PIN_CODE
            | IS_ALPHANUMERIC_PIN_SET_CODE
    )
}

/// Evaluates the result of `GetInputScopes` fail-closed:
/// - `Err(())` -> `true` (blocked)
/// - `slice.len() > MAX_INPUT_SCOPES` (256) -> `true` (blocked)
/// - any element in the 10 sensitive `InputScope` codes -> `true` (blocked)
pub fn scopes_blocked(result: Result<&[i32], ()>) -> bool {
    match result {
        Err(()) => true,
        Ok(scopes) if scopes.len() > MAX_INPUT_SCOPES => true,
        Ok(scopes) => scopes.iter().copied().any(is_sensitive_input_scope),
    }
}

/// Classifies an `Err(e)` from `ITfContext::GetAppProperty(&GUID_PROP_INPUTSCOPE)` fail-closed:
/// - `S_OK` (`Error::empty()`, produced by `windows-core` when COM returns `S_FALSE` + `NULL`
///   because no app property is registered) or `E_NOTIMPL` -> absent (`false`, not sensitive).
/// - Any other HRESULT (`E_FAIL`, `E_ACCESSDENIED`, `TF_E_NOLOCK`, etc.) -> fail-closed (`true`).
pub fn get_app_property_err_is_sensitive(hr: i32) -> bool {
    !matches!(hr, HRESULT_S_OK | HRESULT_E_NOTIMPL)
}

/// Classifies an `Err(e)` from the initial `ITfReadOnlyProperty::GetValue` call fail-closed:
/// - `E_NOTIMPL` -> unsupported/absent (`false`, not sensitive).
/// - `E_FAIL` -> absent (`false`) ONLY when `allow_e_fail` is `true` (caller verified
///   `HwndEditKind::RichEditNonPassword`); otherwise fail-closed (`true`).
/// - Any other HRESULT (including `S_OK`, `S_FALSE`, `E_ACCESSDENIED`, `E_OUTOFMEMORY`,
///   `TF_E_NOLOCK`, etc.) -> fail-closed (`true`).
pub fn get_value_err_is_sensitive(hresult: i32, allow_e_fail: bool) -> bool {
    match hresult {
        HRESULT_E_NOTIMPL => false,
        HRESULT_E_FAIL => !allow_e_fail,
        _ => true,
    }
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
    RICHEDIT_CLASSES
        .iter()
        .any(|&expected| matches_ascii_ci(class_name, expected))
}

/// Returns `true` if a UTF-16 Win32 window class name matches one of the 9 Edit/RichEdit
/// control classes (ASCII case-insensitive, exact match).
pub fn is_edit_class_utf16(class_name: &[u16]) -> bool {
    EDIT_PASSWORD_CLASSES
        .iter()
        .any(|&expected| matches_ascii_ci(class_name, expected))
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
/// - Any other class -> `HwndEditKind::Other`.
pub fn classify_edit_kind(class_name: &[u16], style: u32) -> HwndEditKind {
    if is_richedit_class_utf16(class_name) {
        if (style & ES_PASSWORD_STYLE) != 0 {
            HwndEditKind::Password
        } else if style != 0 {
            HwndEditKind::RichEditNonPassword
        } else {
            HwndEditKind::Other
        }
    } else if matches_ascii_ci(class_name, "edit") {
        if (style & ES_PASSWORD_STYLE) != 0 {
            HwndEditKind::Password
        } else {
            HwndEditKind::Other
        }
    } else {
        HwndEditKind::Other
    }
}

/// Checks whether a TSF selection/composition range has a sensitive `GUID_PROP_INPUTSCOPE`
/// application property (`ITfContext::GetAppProperty`) or an `ITfInputScope` whose query
/// fails or exceeds `MAX_INPUT_SCOPES` (256).
///
/// Fail-closed on unexpected `GetAppProperty`/`GetValue` errors (`allow_e_fail` only relaxes
/// `E_FAIL` on the initial `GetValue` call for confirmed `HwndEditKind::RichEditNonPassword`;
/// `GetAppProperty` `E_FAIL` and ANY error on the collapsed re-query unconditionally fail
/// closed), non-empty non-`IUnknown` `VARIANT` values, range-collapse errors, failed casts,
/// failed `GetInputScopes`, null pointers for non-zero counts, or counts above 256.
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

    // SAFETY: caller contract; `_guard` frees `scopes` on every exit path including unwind.
    unsafe {
        let prop = match ctx.GetAppProperty(&GUID_PROP_INPUTSCOPE) {
            Ok(p) => p,
            Err(e) => return get_app_property_err_is_sensitive(e.code().0),
        };
        let value = match prop.GetValue(ec, range) {
            Ok(v) => v,
            Err(e) => return get_value_err_is_sensitive(e.code().0, allow_e_fail),
        };
        let value = if value.is_empty() {
            // `VT_EMPTY` / `S_FALSE` on a non-empty range can indicate multiple property values
            // across the selection; collapse to `TF_ANCHOR_START` and re-query before allowing.
            let is_empty_range = match range.IsEmpty(ec) {
                Ok(b) => b.as_bool(),
                Err(_) => return true,
            };
            if is_empty_range {
                return false;
            }
            let Ok(collapsed) = range.Clone() else {
                return true;
            };
            if collapsed.Collapse(ec, TF_ANCHOR_START).is_err() {
                return true;
            }
            // Collapsed re-query unconditionally fails closed on ANY error (never relaxed by
            // `allow_e_fail` or `E_NOTIMPL`, because the initial `GetValue` already succeeded).
            let Ok(re_val) = prop.GetValue(ec, &collapsed) else {
                return true;
            };
            if re_val.is_empty() {
                return false;
            }
            re_val
        } else {
            value
        };

        // A non-empty VARIANT was stored in `GUID_PROP_INPUTSCOPE`: strictly fail closed if it
        // cannot be extracted as `IUnknown` or cast to `ITfInputScope`.
        let Ok(unknown) = windows_core::IUnknown::try_from(&value) else {
            return true;
        };
        let Ok(scope) = unknown.cast::<ITfInputScope>() else {
            return true;
        };
        let mut scopes: *mut InputScope = std::ptr::null_mut();
        let mut n = 0u32;
        let rc = scope.GetInputScopes(&mut scopes, &mut n);
        let _guard = CoTaskMemGuard(scopes);
        if rc.is_err() || (n as usize) > MAX_INPUT_SCOPES || (n > 0 && scopes.is_null()) {
            return true;
        }
        if n == 0 {
            return false;
        }
        let slice = std::slice::from_raw_parts(scopes, n as usize);
        slice.iter().any(|s| is_sensitive_input_scope(s.0))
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
    // SAFETY: caller contract; read-only TSF COM queries.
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn get_input_scopes_error_or_over_256_fails_closed() {
        assert!(scopes_blocked(Err(())), "GetInputScopes error must fail closed");
        let ok_256 = vec![0i32; MAX_INPUT_SCOPES];
        assert!(!scopes_blocked(Ok(&ok_256)), "exactly 256 non-sensitive scopes allowed");
        let bad_257 = vec![0i32; MAX_INPUT_SCOPES + 1];
        assert!(scopes_blocked(Ok(&bad_257)), "257 scopes (> 256) must fail closed");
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
        }
        assert!(is_app_blocked(None), "unknown exe must fail closed");
        assert!(is_app_blocked(Some("")), "empty exe must fail closed");
        assert!(!is_app_blocked(Some("notepad.exe")));
        assert!(!is_app_blocked(Some("discord.exe")));
    }

    #[test]
    fn edit_and_richedit_classes_match_and_truncation_is_rejected() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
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
            let mut buf = [0u16; CLASS_NAME_BUF_LEN];
            buf[..utf16.len()].copy_from_slice(&utf16);
            assert!(
                class_buf_is_edit(&buf, utf16.len() as i32),
                "{cls} in 64-unit buffer must match"
            );
        }

        for other in ["", "Edit2", "RichEdit30W", "RichEditD2DPT2", "Chrome_WidgetWin_1", "Static", "\u{FF25}dit"] {
            let utf16 = w(other);
            assert!(!is_edit_class_utf16(&utf16), "{other} must NOT match Edit/RichEdit");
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
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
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

        // Non-Edit classes: always Other regardless of style bits (0x0020 is class-specific).
        for cls in [
            "",
            "Edit2",
            "RichEdit30W",
            "RichEditD2DPT2",
            "Chrome_WidgetWin_1",
            "Static",
            "\u{FF25}dit",
            "\u{FF32}ichEditD2DPT",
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
    }

    #[test]
    fn get_app_property_and_get_value_err_classification_matrix() {
        const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
        const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
        const TF_E_NOLOCK: i32 = 0x8004_0201u32 as i32;
        const S_FALSE: i32 = 0x0000_0001;

        // GetAppProperty: S_OK (Error::empty() from S_FALSE+NULL) and E_NOTIMPL -> absent (false).
        // E_FAIL and all other errors MUST stay fail-closed (true).
        assert!(!get_app_property_err_is_sensitive(HRESULT_S_OK));
        assert!(!get_app_property_err_is_sensitive(HRESULT_E_NOTIMPL));
        for hr in [HRESULT_E_FAIL, E_ACCESSDENIED, E_OUTOFMEMORY, TF_E_NOLOCK, S_FALSE] {
            assert!(
                get_app_property_err_is_sensitive(hr),
                "GetAppProperty error 0x{:08x} must fail closed",
                hr as u32
            );
        }

        // GetValue with allow_e_fail == false (Other / default):
        // only E_NOTIMPL -> absent (false); E_FAIL and all other Err codes (incl. S_OK) fail closed.
        assert!(!get_value_err_is_sensitive(HRESULT_E_NOTIMPL, false));
        for hr in [HRESULT_S_OK, HRESULT_E_FAIL, E_ACCESSDENIED, E_OUTOFMEMORY, TF_E_NOLOCK, S_FALSE] {
            assert!(
                get_value_err_is_sensitive(hr, false),
                "GetValue(allow_e_fail=false) error 0x{:08x} must fail closed",
                hr as u32
            );
        }

        // GetValue with allow_e_fail == true (verified RichEditNonPassword):
        // E_NOTIMPL and E_FAIL -> absent (false); all other Err codes STILL fail closed.
        assert!(!get_value_err_is_sensitive(HRESULT_E_NOTIMPL, true));
        assert!(!get_value_err_is_sensitive(HRESULT_E_FAIL, true));
        for hr in [HRESULT_S_OK, E_ACCESSDENIED, E_OUTOFMEMORY, TF_E_NOLOCK, S_FALSE] {
            assert!(
                get_value_err_is_sensitive(hr, true),
                "GetValue(allow_e_fail=true) error 0x{:08x} must still fail closed",
                hr as u32
            );
        }
    }
}
