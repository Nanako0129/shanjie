//! Self-process application identity for `Hello.app_id`, terminal detection, and privacy gating
//! (WIN-W5 §1.1, §1.3, F8).
//!
//! Pure helpers are compiled on every platform for unit testing. No full filesystem path is ever
//! kept or sent on the wire (F8), and no struct here derives `Debug` (R2).

use crate::leftctx;
use crate::privacy_gate;
use shanjie_win_proto::settings::sanitize_app_profile_name;

/// Upper bound on UTF-16 code units for `GetModuleFileNameW` doubling buffer (F8).
pub const MAX_MODULE_PATH_UTF16: usize = 65_536;

/// Known desktop chat executable basenames (aligned with `windows/host/src/profile.rs`).
const KNOWN_DESKTOP_CHAT_EXES: [&str; 14] = [
    "discord.exe",
    "line.exe",
    "slack.exe",
    "telegram.exe",
    "whatsapp.exe",
    "whatsapp.root.exe",
    "wechat.exe",
    "weixin.exe",
    "messenger.exe",
    "signal.exe",
    "element.exe",
    "teams.exe",
    "ms-teams.exe",
    "qq.exe",
];

/// Store chat package family name prefixes (lowercase) mapped to canonical chat exe basenames
/// when the hosting executable is a generic host (contract §1.3 option (a)).
const STORE_CHAT_PFN_PREFIXES: [(&str, &str); 3] = [
    ("5319275a.whatsappdesktop_", "whatsapp.exe"),
    ("telegrammessengerllp.telegramdesktop_", "telegram.exe"),
    ("msteams_", "ms-teams.exe"),
];

/// Cached per-process identity facts. Intentionally does NOT derive `Debug` (R2).
pub struct ProcessInfo {
    /// Sanitized lowercase ASCII exe basename (e.g. `"notepad.exe"`).
    pub exe_basename: String,
    /// Whether `exe_basename` is in the Windows terminal list (left context truncated to <= 2 Han).
    pub is_terminal: bool,
    /// Whether `exe_basename` is blocked by the privacy gate (password managers).
    pub privacy_blocked: bool,
    /// Canonical lowercase UTF-16 `app_id` sent in `Hello.app_id` (empty if `privacy_blocked`).
    pub hello_app_id: Vec<u16>,
}

/// Extracts and validates the lowercase ASCII executable basename from a UTF-16 path.
/// Returns `None` on unpaired surrogates, empty basename, `.`/`..`, length > 128, or non-ASCII/disallowed chars.
pub fn extract_exe_basename(path_utf16: &[u16]) -> Option<String> {
    if path_utf16.is_empty() {
        return None;
    }
    let start = path_utf16
        .iter()
        .rposition(|&u| u == u16::from(b'\\') || u == u16::from(b'/'))
        .map_or(0, |i| i + 1);
    let base = &path_utf16[start..];
    if base.is_empty() {
        return None;
    }
    let decoded = String::from_utf16(base).ok()?;
    sanitize_app_profile_name(&decoded)
}

/// Maps a lowercase Package Family Name to a canonical chat exe basename if it matches
/// one of the built-in Store chat prefixes.
pub fn store_chat_exe_for_pfn(lower_pfn: &str) -> Option<&'static str> {
    STORE_CHAT_PFN_PREFIXES
        .iter()
        .find_map(|(prefix, canonical)| lower_pfn.starts_with(prefix).then_some(*canonical))
}

/// Resolves the canonical `Hello.app_id` string from a sanitized lowercase exe basename and optional
/// lowercase Package Family Name (contract §1.3 option (a)).
///
/// - Password managers (or unknown exe) return `None` (fail-closed: never send `app_id`).
/// - Known desktop chat exe names keep their own basename (so `AppProfiles` overrides work).
/// - Generic packaged hosts matching a Store chat PFN prefix map to the canonical chat exe basename
///   (`"whatsapp.exe"` / `"telegram.exe"` / `"ms-teams.exe"`).
/// - All other packaged/unpackaged apps (e.g. MSIX `"notepad.exe"`) send their lowercase exe basename.
pub fn resolve_hello_app_id(exe_basename: Option<&str>, lower_pfn: Option<&str>) -> Option<String> {
    let exe = exe_basename?;
    if privacy_gate::is_app_blocked(Some(exe)) {
        return None;
    }
    if KNOWN_DESKTOP_CHAT_EXES.contains(&exe) {
        return Some(exe.to_owned());
    }
    if let Some(pfn) = lower_pfn {
        if let Some(canonical) = store_chat_exe_for_pfn(pfn) {
            return Some(canonical.to_owned());
        }
    }
    Some(exe.to_owned())
}

