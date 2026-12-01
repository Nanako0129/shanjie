//! Background daily update-check scheduler for `shanjie-host.exe` (WIN-W9 §1.5, W9-04).
//!
//! Security invariants:
//! - `shanjie-host.exe` NEVER imports any network DLL; it only launches `<install_dir>\shanjie-settings.exe --check-update`.
//! - Scheduling is enabled ONLY when `release-ids` is on, `timing` is off, and version is not `0.0.*`
//!   (excludes dev builds, `0.0.0`, timing builds, and CI test MSIs `0.0.<run>`).
//! - Launches child with `bInheritHandles = false`, literal `--check-update`, clean user environment via
//!   `CreateEnvironmentBlock(hToken, false)`, and `CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT`.
//! - Enforces anti-symlink HKCU read, 24-hour interval, >= 1-hour in-memory monotonic cooldown, and
//!   never spawns a second child while the previous child process handle is still alive.

pub const INITIAL_DELAY_SECS: u64 = 60;
pub const POLL_INTERVAL_SECS: u64 = 3600;
pub const CHECK_INTERVAL_SECS: u64 = 86_400;
pub const MONOTONIC_COOLDOWN_SECS: u64 = 3600;

/// Returns `true` only for shipping non-timing release builds with version `>= 0.1.0` (not `0.0.*`).
pub const fn scheduling_enabled(release_ids: bool, timing: bool, ver: (u16, u16, u16)) -> bool {
    release_ids && !timing && !(ver.0 == 0 && ver.1 == 0)
}

