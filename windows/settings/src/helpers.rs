//! Non-UI backend helpers for `shanjie-settings`: token self-check, mutex naming,
//! closed-world CLI allowlist, ACG manifest date scanner, running-app enumerator,
//! AppProfile validation, DWORD allowlist validation, and standalone clear-learning dialog.

use crate::updater::{UpdateState, UpdateStatus};
use shanjie_win_proto::ids::IDS;
use shanjie_win_proto::settings::{
    self, APP_PROFILES_MAX, FUZZY_ALL_MASK, HALF_PUNCT_ALL_MASK, VAL_ABBREVIATION, VAL_BROWSER_FIRST_SYLLABLE, VAL_CANDIDATE_VERTICAL, VAL_CJK_SPACING, VAL_DEMOTE_SENSITIVE, VAL_DIAG_LOG,
    VAL_ENGLISH, VAL_ENGLISH_KEY_ORDER, VAL_ENGLISH_OVERWRITE, VAL_ENGLISH_REVERSAL_GUARD, VAL_FUZZY_FLAGS, VAL_HALF_PUNCT, VAL_HALF_PUNCT_MASK, VAL_KEY_SCHEME, VAL_LAYOUT, VAL_PACK_ACG,
    VAL_PACK_BEAUTY, VAL_PACK_IT, VAL_PACK_MEME, VAL_PACK_QUOTES, VAL_PREDICTION, VAL_PROFILE_MODE, VAL_PUNCT_LAYOUT, VAL_RERANK, VAL_RERANK_LEVEL, VAL_TONE3_SANDHI,
};
use shanjie_win_proto::{ClientConfig, LEARNING_STATUS_CANNOT_SAVE, LEARNING_STATUS_UNAVAILABLE};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// `SECURITY_MANDATORY_MEDIUM_RID`, kept portable for unit tests on every platform.
#[cfg_attr(not(windows), allow(dead_code))]
pub const MEDIUM_RID: u32 = 0x2000;

/// Pure self-check predicate (W1-01): `shanjie-settings.exe` runs ONLY as a plain unpackaged Medium desktop user.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn self_check_ok(integrity: u32, is_app_container: bool, restricted: bool, elevated: bool, session: u32, is_service: bool, has_package: bool) -> bool {
    integrity == MEDIUM_RID && !is_app_container && !restricted && !elevated && session != 0 && !is_service && !has_package
}

/// Single-instance mutex name scoped to build identity, user SID and logon session (settings GUI).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}settings-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Independent single-instance mutex name for `--check-update` (never blocks or wakes settings GUI, W9-04, W12 S7).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn updater_mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}updater-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Independent single-instance mutex name for `--clear-learning` (WIN-W12 S4, S7).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn clear_learning_mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}clear-learning-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Independent single-instance mutex name for `--open-update` (WIN-W12 S5, S7).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn open_update_mutex_name(user_sid: &str, session: u32) -> String {
    format!(r"Local\{}open-update-{user_sid}-{session}", IDS.pipe_prefix)
}

/// Closed-world CLI dispatch mode (WIN-W12 S4, S5): rejects any unknown or extra argument.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliMode {
    Gui,
    CheckUpdate,
    ClearLearning,
    OpenUpdate,
}

/// Parses CLI arguments (without argv[0]) strictly against the closed allowlist (WIN-W12 S4, S5).
/// Any unknown or extra argument returns `None` and exits non-zero with zero side effect.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_cli_mode(args: &[String]) -> Option<CliMode> {
    match args {
        [] => Some(CliMode::Gui),
        [a] if a == "--check-update" => Some(CliMode::CheckUpdate),
        [a] if a == "--clear-learning" => Some(CliMode::ClearLearning),
        [a] if a == "--open-update" => Some(CliMode::OpenUpdate),
        _ => None,
    }
}

