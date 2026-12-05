//! Windows-only OS primitives with strict S1 static-import hygiene.
//!
//! Static imports here stay strictly within `{kernel32, user32, advapi32, comctl32, ntdll}`.
//! Non-KnownDLL / optional libraries (`imm32.dll`, `msi.dll`, `dwmapi.dll`, `uxtheme.dll`,
//! `bcrypt.dll`, `shell32.dll`) are loaded ONLY via `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)`
//! AFTER `harden_process_startup()` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`
//! and `SetCurrentDirectoryW(<System32>)`.

use crate::guard;
use crate::theme::{self, ACCENT_FALLBACK};
use shanjie_win_proto::ids::IDS;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, HMODULE, HWND,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetLengthSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
    IsWellKnownSid, TokenElevation, TokenIntegrityLevel, TokenIsAppContainer, TokenRestrictedSids,
    TokenSessionId, TokenUser, WinLocalServiceSid, WinLocalSystemSid, WinNetworkServiceSid,
    TOKEN_ELEVATION, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    INVALID_FILE_ATTRIBUTES,
};
use windows_sys::Win32::System::Environment::SetCurrentDirectoryW;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, SetDefaultDllDirectories,
    LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, GetCurrentProcess, OpenProcessToken,
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, NORMAL_PRIORITY_CLASS,
    PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOWNORMAL,
};

pub const MEDIUM_RID: u32 = 0x2000;
const APPMODEL_ERROR_NO_PACKAGE: i32 = 15700;

/// NUL-terminated UTF-16 string helper.
pub fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Process security token facts checked for E1 Medium-IL host launch & language-settings launch (S3, S11).
#[derive(Debug, Clone)]
pub struct TokenFacts {
    pub user_sid: Vec<u8>,
    pub user_sid_str: String,
    pub session: u32,
    pub integrity: u32,
    pub elevated: bool,
    pub restricted: bool,
    pub is_app_container: bool,
    pub is_service: bool,
    pub has_package: bool,
}

impl TokenFacts {
    /// True ONLY for a plain, unpackaged, non-elevated Medium-IL interactive desktop user (S3, S11).
    pub fn is_plain_medium_user(&self) -> bool {
        self.integrity == MEDIUM_RID
            && !self.elevated
            && !self.is_app_container
            && !self.restricted
            && self.session != 0
            && !self.is_service
            && !self.has_package
    }
}

/// S1 mandatory startup hardening sequence:
/// 1. Silent panic hook (R2, S6).
/// 2. `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` (fail-closed).
/// 3. `SetCurrentDirectoryW(<System32>)` (fail-closed).
/// 4. Dynamically load `imm32.dll` from System32 and call `ImmDisableIME(u32::MAX)`.
pub fn harden_process_startup() -> bool {
    guard::install_hook();
    // SAFETY: constant Win32 flag restricting process DLL search order to System32.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
        return false;
    }
    let Some(sys32) = system32_dir() else {
        return false;
    };
    let sys32_w = wide_nul(&sys32);
    // SAFETY: valid NUL-terminated System32 path.
    if unsafe { SetCurrentDirectoryW(sys32_w.as_ptr()) } == 0 {
        return false;
    }
    disable_ime_dynamically();
    true
}

