//! Anti-symlink HKCU settings reader and writer for `shanjie-settings.exe` (WIN-W1 §1.4, W1-03).
//!
//! Opens `HKCU` via `RegOpenCurrentUser`, traverses every subkey layer using `REG_OPTION_OPEN_LINK`,
//! and rejects any layer carrying a `SymbolicLinkValue` of type `REG_LINK` before reading or writing.

use shanjie_win_proto::ids::IDS;
use shanjie_win_proto::settings::{self, Settings};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenCurrentUser, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, KEY_CREATE_SUB_KEY, KEY_QUERY_VALUE,
    KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_CREATE_KEY_DISPOSITION, REG_DWORD, REG_LINK, REG_OPENED_EXISTING_KEY, REG_OPTION_NON_VOLATILE, REG_OPTION_OPEN_LINK, REG_SAM_FLAGS,
    REG_VALUE_TYPE,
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
pub fn is_dark_mode() -> bool {
    let Ok(hkcu) = open_hkcu(KEY_READ) else { return false };
    let Ok(key) = open_path_nolink(hkcu.0, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", KEY_READ) else {
        return false;
    };
    let (rc, data) = query_dword(key.0, "AppsUseLightTheme");
    rc == ERROR_SUCCESS.0 && data == 0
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
}