pub(crate) const fn product_name() -> &'static str {
    if cfg!(feature = "release-ids") {
        "善解輸入法"
    } else {
        "善解輸入法（開發版）"
    }
}

pub(crate) const fn window_title_str() -> &'static str {
    if cfg!(feature = "release-ids") {
        "善解輸入法設定"
    } else {
        "善解輸入法（開發版）設定"
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn memory_status_text(host_cfg: Option<ClientConfig>) -> &'static str {
    match host_cfg {
        Some(c) if c.learning_status_flags & LEARNING_STATUS_UNAVAILABLE != 0 => "選字記憶狀態：尚未啟用持久化（目前僅於本次工作階段暫存）。",
        Some(c) if c.learning_status_flags & LEARNING_STATUS_CANNOT_SAVE != 0 => "選字記憶狀態：上次儲存失敗，請檢查本機存取權限。",
        Some(_) => "選字記憶狀態：運作正常。",
        None => "選字記憶狀態：尚未連線到善解輸入法常駐程序。",
    }
}

// ---- ACG manifest (`<install_dir>\data\packs\acg.json`) bounded reader & ISO-8601 UTC parser ----

pub(crate) const ACG_JSON_MAX_BYTES: usize = 64 * 1024;
const JSON_MAX_DEPTH: usize = 32;

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn read_acg_data_date_from_path(path: &Path) -> Option<String> {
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
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_iso8601_utc_date(s: &str) -> Option<String> {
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

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_acg_data_date_from_json(text: &str) -> Option<String> {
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

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn update_status_text(st: &UpdateState, checking: bool) -> String {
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

/// Whether the host's loaded small model supports both conservative (bit 0) and aggressive (bit 2)
/// semantic rerank levels (`(mask & 0b101) == 0b101`).
pub(crate) fn rerank_level_enabled_by_host(host_cfg: Option<ClientConfig>) -> bool {
    host_cfg.is_some_and(|c| (c.rerank_levels_mask & 0b101) == 0b101)
}

/// Whether the 3-level semantic rerank strength control is enabled (WIN-W5 §1.4):
/// requires `DemoteSensitive`, `Rerank`, and a loaded small model reporting both conservative (bit0)
/// and aggressive (bit2) levels in `ClientConfig.rerank_levels_mask` (`(mask & 0b101) == 0b101`).
#[cfg(test)]
pub(crate) fn rerank_level_control_enabled(demote_sensitive: bool, rerank: bool, host_cfg: Option<ClientConfig>) -> bool {
    demote_sensitive && rerank && rerank_level_enabled_by_host(host_cfg)
}

/// Validates and inserts/updates an `AppProfiles` entry while enforcing the 256-entry cap and
/// ASCII `[A-Za-z0-9._-]` basename constraint (WIN-W5 §1.4, F9).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn validate_and_upsert_app_profile(map: &mut BTreeMap<String, u8>, raw: &str, mode: u8) -> Result<String, &'static str> {
    let Some(clean) = settings::sanitize_app_profile_name(raw.trim()) else {
        return Err("請輸入合法檔名（例如 notepad.exe，僅限英數與 . _ -）。");
    };
    if !map.contains_key(&clean) && map.len() >= APP_PROFILES_MAX {
        return Err("已達上限（256 筆），請先移除既有項目。");
    }
    map.insert(clean.clone(), mode.min(1));
    Ok(clean)
}

/// Allowlists and clamps every `VAL_*` setting stored directly under `HKCU\<IDS.settings_key>`.
/// Rejects arbitrary registry value names (including `Update*` keys which live under `Update\`).
pub(crate) fn validate_settings_dword(val_name: &str, value: u32) -> Option<u32> {
    match val_name {
        // Booleans (`0 | 1`)
        VAL_HALF_PUNCT
        | VAL_PREDICTION
        | VAL_BROWSER_FIRST_SYLLABLE
        | VAL_ABBREVIATION
        | VAL_ENGLISH
        | VAL_ENGLISH_REVERSAL_GUARD
        | VAL_ENGLISH_KEY_ORDER
        | VAL_ENGLISH_OVERWRITE
        | VAL_CJK_SPACING
        | VAL_DEMOTE_SENSITIVE
        | VAL_RERANK
        | VAL_PACK_ACG
        | VAL_PACK_QUOTES
        | VAL_PACK_IT
        | VAL_PACK_MEME
        | VAL_PACK_BEAUTY
        | VAL_TONE3_SANDHI
        | VAL_CANDIDATE_VERTICAL
        | VAL_DIAG_LOG => Some(u32::from(value != 0)),
        // 2-choice enums (`0..=1`)
        VAL_KEY_SCHEME | VAL_LAYOUT | VAL_PUNCT_LAYOUT => Some(value.min(1)),
        // 3-choice enums (`0..=2`)
        VAL_PROFILE_MODE | VAL_RERANK_LEVEL => Some(value.min(2)),
        // Bitmasks
        VAL_HALF_PUNCT_MASK => Some(value & HALF_PUNCT_ALL_MASK),
        VAL_FUZZY_FLAGS => Some(value & FUZZY_ALL_MASK),
        _ => None,
    }
}

/// Normalizes bare LF line endings to CRLF without doubling existing CRLF sequences.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn normalize_crlf(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 64);
    let mut prev_cr = false;
    for ch in s.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
        }
        out.push(ch);
        prev_cr = ch == '\r';
    }
    out
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::clear_offline;
    use crate::pipe::{self, ClearPipeResult};
    use crate::token::{self, Facts};
    use std::collections::BTreeSet;
    use std::ffi::c_void;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;
    use windows::core::{w, BOOL, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM};
    use windows::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Security::TOKEN_QUERY;
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Controls::{
        InitCommonControlsEx, TaskDialog, TaskDialogIndirect, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDCBF_OK_BUTTON,
        TDF_ALLOW_DIALOG_CANCELLATION,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, GetSystemMetrics, GetWindowThreadProcessId, IsIconic, IsWindowVisible, LoadImageW, SetForegroundWindow, ShowWindow, HICON, IDCANCEL, IDYES, IMAGE_ICON,
        LR_DEFAULTCOLOR, LR_SHARED, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SYSTEM_METRICS_INDEX,
    };

    pub(crate) fn self_check(f: &token::Facts) -> bool {
        self_check_ok(
            f.integrity,
            f.app_container.is_some(),
            f.restricted,
            f.elevated,
            f.session,
            token::is_service_account(&f.user),
            token::has_package(),
        )
    }

    pub(crate) fn window_title() -> PCWSTR {
        if cfg!(feature = "release-ids") {
            w!("善解輸入法設定")
        } else {
            w!("善解輸入法（開發版）設定")
        }
    }

    pub(crate) fn exe_path() -> Option<PathBuf> {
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

    pub(crate) fn read_acg_data_date() -> Option<String> {
        let exe = exe_path()?;
        let install_dir = exe.parent()?;
        read_acg_data_date_from_path(&install_dir.join("data").join("packs").join("acg.json"))
    }

    struct EnumRunningCtx<'a> {
        me: &'a Facts,
        own_pid: u32,
        names: BTreeSet<String>,
        path_buf: Vec<u16>,
    }

    unsafe extern "system" fn enum_running_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        crate::guard::run(windows::Win32::Foundation::TRUE, || {
            if lparam.0 == 0 {
                return windows::Win32::Foundation::TRUE;
            }
            // SAFETY: pointer to stack-local `EnumRunningCtx` alive for the entire synchronous `EnumWindows` call.
            let ctx = unsafe { &mut *(lparam.0 as *mut EnumRunningCtx<'_>) };
            if ctx.names.len() >= APP_PROFILES_MAX {
                return windows::Win32::Foundation::TRUE;
            }
            // SAFETY: plain read-only window visibility / PID query; never sends messages to other windows.
            unsafe {
                if !IsWindowVisible(hwnd).as_bool() {
                    return windows::Win32::Foundation::TRUE;
                }
                let mut pid = 0u32;
                let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == 0 || pid == ctx.own_pid {
                    return windows::Win32::Foundation::TRUE;
                }
                let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                    return windows::Win32::Foundation::TRUE;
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
            windows::Win32::Foundation::TRUE
        })
    }

    /// Enumerates sorted lowercase exe basenames of visible top-level windows belonging to the same user & session
    /// without using `IFileOpenDialog` or sending messages to other windows (WIN-W5 §1.4).
    pub(crate) fn enumerate_same_user_running_apps(me: &Facts) -> Vec<String> {
        // SAFETY: plain query.
        let own_pid = unsafe { GetCurrentProcessId() };
        let mut ctx = EnumRunningCtx { me, own_pid, names: BTreeSet::new(), path_buf: vec![0u16; 32_768] };
        // SAFETY: synchronous `EnumWindows` with stack-local `ctx`.
        unsafe {
            let _ = EnumWindows(Some(enum_running_proc), LPARAM((&mut ctx as *mut EnumRunningCtx<'_>) as isize));
        }
        ctx.names.into_iter().collect()
    }

    /// Runs the ComCtl v6 `TaskDialogIndirect` confirmation (default button = Cancel) and clears learned
    /// choice memory ONLY on explicit user confirmation (WIN-W4 §1.2, WIN-W12 S4).
    pub(crate) fn run_clear_learning_dialog(owner: Option<HWND>, me: &token::Facts) -> bool {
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
        // SAFETY: ComCtl v6 `TaskDialogIndirect` with static NUL-terminated strings and live `buttons`.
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
        // SAFETY: feedback TaskDialog with static NUL-terminated strings.
        unsafe {
            let _ = TaskDialog(owner, None, window_title(), heading, body, TDCBF_OK_BUTTON, PCWSTR::null(), None);
        }
        cleared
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

    /// Finds an existing WinUI 3 settings window (`WinUIDesktopWin32WindowClass` with matching title
    /// and verified executable path) and restores/foregrounds it.
    pub(crate) fn activate_existing_gui_window() {
        let Some(self_exe) = exe_path() else { return };
        let self_exe_w: Vec<u16> = self_exe.as_os_str().encode_wide().collect();
        // SAFETY: plain PID query.
        let own_pid = unsafe { GetCurrentProcessId() };
        let mut path_buf = vec![0u16; 32_768];
        let mut prev: Option<HWND> = None;

        for _ in 0..256 {
            // SAFETY: static NUL-terminated class name and window title.
            let Ok(hwnd) = (unsafe {
                FindWindowExW(None, prev, w!("WinUIDesktopWin32WindowClass"), window_title())
            }) else {
                break;
            };
            if hwnd.0.is_null() {
                break;
            }
            prev = Some(hwnd);

            let mut pid = 0u32;
            // SAFETY: valid hwnd and out pointer.
            unsafe {
                let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == 0 || pid == own_pid {
                continue;
            }
            // SAFETY: query-only process handle, closed below.
            let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
                continue;
            };
            let mut len = path_buf.len() as u32;
            // SAFETY: `path_buf` holds `len` UTF-16 code units.
            let same_exe = unsafe {
                QueryFullProcessImageNameW(proc_h, PROCESS_NAME_WIN32, PWSTR(path_buf.as_mut_ptr()), &mut len).is_ok()
                    && len > 0
                    && CompareStringOrdinal(&path_buf[..(len as usize).min(path_buf.len())], &self_exe_w, true) == CSTR_EQUAL
            };
            // SAFETY: opened above.
            unsafe {
                let _ = CloseHandle(proc_h);
            }
            if same_exe {
                // SAFETY: brings existing verified settings window forward.
                unsafe {
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    } else {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    }
                    let _ = SetForegroundWindow(hwnd);
                }
                break;
            }
        }
    }

    pub(crate) fn open_website(hwnd: Option<HWND>) -> bool {
        // SAFETY: hardcoded official HTTPS URL.
        let h = unsafe { ShellExecuteW(hwnd, w!("open"), w!("https://bopomola.dev/"), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        (h.0 as isize) > 32
    }
}

#[cfg(windows)]
pub(crate) use win::{
    activate_existing_gui_window, enumerate_same_user_running_apps, load_shared_app_icon, open_website, read_acg_data_date, run_clear_learning_dialog, self_check, set_immersive_dark_mode,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_check_rejects_elevated_non_medium_ac_restricted_service_session0_packaged() {
        assert!(self_check_ok(MEDIUM_RID, false, false, false, 1, false, false));
        assert!(!self_check_ok(0x3000, false, false, true, 1, false, false), "elevated High refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, true, 1, false, false), "elevated Medium refused");
        assert!(!self_check_ok(0x1000, false, false, false, 1, false, false), "Low integrity refused");
        assert!(!self_check_ok(MEDIUM_RID, true, false, false, 1, false, false), "AppContainer refused");
        assert!(!self_check_ok(MEDIUM_RID, false, true, false, 1, false, false), "restricted refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, false, 0, false, false), "session 0 refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, false, 1, true, false), "service account refused");
        assert!(!self_check_ok(MEDIUM_RID, false, false, false, 1, false, true), "packaged refused");
    }

    #[test]
    fn mutex_name_tracks_build_identity() {
        let prefix = if cfg!(feature = "release-ids") { "shanjie-" } else { "shanjie-dev-" };
        let m_gui = mutex_name("S-1-5-21-1-2-3-1001", 2);
        let m_upd = updater_mutex_name("S-1-5-21-1-2-3-1001", 2);
        let m_clr = clear_learning_mutex_name("S-1-5-21-1-2-3-1001", 2);
        let m_opn = open_update_mutex_name("S-1-5-21-1-2-3-1001", 2);
        assert_eq!(m_gui, format!(r"Local\{prefix}settings-S-1-5-21-1-2-3-1001-2"));
        assert_eq!(m_upd, format!(r"Local\{prefix}updater-S-1-5-21-1-2-3-1001-2"));
        assert_eq!(m_clr, format!(r"Local\{prefix}clear-learning-S-1-5-21-1-2-3-1001-2"));
        assert_eq!(m_opn, format!(r"Local\{prefix}open-update-S-1-5-21-1-2-3-1001-2"));
        let all = [&m_gui, &m_upd, &m_clr, &m_opn];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j], "all 4 single-instance mutexes must be distinct");
            }
        }
    }

    #[test]
    fn cli_mode_allowlist_accepts_only_four_modes_and_rejects_extra_or_unknown() {
        assert_eq!(parse_cli_mode(&[]), Some(CliMode::Gui));
        assert_eq!(parse_cli_mode(&["--check-update".to_owned()]), Some(CliMode::CheckUpdate));
        assert_eq!(parse_cli_mode(&["--clear-learning".to_owned()]), Some(CliMode::ClearLearning));
        assert_eq!(parse_cli_mode(&["--open-update".to_owned()]), Some(CliMode::OpenUpdate));

        for bad in [
            vec!["--check-update".to_owned(), "--extra".to_owned()],
            vec!["--clear-learning".to_owned(), "--yes".to_owned()],
            vec!["--open-update".to_owned(), "https://evil.example".to_owned()],
            vec!["--other".to_owned()],
            vec!["--CLEAR-LEARNING".to_owned()],
            vec!["".to_owned()],
            vec!["--open-update".to_owned(), "--clear-learning".to_owned()],
        ] {
            assert_eq!(parse_cli_mode(&bad), None, "unexpected args {bad:?} must be rejected");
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