/// Returns the System32 directory path (e.g., `C:\Windows\System32`).
pub fn system32_dir() -> Option<String> {
    let mut buf = vec![0u16; 512];
    // SAFETY: writes into bounded buffer.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Dynamically loads a DLL strictly from `System32` (`LOAD_LIBRARY_SEARCH_SYSTEM32`, S1).
pub fn load_system32_dll(name: &str) -> HMODULE {
    let w = wide_nul(name);
    // SAFETY: `LOAD_LIBRARY_SEARCH_SYSTEM32` ignores application dir, CWD, and PATH.
    unsafe { LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }
}

/// Dynamically disables IME for this process via `System32\imm32.dll!ImmDisableIME(u32::MAX)`.
fn disable_ime_dynamically() {
    type ImmDisableImeFn = unsafe extern "system" fn(u32) -> i32;
    let h = load_system32_dll("imm32.dll");
    if h.is_null() {
        return;
    }
    // SAFETY: lookup and call of standard `ImmDisableIME(DWORD)` symbol.
    unsafe {
        if let Some(p) = GetProcAddress(h, b"ImmDisableIME\0".as_ptr()) {
            let f: ImmDisableImeFn = std::mem::transmute(p);
            let _ = f(u32::MAX);
        }
    }
}

/// Fills `buf` using `System32\bcrypt.dll!BCryptGenRandom(..., BCRYPT_USE_SYSTEM_PREFERRED_RNG)` (S2).
pub fn bcrypt_random(buf: &mut [u8]) -> bool {
    type BCryptGenRandomFn = unsafe extern "system" fn(*mut c_void, *mut u8, u32, u32) -> i32;
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let h = load_system32_dll("bcrypt.dll");
    if h.is_null() {
        return false;
    }
    // SAFETY: standard `BCryptGenRandom` signature; writes `buf.len()` bytes into `buf`.
    unsafe {
        let Some(p) = GetProcAddress(h, b"BCryptGenRandom\0".as_ptr()) else {
            return false;
        };
        let f: BCryptGenRandomFn = std::mem::transmute(p);
        f(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) == 0
    }
}

/// Applies Windows 10/11 dark title bar (`DWMWA_USE_IMMERSIVE_DARK_MODE` = 20 on Win10 2004+/Win11,
/// falling back to attribute 19 on earlier Win10 builds) dynamically via `dwmapi.dll`.
pub fn apply_dark_title_bar(hwnd: HWND, dark: bool) {
    type DwmSetWindowAttributeFn = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1: u32 = 19;
    let h = load_system32_dll("dwmapi.dll");
    if h.is_null() {
        return;
    }
    let val: i32 = i32::from(dark);
    let ptr = (&val as *const i32).cast();
    let size = std::mem::size_of::<i32>() as u32;
    // SAFETY: standard `DwmSetWindowAttribute` signature; failure tolerated on older builds.
    unsafe {
        if let Some(p) = GetProcAddress(h, b"DwmSetWindowAttribute\0".as_ptr()) {
            let f: DwmSetWindowAttributeFn = std::mem::transmute(p);
            let hr = f(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ptr, size);
            if hr < 0 {
                let _ = f(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1, ptr, size);
            }
        }
    }
}

/// Applies optional Explorer theme to a child control via `uxtheme.dll!SetWindowTheme`.
pub fn apply_window_theme(hwnd: HWND, subapp: &str) {
    type SetWindowThemeFn = unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32;
    let h = load_system32_dll("uxtheme.dll");
    if h.is_null() {
        return;
    }
    let sub_w = wide_nul(subapp);
    // SAFETY: standard `SetWindowTheme` signature; failure tolerated.
    unsafe {
        if let Some(p) = GetProcAddress(h, b"SetWindowTheme\0".as_ptr()) {
            let f: SetWindowThemeFn = std::mem::transmute(p);
            let _ = f(hwnd, sub_w.as_ptr(), std::ptr::null());
        }
    }
}

/// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
pub fn is_dark_mode() -> bool {
    read_hkcu_dword(
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    ) == Some(0)
}

/// Reads the Windows accent color (`DwmGetColorizationColor` or `HKCU\...\DWM\AccentColor`), falling back to `#0067C0`.
pub fn system_accent_color() -> u32 {
    type DwmGetColorizationColorFn = unsafe extern "system" fn(*mut u32, *mut i32) -> i32;
    // Prefer HKCU\Software\Microsoft\Windows\DWM\AccentColor (ABGR = 0xAABBGGRR, matches COLORREF in low 24 bits).
    if let Some(abgr) = read_hkcu_dword(r"Software\Microsoft\Windows\DWM", "AccentColor") {
        let colorref = abgr & 0x00FF_FFFF;
        if colorref != 0 {
            return colorref;
        }
    }
    let h = load_system32_dll("dwmapi.dll");
    if !h.is_null() {
        // SAFETY: standard `DwmGetColorizationColor` signature.
        unsafe {
            if let Some(p) = GetProcAddress(h, b"DwmGetColorizationColor\0".as_ptr()) {
                let f: DwmGetColorizationColorFn = std::mem::transmute(p);
                let mut argb = 0u32;
                let mut opaque = 0i32;
                if f(&mut argb, &mut opaque) == 0 && (argb & 0x00FF_FFFF) != 0 {
                    return theme::argb_to_colorref(argb);
                }
            }
        }
    }
    ACCENT_FALLBACK
}

fn read_hkcu_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w = wide_nul(subkey);
    let val_w = wide_nul(value_name);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: read-only HKCU query; handle closed before returning.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != 0 {
            return None;
        }
        let mut ty = 0u32;
        let mut data = 0u32;
        let mut sz = std::mem::size_of::<u32>() as u32;
        let rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            (&mut data as *mut u32).cast(),
            &mut sz,
        );
        RegCloseKey(hkey);
        if rc == 0 && ty == REG_DWORD && sz == 4 {
            Some(data)
        } else {
            None
        }
    }
}