/// Pure 24-hour scheduling predicate.
pub const fn should_check(auto_check: bool, last_check_unix: u64, now_unix: u64) -> bool {
    if !auto_check {
        return false;
    }
    if last_check_unix == 0 {
        return true;
    }
    now_unix.saturating_sub(last_check_unix) >= CHECK_INTERVAL_SECS
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::guard;
    use crate::settings_reg;
    use shanjie_win_proto::ids::IDS;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Registry::{RegQueryValueExW, HKEY, KEY_READ, REG_DWORD, REG_QWORD, REG_VALUE_TYPE};
    use windows::Win32::System::Threading::{
        CreateProcessW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
    };

    fn query_dword(key: HKEY, name: PCWSTR) -> Option<u32> {
        let mut ty = REG_VALUE_TYPE::default();
        let mut data = 0u32;
        let mut cb = std::mem::size_of::<u32>() as u32;
        // SAFETY: 4-byte out buffer and static NUL-terminated value name.
        let rc = unsafe { RegQueryValueExW(key, name, None, Some(&mut ty), Some((&mut data as *mut u32).cast::<u8>()), Some(&mut cb)) };
        (rc == ERROR_SUCCESS && ty == REG_DWORD && cb == 4).then_some(data)
    }

    fn query_qword(key: HKEY, name: PCWSTR) -> Option<u64> {
        let mut ty = REG_VALUE_TYPE::default();
        let mut data = 0u64;
        let mut cb = std::mem::size_of::<u64>() as u32;
        // SAFETY: 8-byte out buffer and static NUL-terminated value name.
        let rc = unsafe { RegQueryValueExW(key, name, None, Some(&mut ty), Some((&mut data as *mut u64).cast::<u8>()), Some(&mut cb)) };
        (rc == ERROR_SUCCESS && ty == REG_QWORD && cb == 8).then_some(data)
    }

    /// Reads `(auto_check, last_check_unix)` from `HKCU\<IDS.settings_key>\Update` without following symlinks.
    fn read_schedule_state() -> (bool, u64) {
        let Ok(hkcu) = settings_reg::open_hkcu(KEY_READ) else {
            return (true, 0);
        };
        let subkey = format!(r"{}\Update", IDS.settings_key);
        let key = match settings_reg::open_path_nolink(hkcu.0, &subkey, KEY_READ) {
            Ok(k) => k,
            Err(rc) if rc == ERROR_FILE_NOT_FOUND.0 || rc == ERROR_PATH_NOT_FOUND.0 => return (true, 0),
            Err(_) => return (false, 0),
        };
        let auto_check = query_dword(key.0, w!("UpdateAutoCheck")).map_or(true, |v| v != 0);
        let last_check = query_qword(key.0, w!("UpdateLastCheck")).unwrap_or(0);
        (auto_check, last_check)
    }

    fn now_unix() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    /// Launches `<install_dir>\shanjie-settings.exe --check-update` with a clean user environment block
    /// and zero inherited handles (`bInheritHandles = false`). Returns the child process handle on success.
    pub(crate) fn spawn_check_update_child(install_dir: &Path) -> Option<HANDLE> {
        let exe = install_dir.join("shanjie-settings.exe");
        let app_w: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        let dir_w: Vec<u16> = install_dir.as_os_str().encode_wide().chain([0]).collect();
        let mut cmd_w: Vec<u16> = format!("\"{}\" --check-update", exe.display()).encode_utf16().chain([0]).collect();

        let mut htok = HANDLE::default();
        // SAFETY: current process pseudo-handle; token closed immediately after `CreateEnvironmentBlock`.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut htok) }.is_err() {
            return None;
        }
        let mut env_block: *mut c_void = std::ptr::null_mut();
        // SAFETY: `htok` has TOKEN_QUERY | TOKEN_DUPLICATE; `bInherit = false`; freed below.
        let env_ok = unsafe { CreateEnvironmentBlock(&mut env_block, Some(htok), false) };
        // SAFETY: opened above.
        unsafe {
            let _ = CloseHandle(htok);
        }
        if env_ok.is_err() || env_block.is_null() {
            return None;
        }

        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        // SAFETY: pinned application path, writable NUL-terminated literal command line, bInheritHandles = false,
        // clean user environment block (freed immediately below).
        let started = unsafe {
            CreateProcessW(
                PCWSTR(app_w.as_ptr()),
                Some(PWSTR(cmd_w.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                Some(env_block),
                PCWSTR(dir_w.as_ptr()),
                &si,
                &mut pi,
            )
            .is_ok()
        };
        // SAFETY: allocated by `CreateEnvironmentBlock` above.
        unsafe {
            let _ = DestroyEnvironmentBlock(env_block);
        }
        if !started {
            return None;
        }
        // SAFETY: thread handle is not needed; caller owns `pi.hProcess`.
        unsafe {
            let _ = CloseHandle(pi.hThread);
        }
        Some(pi.hProcess)
    }

    pub fn spawn(install_dir: PathBuf) {
        if !scheduling_enabled(cfg!(feature = "release-ids"), cfg!(feature = "timing"), shanjie_win_proto::APP_VERSION.tuple()) {
            return;
        }
        let _ = std::thread::Builder::new().spawn(move || {
            guard::run((), || {
                std::thread::sleep(Duration::from_secs(INITIAL_DELAY_SECS));
                let mut child: Option<HANDLE> = None;
                let mut last_launch: Option<Instant> = None;
                loop {
                    // Reap previous child if finished; skip if still running.
                    if let Some(h) = child {
                        // SAFETY: process handle returned by `CreateProcessW`.
                        let state = unsafe { WaitForSingleObject(h, 0) };
                        if state == WAIT_OBJECT_0 {
                            // SAFETY: closing exited process handle once.
                            unsafe {
                                let _ = CloseHandle(h);
                            }
                            child = None;
                        }
                    }
                    let cooled_down = last_launch.map_or(true, |t| t.elapsed() >= Duration::from_secs(MONOTONIC_COOLDOWN_SECS));
                    if child.is_none() && cooled_down {
                        let (auto_check, last_check) = read_schedule_state();
                        if should_check(auto_check, last_check, now_unix()) {
                            if let Some(h) = spawn_check_update_child(&install_dir) {
                                child = Some(h);
                                last_launch = Some(Instant::now());
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(POLL_INTERVAL_SECS));
                }
            });
        });
    }
}

#[cfg(windows)]
pub use win_impl::spawn;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduling_gate_matches_version_and_feature_rules() {
        assert!(scheduling_enabled(true, false, (1, 2, 3)));
        assert!(scheduling_enabled(true, false, (0, 1, 0)));
        assert!(!scheduling_enabled(true, false, (0, 0, 0)));
        assert!(!scheduling_enabled(true, false, (0, 0, 123)));
        assert!(!scheduling_enabled(true, true, (1, 2, 3)));
        assert!(!scheduling_enabled(false, false, (1, 2, 3)));
    }

    #[test]
    fn should_check_enforces_24h_interval_and_auto_check_flag() {
        assert!(!should_check(false, 0, 1_700_000_000));
        assert!(should_check(true, 0, 1_700_000_000));
        assert!(!should_check(true, 1_700_000_000, 1_700_086_399));
        assert!(should_check(true, 1_700_000_000, 1_700_086_400));
        // Backward clock jump does not spam checks.
        assert!(!should_check(true, 1_700_086_400, 1_700_000_000));
    }
}
