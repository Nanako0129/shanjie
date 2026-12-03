//! Anti-symlink HKCU settings reader and writer for `shanjie-settings.exe` (WIN-W1 §1.4, W1-03).
//!
//! Opens `HKCU` via `RegOpenCurrentUser`, traverses every subkey layer using `REG_OPTION_OPEN_LINK`,
//! and rejects any layer carrying a `SymbolicLinkValue` of type `REG_LINK` before reading or writing.

use crate::updater::{UpdateState, UpdateStatus};
use shanjie_win_proto::ids::IDS;
use shanjie_win_proto::settings::{self, Settings};
use shanjie_win_proto::winres::parse_version;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenCurrentUser, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, KEY_CREATE_SUB_KEY, KEY_QUERY_VALUE,
    KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_CREATE_KEY_DISPOSITION, REG_DWORD, REG_LINK, REG_OPENED_EXISTING_KEY, REG_OPTION_NON_VOLATILE, REG_OPTION_OPEN_LINK, REG_QWORD, REG_SAM_FLAGS,
    REG_SZ, REG_VALUE_TYPE,
};

const MAX_ENUM_VALUES: u32 = 2048;

pub struct RegKey(pub HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: handle opened by this module, closed once.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn open_hkcu(sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let mut h = HKEY::default();
    // SAFETY: valid out pointer; closed by `RegKey`.
    let rc = unsafe { RegOpenCurrentUser(sam.0, &mut h) };
    if rc == ERROR_SUCCESS {
        Ok(RegKey(h))
    } else {
        Err(rc.0)
    }
}

pub fn is_symlink(h: HKEY) -> bool {
    let mut ty = REG_VALUE_TYPE::default();
    let mut cb = 0u32;
    // SAFETY: `h` opened with `KEY_QUERY_VALUE`; querying only type and size.
    let rc = unsafe { RegQueryValueExW(h, w!("SymbolicLinkValue"), None, Some(&mut ty), None, Some(&mut cb)) };
    (rc == ERROR_SUCCESS || rc == ERROR_MORE_DATA) && ty == REG_LINK
}

pub fn open_layer_nolink(parent: HKEY, layer: &str, sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let wname = wide_nul(layer);
    let mut h = HKEY::default();
    // SAFETY: `REG_OPTION_OPEN_LINK` opens a symlink key itself rather than following it.
    let rc = unsafe { RegOpenKeyExW(parent, PCWSTR(wname.as_ptr()), Some(REG_OPTION_OPEN_LINK.0), sam | KEY_QUERY_VALUE, &mut h) };
    if rc != ERROR_SUCCESS {
        return Err(rc.0);
    }
    let key = RegKey(h);
    if is_symlink(key.0) {
        return Err(ERROR_ACCESS_DENIED.0);
    }
    Ok(key)
}

/// Opens a `\`-separated path layer by layer without following any `REG_LINK`.
pub fn open_path_nolink(root: HKEY, subkey_path: &str, final_sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let layers: Vec<&str> = subkey_path.split('\\').collect();
    if layers.is_empty() || layers.iter().any(|s| s.is_empty()) {
        return Err(ERROR_PATH_NOT_FOUND.0);
    }
    let mut cur: Option<RegKey> = None;
    let last = layers.len() - 1;
    for (i, layer) in layers.iter().enumerate() {
        let parent = cur.as_ref().map_or(root, |k| k.0);
        let sam = if i == last { final_sam } else { KEY_QUERY_VALUE };
        cur = Some(open_layer_nolink(parent, layer, sam)?);
    }
    cur.ok_or(ERROR_PATH_NOT_FOUND.0)
}

/// Opens or creates `subkey_path` layer by layer without following any `REG_LINK`.
/// Refuses to traverse or write through any existing `REG_LINK` layer (including closing a TOCTOU race
/// if another process created a link between open and create).
pub fn create_or_open_path_nolink(root: HKEY, subkey_path: &str, final_sam: REG_SAM_FLAGS) -> Result<RegKey, u32> {
    let layers: Vec<&str> = subkey_path.split('\\').collect();
    if layers.is_empty() || layers.iter().any(|s| s.is_empty()) {
        return Err(ERROR_PATH_NOT_FOUND.0);
    }
    let mut cur: Option<RegKey> = None;
    let last = layers.len() - 1;
    for (i, layer) in layers.iter().enumerate() {
        let parent = cur.as_ref().map_or(root, |k| k.0);
        let sam = if i == last { final_sam | KEY_QUERY_VALUE } else { KEY_QUERY_VALUE | KEY_CREATE_SUB_KEY };
        match open_layer_nolink(parent, layer, sam) {
            Ok(k) => cur = Some(k),
            Err(rc) if rc == ERROR_FILE_NOT_FOUND.0 || rc == ERROR_PATH_NOT_FOUND.0 => {
                let wname = wide_nul(layer);
                let mut h = HKEY::default();
                let mut disp = REG_CREATE_KEY_DISPOSITION::default();
                // SAFETY: `wname` is NUL-terminated; `h` closed by `RegKey`.
                let crc = unsafe { RegCreateKeyExW(parent, PCWSTR(wname.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, sam, None, &mut h, Some(&mut disp)) };
                if crc != ERROR_SUCCESS {
                    return Err(crc.0);
                }
                let created = RegKey(h);
                if disp == REG_OPENED_EXISTING_KEY {
                    // Another process raced us: close and re-open strictly via `REG_OPTION_OPEN_LINK` to reject links.
                    drop(created);
                    cur = Some(open_layer_nolink(parent, layer, sam)?);
                } else {
                    if is_symlink(created.0) {
                        return Err(ERROR_ACCESS_DENIED.0);
                    }
                    cur = Some(created);
                }
            }
            Err(rc) => return Err(rc),
        }
    }
    cur.ok_or(ERROR_PATH_NOT_FOUND.0)
}

fn query_dword(key: HKEY, name: &str) -> (u32, u32) {
    let wname = wide_nul(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut data = 0u32;
    let mut cb = std::mem::size_of::<u32>() as u32;
    // SAFETY: `data` is 4 bytes; `wname` is NUL-terminated.
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(wname.as_ptr()), None, Some(&mut ty), Some((&mut data as *mut u32).cast::<u8>()), Some(&mut cb)) };
    if rc != ERROR_SUCCESS {
        return (rc.0, 0);
    }
    if ty != REG_DWORD || cb != 4 {
        return (ERROR_UNSUPPORTED_TYPE.0, 0);
    }
    (ERROR_SUCCESS.0, data)
}

fn read_app_profiles(settings_key: HKEY) -> Vec<(String, u32)> {
    let Ok(sub) = open_layer_nolink(settings_key, settings::SUBKEY_APP_PROFILES, KEY_READ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut name_buf = vec![0u16; 256];
    for idx in 0..MAX_ENUM_VALUES {
        let mut name_len = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut data = 0u32;
        let mut data_len = std::mem::size_of::<u32>() as u32;
        // SAFETY: live buffers and out pointers.
        let rc = unsafe {
            RegEnumValueW(
                sub.0,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut ty),
                Some((&mut data as *mut u32).cast::<u8>()),
                Some(&mut data_len),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_SUCCESS && ty == REG_DWORD.0 && data_len == 4 {
            out.push((String::from_utf16_lossy(&name_buf[..name_len as usize]), data));
        }
    }
    out
}

pub fn read_settings_under(root: HKEY, subkey_path: &str) -> Settings {
    let Ok(key) = open_path_nolink(root, subkey_path, KEY_READ) else {
        return Settings::default();
    };
    let profiles = read_app_profiles(key.0);
    Settings::from_lookup(
        |name| {
            let (rc, data) = query_dword(key.0, name);
            (rc == ERROR_SUCCESS.0).then_some(data)
        },
        profiles,
    )
}

pub fn write_dword_under(root: HKEY, subkey_path: &str, name: &str, value: u32) -> Result<(), u32> {
    let key = create_or_open_path_nolink(root, subkey_path, KEY_SET_VALUE)?;
    let wname = wide_nul(name);
    let bytes = value.to_le_bytes();
    // SAFETY: NUL-terminated name and 4-byte DWORD slice.
    let rc = unsafe { RegSetValueExW(key.0, PCWSTR(wname.as_ptr()), None, REG_DWORD, Some(&bytes)) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(rc.0)
    }
}

/// Reads current settings from `HKCU\<IDS.settings_key>` without following symlinks.
pub fn read_settings() -> Settings {
    match open_hkcu(KEY_READ) {
        Ok(hkcu) => read_settings_under(hkcu.0, IDS.settings_key),
        Err(_) => Settings::default(),
    }
}

/// Writes one `REG_DWORD` value to `HKCU\<IDS.settings_key>` without following symlinks.
pub fn write_dword(name: &str, value: u32) -> Result<(), u32> {
    let hkcu = open_hkcu(KEY_READ | KEY_WRITE)?;
    write_dword_under(hkcu.0, IDS.settings_key, name, value)
}

/// Writes one entry to `HKCU\<IDS.settings_key>\AppProfiles` without following symlinks (`mode` must be `0` or `1`).
pub fn write_app_profile(name: &str, mode: u8) -> Result<(), u32> {
    if mode > 1 {
        return Err(ERROR_ACCESS_DENIED.0);
    }
    let Some(clean) = settings::sanitize_app_profile_name(name) else {
        return Err(ERROR_ACCESS_DENIED.0);
    };
    let hkcu = open_hkcu(KEY_READ | KEY_WRITE)?;
    let subkey = format!(r"{}\{}", IDS.settings_key, settings::SUBKEY_APP_PROFILES);
    write_dword_under(hkcu.0, &subkey, &clean, u32::from(mode))
}

/// Deletes one entry from `HKCU\<IDS.settings_key>\AppProfiles` without following symlinks.
pub fn delete_app_profile(name: &str) -> Result<(), u32> {
    let Some(clean) = settings::sanitize_app_profile_name(name) else {
        return Err(ERROR_ACCESS_DENIED.0);
    };
    let hkcu = open_hkcu(KEY_READ | KEY_WRITE)?;
    let subkey = format!(r"{}\{}", IDS.settings_key, settings::SUBKEY_APP_PROFILES);
    let key = open_path_nolink(hkcu.0, &subkey, KEY_SET_VALUE)?;
    let wname = wide_nul(&clean);
    // SAFETY: NUL-terminated sanitized value name.
    let rc = unsafe { RegDeleteValueW(key.0, PCWSTR(wname.as_ptr())) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(rc.0)
    }
}

/// Reads Windows light/dark app theme (`true` = dark mode).
#[allow(dead_code)]
pub fn is_dark_mode() -> bool {
    let Ok(hkcu) = open_hkcu(KEY_READ) else { return false };
    let Ok(key) = open_path_nolink(hkcu.0, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", KEY_READ) else {
        return false;
    };
    let (rc, data) = query_dword(key.0, "AppsUseLightTheme");
    rc == ERROR_SUCCESS.0 && data == 0
}

// ---- Update subkey (`HKCU\<IDS.settings_key>\Update`, anti-symlink, NEVER stores URLs, W9-02) ----

pub const SUBKEY_UPDATE: &str = "Update";
pub const VAL_UPDATE_AUTO_CHECK: &str = "UpdateAutoCheck";
pub const VAL_UPDATE_NOTIFY: &str = "UpdateNotify";
pub const VAL_UPDATE_LAST_CHECK: &str = "UpdateLastCheck";
pub const VAL_UPDATE_STATUS: &str = "UpdateStatus";
pub const VAL_UPDATE_AVAILABLE_VERSION: &str = "UpdateAvailableVersion";
pub const VAL_UPDATE_CHECKED_BY_VERSION: &str = "UpdateCheckedByVersion";

fn query_qword(key: HKEY, name: &str) -> (u32, u64) {
    let wname = wide_nul(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut data = 0u64;
    let mut cb = std::mem::size_of::<u64>() as u32;
    // SAFETY: `data` is 8 bytes; `wname` is NUL-terminated.
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(wname.as_ptr()), None, Some(&mut ty), Some((&mut data as *mut u64).cast::<u8>()), Some(&mut cb)) };
    if rc != ERROR_SUCCESS {
        return (rc.0, 0);
    }
    if ty != REG_QWORD || cb != 8 {
        return (ERROR_UNSUPPORTED_TYPE.0, 0);
    }
    (ERROR_SUCCESS.0, data)
}

fn query_sz_bounded(key: HKEY, name: &str, max_bytes: u32) -> Option<String> {
    let wname = wide_nul(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut cb = 0u32;
    // SAFETY: querying value type and byte length first.
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(wname.as_ptr()), None, Some(&mut ty), None, Some(&mut cb)) };
    if rc != ERROR_SUCCESS || ty != REG_SZ || cb == 0 || cb > max_bytes || cb % 2 != 0 {
        return None;
    }
    let mut buf = vec![0u16; (cb / 2) as usize];
    // SAFETY: `buf` holds `cb` bytes.
    let rc2 = unsafe { RegQueryValueExW(key, PCWSTR(wname.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr().cast::<u8>()), Some(&mut cb)) };
    if rc2 != ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf16(&buf).ok()
}

fn write_qword_key(key: HKEY, name: &str, val: u64) -> Result<(), u32> {
    let wname = wide_nul(name);
    let bytes = val.to_le_bytes();
    // SAFETY: 8-byte QWORD slice and NUL-terminated name.
    let rc = unsafe { RegSetValueExW(key, PCWSTR(wname.as_ptr()), None, REG_QWORD, Some(&bytes)) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(rc.0)
    }
}

fn write_dword_key(key: HKEY, name: &str, val: u32) -> Result<(), u32> {
    let wname = wide_nul(name);
    let bytes = val.to_le_bytes();
    // SAFETY: 4-byte DWORD slice and NUL-terminated name.
    let rc = unsafe { RegSetValueExW(key, PCWSTR(wname.as_ptr()), None, REG_DWORD, Some(&bytes)) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(rc.0)
    }
}

fn write_sz_key(key: HKEY, name: &str, val: &str) -> Result<(), u32> {
    let wname = wide_nul(name);
    let wval: Vec<u8> = wide_nul(val).into_iter().flat_map(u16::to_le_bytes).collect();
    // SAFETY: NUL-terminated UTF-16LE REG_SZ bytes.
    let rc = unsafe { RegSetValueExW(key, PCWSTR(wname.as_ptr()), None, REG_SZ, Some(&wval)) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(rc.0)
    }
}

fn update_subkey_path() -> String {
    format!(r"{}\{SUBKEY_UPDATE}", IDS.settings_key)
}

/// Reads update state from `HKCU\<IDS.settings_key>\Update` without following symlinks.
/// If `UpdateCheckedByVersion` does not match the running `APP_VERSION_STR`, stale status and
/// available version are discarded (WIN-W9 §1.5).
pub fn read_update_state_under(root: HKEY, subkey_path: &str, current_version_str: &str) -> UpdateState {
    let mut st = UpdateState::default();
    let Ok(key) = open_path_nolink(root, subkey_path, KEY_READ) else {
        return st;
    };
    let (rc_auto, auto) = query_dword(key.0, VAL_UPDATE_AUTO_CHECK);
    if rc_auto == ERROR_SUCCESS.0 {
        st.auto_check = auto != 0;
    }
    let (rc_notify, notify) = query_dword(key.0, VAL_UPDATE_NOTIFY);
    if rc_notify == ERROR_SUCCESS.0 {
        st.notify = notify != 0;
    }
    let (rc_last, last) = query_qword(key.0, VAL_UPDATE_LAST_CHECK);
    if rc_last == ERROR_SUCCESS.0 {
        st.last_check_unix = last;
    }
    let checked_by = query_sz_bounded(key.0, VAL_UPDATE_CHECKED_BY_VERSION, 64);
    if checked_by.as_deref() != Some(current_version_str) {
        // Stale check from another installed version: clear cached status/available version.
        st.status = UpdateStatus::Never;
        st.available_version = None;
        return st;
    }
    let (rc_status, status_raw) = query_dword(key.0, VAL_UPDATE_STATUS);
    if rc_status == ERROR_SUCCESS.0 {
        st.status = UpdateStatus::from_u32(status_raw);
    }
    if st.status == UpdateStatus::Available {
        st.available_version = query_sz_bounded(key.0, VAL_UPDATE_AVAILABLE_VERSION, 64).and_then(|s| parse_version(&s).ok());
        if st.available_version.is_none() {
            st.status = UpdateStatus::Never;
        }
    }
    st
}

pub fn read_update_state() -> UpdateState {
    match open_hkcu(KEY_READ) {
        Ok(hkcu) => read_update_state_under(hkcu.0, &update_subkey_path(), shanjie_win_proto::APP_VERSION_STR),
        Err(_) => UpdateState::default(),
    }
}

pub fn write_update_auto_check(on: bool) -> Result<(), u32> {
    let hkcu = open_hkcu(KEY_READ | KEY_WRITE)?;
    write_dword_under(hkcu.0, &update_subkey_path(), VAL_UPDATE_AUTO_CHECK, u32::from(on))
}

pub fn write_update_notify(on: bool) -> Result<(), u32> {
    let hkcu = open_hkcu(KEY_READ | KEY_WRITE)?;
    write_dword_under(hkcu.0, &update_subkey_path(), VAL_UPDATE_NOTIFY, u32::from(on))
}

/// Persists update check results under `HKCU\<IDS.settings_key>\Update` (anti-symlink; strictly numeric version, NEVER a URL).
pub fn write_update_result(last_check_unix: u64, status: UpdateStatus, available: Option<(u16, u16, u16)>) -> Result<(), u32> {
    let hkcu = open_hkcu(KEY_READ | KEY_WRITE)?;
    let key = create_or_open_path_nolink(hkcu.0, &update_subkey_path(), KEY_SET_VALUE)?;
    write_qword_key(key.0, VAL_UPDATE_LAST_CHECK, last_check_unix)?;
    write_dword_key(key.0, VAL_UPDATE_STATUS, status as u32)?;
    let avail_str = match available {
        Some((ma, mi, pa)) => format!("{ma}.{mi}.{pa}"),
        None => String::new(),
    };
    write_sz_key(key.0, VAL_UPDATE_AVAILABLE_VERSION, &avail_str)?;
    write_sz_key(key.0, VAL_UPDATE_CHECKED_BY_VERSION, shanjie_win_proto::APP_VERSION_STR)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token;
    use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW, REG_OPTION_CREATE_LINK, REG_OPTION_VOLATILE};

    /// WIN-W1 §3.1 (W1-03): writing through a `REG_LINK` key in HKCU is refused and never mutates the target.
    #[test]
    fn reg_link_write_is_rejected_and_target_stays_untouched() {
        let pid = std::process::id();
        let hkcu = open_hkcu(KEY_READ | KEY_WRITE).expect("RegOpenCurrentUser");
        let target_rel = format!(r"Software\shanjie-settings-test-target-{pid}");
        let link_rel = format!(r"Software\shanjie-settings-test-link-{pid}");
        let target_w = wide_nul(&target_rel);
        let link_w = wide_nul(&link_rel);

        let mut h_target = HKEY::default();
        // SAFETY: volatile test key under current user's HKCU, cleaned up below.
        let rc = unsafe { RegCreateKeyExW(hkcu.0, PCWSTR(target_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h_target, None) };
        assert_eq!(rc, ERROR_SUCCESS);
        let one = 1u32.to_le_bytes();
        // SAFETY: 4-byte DWORD.
        assert_eq!(unsafe { RegSetValueExW(h_target, w!("KeyScheme"), None, REG_DWORD, Some(&one)) }, ERROR_SUCCESS);
        // SAFETY: opened above.
        unsafe {
            let _ = RegCloseKey(h_target);
        }

        let facts = token::process_facts().expect("own token");
        let sid = token::sid_string(&facts.user).expect("user sid");
        let sym_target: Vec<u8> = format!(r"\Registry\User\{sid}\{target_rel}").encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut h_link = HKEY::default();
        // SAFETY: volatile REG_LINK key under current user's HKCU, cleaned up safely below.
        let rc_link = unsafe {
            RegCreateKeyExW(hkcu.0, PCWSTR(link_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE | REG_OPTION_CREATE_LINK, KEY_WRITE, None, &mut h_link, None)
        };
        assert_eq!(rc_link, ERROR_SUCCESS, "create volatile REG_LINK");
        // SAFETY: UTF-16LE bytes without trailing NUL.
        assert_eq!(unsafe { RegSetValueExW(h_link, w!("SymbolicLinkValue"), None, REG_LINK, Some(&sym_target)) }, ERROR_SUCCESS);

        // Attempting to write through the REG_LINK MUST fail with ERROR_ACCESS_DENIED.
        assert_eq!(write_dword_under(hkcu.0, &link_rel, "KeyScheme", 0), Err(ERROR_ACCESS_DENIED.0));
        // Target must still hold KeyScheme = 1.
        assert_eq!(read_settings_under(hkcu.0, &target_rel).key_scheme, 1);

        // Clean up link safely without following it.
        // SAFETY: neutralise link value first, then delete the volatile key.
        unsafe {
            let _ = RegDeleteValueW(h_link, w!("SymbolicLinkValue"));
            let _ = RegCloseKey(h_link);
            let _ = RegDeleteKeyW(hkcu.0, PCWSTR(link_w.as_ptr()));
            let _ = RegDeleteTreeW(hkcu.0, PCWSTR(target_w.as_ptr()));
        }
    }

    #[test]
    fn update_state_clears_stale_version_and_rejects_url_in_available_version() {
        let pid = std::process::id();
        let hkcu = open_hkcu(KEY_READ | KEY_WRITE).expect("RegOpenCurrentUser");
        let rel = format!(r"Software\shanjie-update-test-{pid}");
        let rel_w = wide_nul(&rel);
        let mut h = HKEY::default();
        // SAFETY: volatile key under HKCU, deleted below.
        assert_eq!(
            unsafe { RegCreateKeyExW(hkcu.0, PCWSTR(rel_w.as_ptr()), None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h, None) },
            ERROR_SUCCESS
        );
        let key = RegKey(h);
        assert!(write_dword_key(key.0, VAL_UPDATE_AUTO_CHECK, 1).is_ok());
        assert!(write_dword_key(key.0, VAL_UPDATE_NOTIFY, 0).is_ok());
        assert!(write_qword_key(key.0, VAL_UPDATE_LAST_CHECK, 1_700_000_000).is_ok());
        assert!(write_dword_key(key.0, VAL_UPDATE_STATUS, UpdateStatus::Available as u32).is_ok());
        assert!(write_sz_key(key.0, VAL_UPDATE_AVAILABLE_VERSION, "2.0.0").is_ok());
        assert!(write_sz_key(key.0, VAL_UPDATE_CHECKED_BY_VERSION, "1.0.0").is_ok());

        // Matching version reads Available(2.0.0).
        let st_match = read_update_state_under(hkcu.0, &rel, "1.0.0");
        assert!(st_match.auto_check);
        assert!(!st_match.notify);
        assert_eq!(st_match.status, UpdateStatus::Available);
        assert_eq!(st_match.available_version, Some((2, 0, 0)));

        // Mismatched running version clears stale status & available_version.
        let st_stale = read_update_state_under(hkcu.0, &rel, "2.0.0");
        assert_eq!(st_stale.status, UpdateStatus::Never);
        assert_eq!(st_stale.available_version, None);

        // Poisoned URL string in UpdateAvailableVersion is rejected (W9-02).
        assert!(write_sz_key(key.0, VAL_UPDATE_AVAILABLE_VERSION, "https://evil.example/a.msi").is_ok());
        let st_url = read_update_state_under(hkcu.0, &rel, "1.0.0");
        assert_eq!(st_url.status, UpdateStatus::Never);
        assert_eq!(st_url.available_version, None);

        drop(key);
        // SAFETY: volatile test key cleanup.
        unsafe {
            let _ = RegDeleteTreeW(hkcu.0, PCWSTR(rel_w.as_ptr()));
        }
    }
}