/// Queries the current process token facts using only `advapi32.dll` and `kernel32.dll`.
pub fn process_token_facts() -> Option<TokenFacts> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: opens current process token with TOKEN_QUERY; closed before return.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let res = read_token_facts(token);
    // SAFETY: valid token handle opened above.
    unsafe {
        CloseHandle(token);
    }
    res
}

fn query_token_buf(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut len = 0u32;
    // SAFETY: size query.
    unsafe {
        GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut len);
    }
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` is 8-byte aligned and holds at least `len` bytes.
    if unsafe { GetTokenInformation(token, class, buf.as_mut_ptr().cast(), len, &mut len) } == 0 {
        return None;
    }
    Some(buf)
}

fn query_token_u32(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<u32> {
    let mut v = 0u32;
    let mut len = 0u32;
    // SAFETY: queries single DWORD token info class.
    if unsafe { GetTokenInformation(token, class, (&mut v as *mut u32).cast(), 4, &mut len) } == 0 {
        return None;
    }
    Some(v)
}

fn has_package_identity() -> bool {
    type GetCurrentPackageFullNameFn = unsafe extern "system" fn(*mut u32, *mut u16) -> i32;
    let k32 = wide_nul("kernel32.dll");
    // SAFETY: kernel32.dll is already mapped in every Win32 process; resolved dynamically to avoid extra API-set imports.
    unsafe {
        let h = GetModuleHandleW(k32.as_ptr());
        if h.is_null() {
            return true; // fail closed
        }
        let Some(p) = GetProcAddress(h, b"GetCurrentPackageFullName\0".as_ptr()) else {
            return false;
        };
        let f: GetCurrentPackageFullNameFn = std::mem::transmute(p);
        let mut len = 0u32;
        f(&mut len, std::ptr::null_mut()) != APPMODEL_ERROR_NO_PACKAGE
    }
}

/// Native machine of this Windows (`pNativeMachine` of `IsWow64Process2`, e.g. 0xAA64 on ARM64), or `None` when the function is
/// missing or fails. Resolved like `has_package_identity`, so the static import table does not change.
#[cfg(target_arch = "x86_64")]
pub fn native_machine() -> Option<u16> {
    type IsWow64Process2Fn = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> i32;
    let k32 = wide_nul("kernel32.dll");
    // SAFETY: kernel32.dll is already mapped in every Win32 process; the function is resolved dynamically and called with
    // the pseudo handle of this process and two valid out pointers.
    unsafe {
        let h = GetModuleHandleW(k32.as_ptr());
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"IsWow64Process2\0".as_ptr())?;
        let f: IsWow64Process2Fn = std::mem::transmute(p);
        let (mut process, mut native) = (0u16, 0u16);
        if f(GetCurrentProcess(), &mut process, &mut native) == 0 {
            return None;
        }
        Some(native)
    }
}

/// Plain information box with no owner window; `text` is built from constants and the compile-time version only.
#[cfg(target_arch = "x86_64")]
pub fn show_arch_blocked(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let msg = wide_nul(text);
    let cap = wide_nul(crate::PRODUCT_NAME);
    // SAFETY: modal MessageBoxW with NUL-terminated strings and a NULL owner.
    unsafe { MessageBoxW(std::ptr::null_mut(), msg.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONINFORMATION) };
}

fn read_token_facts(token: HANDLE) -> Option<TokenFacts> {
    let user_buf = query_token_buf(token, TokenUser)?;
    let label_buf = query_token_buf(token, TokenIntegrityLevel)?;
    let restricted_buf = query_token_buf(token, TokenRestrictedSids)?;
    let session = query_token_u32(token, TokenSessionId)?;
    let is_ac = query_token_u32(token, TokenIsAppContainer)? != 0;
    let elev_buf = query_token_buf(token, TokenElevation)?;

    // SAFETY: buffers were populated by `GetTokenInformation` for the exact matching classes.
    unsafe {
        let user_psid = (*user_buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if user_psid.is_null() || IsValidSid(user_psid) == 0 {
            return None;
        }
        let sid_len = GetLengthSid(user_psid) as usize;
        let user_sid = std::slice::from_raw_parts(user_psid as *const u8, sid_len).to_vec();

        let is_service = IsWellKnownSid(user_psid, WinLocalSystemSid) != 0
            || IsWellKnownSid(user_psid, WinLocalServiceSid) != 0
            || IsWellKnownSid(user_psid, WinNetworkServiceSid) != 0;

        let mut str_ptr: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user_psid, &mut str_ptr) == 0 || str_ptr.is_null() {
            return None;
        }
        let mut slen = 0usize;
        while *str_ptr.add(slen) != 0 {
            slen += 1;
        }
        let user_sid_str = String::from_utf16_lossy(std::slice::from_raw_parts(str_ptr, slen));
        LocalFree(str_ptr.cast());

        let label_sid = (*label_buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        if label_sid.is_null() || IsValidSid(label_sid) == 0 {
            return None;
        }
        let count = *GetSidSubAuthorityCount(label_sid);
        if count == 0 {
            return None;
        }
        let integrity = *GetSidSubAuthority(label_sid, u32::from(count) - 1);
        let restricted = (*restricted_buf.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount != 0;
        let elevated = (*elev_buf.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated != 0;

        Some(TokenFacts {
            user_sid,
            user_sid_str,
            session,
            integrity,
            elevated,
            restricted,
            is_app_container: is_ac,
            is_service,
            has_package: has_package_identity(),
        })
    }
}

/// Session-scoped single-instance mutex (`Local\shanjie-setup-<sid>-<session>`, S10).
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Attempts to acquire the session-scoped setup/maintain mutex.
    ///
    /// Returns `Ok(Some(guard))` if acquired, `Ok(None)` if another instance already owns it
    /// (after attempting to bring `existing_window_class` to the foreground), or `Err(())` on API failure.
    pub fn acquire(facts: &TokenFacts, existing_window_class: Option<&str>) -> Result<Option<Self>, ()> {
        let name = format!(r"Local\{}setup-{}-{}", IDS.pipe_prefix, facts.user_sid_str, facts.session);
        let name_w = wide_nul(&name);
        // SAFETY: NUL-terminated local mutex name; closed in Drop.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name_w.as_ptr()) };
        if handle.is_null() {
            return Err(());
        }
        // SAFETY: reads last error immediately after CreateMutexW.
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already {
            if let Some(cls) = existing_window_class {
                let cls_w = wide_nul(cls);
                // SAFETY: brings the existing installer window forward cleanly.
                unsafe {
                    let hwnd = FindWindowW(cls_w.as_ptr(), std::ptr::null());
                    if !hwnd.is_null() {
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                    }
                }
            }
            // SAFETY: handle opened above.
            unsafe {
                CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: handle owned by self.
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

/// Resolves trusted 64-bit `ProgramFilesDir` from `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion`
/// (never trusts user-modifiable environment variables, S3).
fn trusted_program_files_64() -> Option<String> {
    let sub_w = wide_nul(r"SOFTWARE\Microsoft\Windows\CurrentVersion");
    let val_w = wide_nul("ProgramFilesDir");
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: read-only 64-bit HKLM lookup; key closed before returning.
    unsafe {
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            sub_w.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut hkey,
        ) != 0
        {
            return None;
        }
        let mut ty = 0u32;
        let mut sz = 0u32;
        let rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut sz,
        );
        if rc != 0 || ty != REG_SZ || sz < 6 || sz > 65_536 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (sz as usize).div_ceil(2)];
        let rc2 = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr().cast(),
            &mut sz,
        );
        RegCloseKey(hkey);
        if rc2 != 0 || ty != REG_SZ {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path = String::from_utf16_lossy(&buf[..end]);
        let b = path.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' && !path.contains("..") {
            Some(path.trim_end_matches('\\').to_owned())
        } else {
            None
        }
    }
}

/// Launches `<ProgramFiles64Folder>\Shanjie\shanjie-host.exe --resident --logon` ONLY when the
/// current process is a plain, non-elevated Medium-IL interactive user (WIN-W11 S3).
pub fn launch_host_if_medium_user(facts: &TokenFacts) -> bool {
    if !facts.is_plain_medium_user() {
        return false;
    }
    let Some(pf64) = trusted_program_files_64() else {
        return false;
    };
    let Some(sys32) = system32_dir() else {
        return false;
    };
    let host_exe = format!(r"{pf64}\Shanjie\shanjie-host.exe");
    let host_exe_w = wide_nul(&host_exe);
    // Verify the target exists as a regular non-reparse file before invoking CreateProcessW.
    // SAFETY: reads file attributes of a NUL-terminated path.
    let attrs = unsafe { GetFileAttributesW(host_exe_w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES
        || (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
        || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return false;
    }

    let mut cmd_w = wide_nul(&format!("\"{host_exe}\" --resident --logon"));
    let sys32_w = wide_nul(&sys32);
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let base_flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | NORMAL_PRIORITY_CLASS;

    // SAFETY: explicit lpApplicationName + writable command line + bInheritHandles = FALSE + System32 CWD.
    let ok = unsafe {
        let mut r = CreateProcessW(
            host_exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // bInheritHandles = FALSE
            base_flags | CREATE_BREAKAWAY_FROM_JOB,
            std::ptr::null(),
            sys32_w.as_ptr(),
            &si,
            &mut pi,
        );
        if r == 0 {
            // Retry without CREATE_BREAKAWAY_FROM_JOB if launched inside a job that disallows breakaway.
            cmd_w = wide_nul(&format!("\"{host_exe}\" --resident --logon"));
            r = CreateProcessW(
                host_exe_w.as_ptr(),
                cmd_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                base_flags,
                std::ptr::null(),
                sys32_w.as_ptr(),
                &si,
                &mut pi,
            );
        }
        if r != 0 {
            if !pi.hThread.is_null() {
                CloseHandle(pi.hThread);
            }
            if !pi.hProcess.is_null() {
                CloseHandle(pi.hProcess);
            }
            true
        } else {
            false
        }
    };
    ok
}

/// Opens Windows Language Settings (`ms-settings:regionlanguage` literal ONLY) strictly when
/// running as a plain Medium-IL non-elevated interactive user (WIN-W11 S11).
pub fn open_language_settings_if_medium(hwnd: HWND, facts: &TokenFacts) -> bool {
    if !facts.is_plain_medium_user() {
        return false;
    }
    type ShellExecuteWFn = unsafe extern "system" fn(
        HWND,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        i32,
    ) -> isize;
    let h = load_system32_dll("shell32.dll");
    if h.is_null() {
        return false;
    }
    let verb = wide_nul("open");
    // Hardcoded literal URI only (S11). Never opens arbitrary HTTP/file paths.
    let target = wide_nul("ms-settings:regionlanguage");
    // SAFETY: dynamically loaded from System32; verified Medium non-elevated user; hardcoded literal URI.
    unsafe {
        let Some(p) = GetProcAddress(h, b"ShellExecuteW\0".as_ptr()) else {
            return false;
        };
        let f: ShellExecuteWFn = std::mem::transmute(p);
        f(hwnd, verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) > 32
    }
}