/// Pure doubling-buffer loop matching `GetModuleFileNameW` truncation semantics (up to `MAX_MODULE_PATH_UTF16`).
/// `fill(&mut buf)` returns the number of UTF-16 code units written (`0` = error, `>= buf.len()` = truncated).
pub fn read_with_doubling_buffer(mut fill: impl FnMut(&mut [u16]) -> usize) -> Option<Vec<u16>> {
    let mut cap = 512usize;
    loop {
        let mut buf = vec![0u16; cap];
        let n = fill(&mut buf);
        if n == 0 {
            return None;
        }
        if n < cap {
            buf.truncate(n);
            return Some(buf);
        }
        if cap >= MAX_MODULE_PATH_UTF16 {
            return None;
        }
        cap *= 2;
    }
}

/// Builds `ProcessInfo` from a raw UTF-16 module path and optional lowercase Package Family Name.
pub fn build_process_info(module_path_utf16: &[u16], lower_pfn: Option<&str>) -> Option<ProcessInfo> {
    let exe_basename = extract_exe_basename(module_path_utf16)?;
    let privacy_blocked = privacy_gate::is_app_blocked(Some(&exe_basename));
    let is_terminal = leftctx::is_terminal(&exe_basename);
    let hello_app_id = resolve_hello_app_id(Some(&exe_basename), lower_pfn)
        .map(|s| s.encode_utf16().collect())
        .unwrap_or_default();
    Some(ProcessInfo {
        exe_basename,
        is_terminal,
        privacy_blocked,
        hello_app_id,
    })
}

#[cfg(windows)]
mod os {
    use super::*;
    use crate::token;
    use std::sync::OnceLock;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;

    fn current_module_path_utf16() -> Option<Vec<u16>> {
        read_with_doubling_buffer(|buf| {
            // SAFETY: `buf` is a live writable slice passed to `GetModuleFileNameW`.
            unsafe { GetModuleFileNameW(None, buf) as usize }
        })
    }

    fn current_package_family_name() -> Option<String> {
        let mut len = 0u32;
        // SAFETY: size query without buffer.
        let rc = unsafe { GetCurrentPackageFamilyName(&mut len, None) };
        if rc != ERROR_INSUFFICIENT_BUFFER || len == 0 || len > 512 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        // SAFETY: `buf` holds `len` UTF-16 code units.
        let rc = unsafe { GetCurrentPackageFamilyName(&mut len, Some(PWSTR(buf.as_mut_ptr()))) };
        if rc != ERROR_SUCCESS || len == 0 {
            return None;
        }
        let end = buf.iter().position(|&u| u == 0).unwrap_or((len as usize).min(buf.len()));
        String::from_utf16(&buf[..end]).ok().map(|s| s.to_ascii_lowercase())
    }

    /// Cached per-process identity facts (`None` if `GetModuleFileNameW` failed or produced an invalid basename).
    pub fn process_info() -> Option<&'static ProcessInfo> {
        static INFO: OnceLock<Option<ProcessInfo>> = OnceLock::new();
        INFO.get_or_init(|| {
            let path = current_module_path_utf16()?;
            let pfn = if token::has_package() {
                current_package_family_name()
            } else {
                None
            };
            build_process_info(&path, pfn.as_deref())
        })
        .as_ref()
    }

    /// Returns the sanitized `Hello.app_id` for this process, or empty on fail-closed / privacy block.
    pub fn hello_app_id() -> Vec<u16> {
        process_info().map_or_else(Vec::new, |info| info.hello_app_id.clone())
    }
}

#[cfg(windows)]
pub use os::{hello_app_id, process_info};

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn doubling_buffer_handles_long_paths_and_rejects_over_65536() {
        // Long path exceeding initial 512 units (e.g. 2000 units) succeeds after doubling.
        let dir = "C:\\".to_owned() + &"a\\".repeat(990) + "Notepad.EXE";
        let full = w(&dir);
        assert!(full.len() > 512 && full.len() < 4096);
        let got = read_with_doubling_buffer(|buf| {
            if full.len() < buf.len() {
                buf[..full.len()].copy_from_slice(&full);
                full.len()
            } else {
                buf.len()
            }
        })
        .expect("long path fits after doubling");
        assert_eq!(extract_exe_basename(&got).as_deref(), Some("notepad.exe"));

        // Path at or above 65,536 UTF-16 units fails closed.
        let too_long = read_with_doubling_buffer(|buf| buf.len());
        assert!(too_long.is_none(), "paths >= 65536 UTF-16 units must fail closed");

        // Error (`0`) fails closed.
        assert!(read_with_doubling_buffer(|_| 0).is_none());
    }

    #[test]
    fn extract_basename_sanitizes_and_rejects_invalid_names() {
        assert_eq!(extract_exe_basename(&w(r"C:\Apps\Local\Discord\Discord.EXE")).as_deref(), Some("discord.exe"));
        assert_eq!(extract_exe_basename(&w(r"C:/Program Files/Test/my_app-1.2.exe")).as_deref(), Some("my_app-1.2.exe"));
        assert_eq!(extract_exe_basename(&w(r"C:\bad\has space.exe")), None);
        assert_eq!(extract_exe_basename(&w(r"C:\bad\..")), None);
        assert_eq!(extract_exe_basename(&w(r"C:\bad\中文.exe")), None);
        // Unpaired surrogate in basename fails closed.
        let mut bad = w(r"C:\bad\");
        bad.push(0xD800);
        assert_eq!(extract_exe_basename(&bad), None);
    }

    #[test]
    fn store_chat_pfn_maps_generic_host_and_preserves_msix_notepad() {
        // Generic host with Store WhatsApp / Telegram / Teams PFN maps to canonical chat exe basename.
        assert_eq!(
            resolve_hello_app_id(Some("applicationframehost.exe"), Some("5319275a.whatsappdesktop_cv1g1gvanyjgm")).as_deref(),
            Some("whatsapp.exe")
        );
        assert_eq!(
            resolve_hello_app_id(Some("wwahost.exe"), Some("telegrammessengerllp.telegramdesktop_t4vj0pshhgkwm")).as_deref(),
            Some("telegram.exe")
        );
        assert_eq!(
            resolve_hello_app_id(Some("msedgewebview2.exe"), Some("msteams_8wekyb3d8bbwe")).as_deref(),
            Some("ms-teams.exe")
        );

        // MSIX Notepad keeps `"notepad.exe"` so `AppProfiles` overrides work.
        assert_eq!(
            resolve_hello_app_id(Some("notepad.exe"), Some("microsoft.windowsnotepad_8wekyb3d8bbwe")).as_deref(),
            Some("notepad.exe")
        );

        // Known desktop chat exe keeps its own exe basename (e.g. whatsapp.root.exe).
        assert_eq!(
            resolve_hello_app_id(Some("whatsapp.root.exe"), Some("5319275a.whatsappdesktop_cv1g1gvanyjgm")).as_deref(),
            Some("whatsapp.root.exe")
        );

        // Password managers NEVER send `Hello.app_id` (privacy fail-closed).
        assert_eq!(resolve_hello_app_id(Some("1password.exe"), None), None);
        assert_eq!(resolve_hello_app_id(Some("bitwarden.exe"), Some("msteams_8wekyb3d8bbwe")), None);
        assert_eq!(resolve_hello_app_id(None, Some("msteams_8wekyb3d8bbwe")), None);
    }

    #[test]
    fn build_process_info_sets_terminal_and_privacy_flags() {
        let term = build_process_info(&w(r"C:\Program Files\WindowsApps\WindowsTerminal.exe"), None).expect("terminal");
        assert_eq!(term.exe_basename, "windowsterminal.exe");
        assert!(term.is_terminal);
        assert!(!term.privacy_blocked);
        assert_eq!(term.hello_app_id, w("windowsterminal.exe"));

        let pm = build_process_info(&w(r"C:\Program Files\KeePassXC\KeePassXC.exe"), None).expect("pm");
        assert_eq!(pm.exe_basename, "keepassxc.exe");
        assert!(!pm.is_terminal);
        assert!(pm.privacy_blocked);
        assert!(pm.hello_app_id.is_empty());
    }
}
