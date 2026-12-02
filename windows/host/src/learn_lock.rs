//! Cross-session exclusive lock (`host.lock`) and learning directory resolution for `shanjie-host.exe`
//! (WIN-W4 §1.1, F9, F11, F12).
//!
//! Security invariants:
//! - Resolves `%LOCALAPPDATA%` strictly via `SHGetKnownFolderPath(FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, None)`
//!   (never trusts mutable environment variables).
//! - Verifies `<LocalAppData>` and `<LocalAppData>\<IDS.timing_dir>` layer-by-layer with
//!   `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`: `FILE_TYPE_DISK`, `DIRECTORY`,
//!   `!REPARSE_POINT`, and owner SID check on `<IDS.timing_dir>` (pinned without `FILE_SHARE_DELETE`
//!   while opening `host.lock`).
//! - Acquires `<IDS.timing_dir>\host.lock` with `FILE_FLAG_OPEN_REPARSE_POINT`, `share_mode = 0`,
//!   and protected DACL `D:P(A;;FA;;;<TokenUser>)(A;;FA;;;SY)`, held for the lifetime of the host.
//!   Never calls `SetSecurityInfo` on a directory; DACL hardening on the verified `host.lock` handle
//!   uses `SetKernelObjectSecurity`.
//! - If another session holds `host.lock` (`ERROR_SHARING_VIOLATION`) or any security check fails,
//!   returns `AlreadyHeld` / `Failed` so the host stays alive in memory-only mode with
//!   `learning_unavailable = true` and never touches `learning.tsv`.
//! - R2: no paths, usernames, or user text are ever logged; `HostLock` does not derive `Debug`.

use crate::pipeio;
use crate::token;
use shanjie_win_proto::ids::IDS;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT};
use windows::Win32::Security::{
    GetTokenInformation, SetKernelObjectSecurity, TokenOwner, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_OWNER, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, GetFileInformationByHandle, GetFileType, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_NONE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, OPEN_ALWAYS,
    OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, SHGetKnownFolderPath};

pub const LOCK_FILE_NAME: &str = "host.lock";
pub const LEARNING_SUBDIR: &str = "learning";

/// Process-lifetime exclusive lock on `%LOCALAPPDATA%\<IDS.timing_dir>\host.lock`.
/// Intentionally does not derive `Debug` (R2).
pub struct HostLock {
    handle: HANDLE,
}

// SAFETY: A Win32 file handle is process-wide kernel state, not thread-affine; `CloseHandle` may run on any thread.
unsafe impl Send for HostLock {}

impl Drop for HostLock {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: exclusively owned valid handle opened by `acquire_in_base`.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: exclusively owned handle closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedSd(PSECURITY_DESCRIPTOR);

impl Drop for OwnedSd {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 .0)));
            }
        }
    }
}

/// Outcome of acquiring the cross-session learning lock.
pub enum LockOutcome {
    /// Exclusive lock acquired; caller owns `HostLock` for process lifetime and may open `learning_dir`.
    Acquired { lock: HostLock, learning_dir: PathBuf },
    /// Another session (or offline clearer) currently holds `host.lock`: run memory-only without touching files.
    AlreadyHeld,
    /// Directory resolution or security verification failed: fail-closed to memory-only mode.
    Failed,
}

fn wide_nul(p: &Path) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    for u in p.as_os_str().encode_wide() {
        if u == 0 {
            return None;
        }
        out.push(u);
    }
    if out.is_empty() {
        return None;
    }
    out.push(0);
    Some(out)
}

/// Resolves the current user's `%LOCALAPPDATA%` without package redirection.
pub fn local_app_data() -> Option<PathBuf> {
    // SAFETY: `FOLDERID_LocalAppData` is a valid KNOWNFOLDERID; returned PWSTR is CoTaskMem memory freed below.
    let raw: PWSTR = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, None) }.ok()?;
    if raw.0.is_null() {
        return None;
    }
    // SAFETY: NUL-terminated UTF-16 string returned by `SHGetKnownFolderPath`.
    let path = unsafe {
        let mut len = 0usize;
        while len < 32_768 && *raw.0.add(len) != 0 {
            len += 1;
        }
        let res = (len > 0 && len < 32_768).then(|| PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw.0, len))));
        CoTaskMemFree(Some(raw.0.cast()));
        res
    }?;
    Some(path)
}

struct CallerSids {
    user: Vec<u8>,
    owner: Vec<u8>,
    user_str: String,
}

impl CallerSids {
    fn current() -> Option<Self> {
        let facts = token::process_facts()?;
        let user_str = token::sid_string(&facts.user)?;
        if !user_str.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        let mut tok = HANDLE::default();
        // SAFETY: current process pseudo-handle; token closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.ok()?;
        let _tok_guard = OwnedHandle(tok);
        let mut needed = 0u32;
        // SAFETY: size query.
        let _ = unsafe { GetTokenInformation(tok, TokenOwner, None, 0, &mut needed) };
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: `buf` is 8-byte aligned and holds at least `needed` bytes.
        unsafe { GetTokenInformation(tok, TokenOwner, Some(buf.as_mut_ptr().cast()), needed, &mut needed) }.ok()?;
        // SAFETY: kernel-populated `TOKEN_OWNER`.
        let owner = unsafe { token::sid_bytes((*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner) }?;
        Some(Self { user: facts.user, owner, user_str })
    }

    /// On plain Medium desktop (`self_check`), `TokenOwner == TokenUser`; under elevated test runners,
    /// `TokenOwner` is `BUILTIN\Administrators` (matches `core/src/learn_store.rs`).
    fn owns(&self, sid: &[u8]) -> bool {
        sid == self.user.as_slice() || sid == self.owner.as_slice()
    }

    fn strict_sd(&self) -> Option<OwnedSd> {
        let sddl: Vec<u16> = format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", self.user_str).encode_utf16().chain([0]).collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: NUL-terminated SDDL; returned descriptor freed by `OwnedSd`.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None) }.ok()?;
        (!sd.0.is_null()).then_some(OwnedSd(sd))
    }
}

fn handle_owner_sid(h: HANDLE) -> Option<Vec<u8>> {
    let mut owner = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid out pointers; LocalAlloc SD freed immediately after copying SID bytes.
    unsafe {
        if GetSecurityInfo(h, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut sd)) != ERROR_SUCCESS {
            return None;
        }
        let sid = token::sid_bytes(owner);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        sid
    }
}

fn handle_file_info(h: HANDLE) -> Option<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: valid open file/directory handle.
    if unsafe { GetFileType(h) } != FILE_TYPE_DISK {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: valid out struct.
    unsafe { GetFileInformationByHandle(h, &mut info) }.ok()?;
    Some(info)
}

/// Acquires the cross-session lock under `%LOCALAPPDATA%\<IDS.timing_dir>\host.lock`
/// and returns `<LocalAppData>\<IDS.timing_dir>\learning` for `shanjie_engine_learning_open`.
pub fn acquire_default() -> LockOutcome {
    let Some(base) = local_app_data() else {
        return LockOutcome::Failed;
    };
    acquire_in_base(&base, IDS.timing_dir)
}

/// Parameterized lock acquisition under `local_app_data\<timing_dir_name>\host.lock` (testable on temp dirs).
pub fn acquire_in_base(local_app_data: &Path, timing_dir_name: &str) -> LockOutcome {
    if timing_dir_name.is_empty() || timing_dir_name.contains(['\\', '/', ':']) || timing_dir_name == "." || timing_dir_name == ".." {
        return LockOutcome::Failed;
    }
    let Some(sids) = CallerSids::current() else {
        return LockOutcome::Failed;
    };
    let Some(sd) = sids.strict_sd() else {
        return LockOutcome::Failed;
    };

    // Layer 1: verify `<local_app_data>` is a real non-reparse disk directory.
    let Some(base_w) = wide_nul(local_app_data) else {
        return LockOutcome::Failed;
    };
    // SAFETY: NUL-terminated path; handle closed by `OwnedHandle`.
    // Include `FILE_SHARE_DELETE` on Layer 1 (`%LOCALAPPDATA%`, matching `core/src/learn_store.rs`)
    // so we never block unrelated operations on the user's LocalAppData directory; Layer 2 (`<timing_dir>`)
    // remains pinned WITHOUT `FILE_SHARE_DELETE` to prevent junction TOCTOU.
    let Ok(base_h) = (unsafe {
        CreateFileW(
            PCWSTR(base_w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }) else {
        return LockOutcome::Failed;
    };
    let _base_guard = OwnedHandle(base_h);
    let Some(base_info) = handle_file_info(base_h) else {
        return LockOutcome::Failed;
    };
    if (base_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0 || (base_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return LockOutcome::Failed;
    }

    // Layer 2: create (if absent) and pin `<local_app_data>\<timing_dir_name>` without `FILE_SHARE_DELETE`.
    let timing_dir = local_app_data.join(timing_dir_name);
    let Some(timing_w) = wide_nul(&timing_dir) else {
        return LockOutcome::Failed;
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0 .0,
        bInheritHandle: false.into(),
    };
    // SAFETY: NUL-terminated path and live `SECURITY_ATTRIBUTES`.
    if let Err(e) = unsafe { CreateDirectoryW(PCWSTR(timing_w.as_ptr()), Some(&sa)) } {
        if pipeio::win32(&e) != ERROR_ALREADY_EXISTS.0 {
            return LockOutcome::Failed;
        }
    }
    // SAFETY: pin `<timing_dir>` without `FILE_SHARE_DELETE` so it cannot be swapped for a junction while opening `host.lock`.
    let Ok(dir_h) = (unsafe {
        CreateFileW(
            PCWSTR(timing_w.as_ptr()),
            FILE_READ_ATTRIBUTES.0 | READ_CONTROL.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }) else {
        return LockOutcome::Failed;
    };
    let _dir_guard = OwnedHandle(dir_h);
    let Some(dir_info) = handle_file_info(dir_h) else {
        return LockOutcome::Failed;
    };
    if (dir_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0 || (dir_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return LockOutcome::Failed;
    }
    if handle_owner_sid(dir_h).as_deref().is_none_or(|o| !sids.owns(o)) {
        return LockOutcome::Failed;
    }

    // Layer 3: acquire exclusive `host.lock` (`share_mode = 0`, `FILE_FLAG_OPEN_REPARSE_POINT`, strict DACL).
    let lock_path = timing_dir.join(LOCK_FILE_NAME);
    let Some(lock_w) = wide_nul(&lock_path) else {
        return LockOutcome::Failed;
    };
    // SAFETY: NUL-terminated path and live `SECURITY_ATTRIBUTES`; handle owned by `HostLock` on success.
    let lock_h = match unsafe {
        CreateFileW(
            PCWSTR(lock_w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0 | READ_CONTROL.0 | WRITE_DAC.0,
            FILE_SHARE_NONE,
            Some(&sa),
            OPEN_ALWAYS,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        Ok(h) => h,
        Err(e) if pipeio::win32(&e) == ERROR_SHARING_VIOLATION.0 => return LockOutcome::AlreadyHeld,
        Err(_) => return LockOutcome::Failed,
    };
    let lock = HostLock { handle: lock_h };
    let Some(lock_info) = handle_file_info(lock.handle) else {
        return LockOutcome::Failed;
    };
    if (lock_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        || (lock_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        || lock_info.nNumberOfLinks != 1
    {
        return LockOutcome::Failed;
    }
    if handle_owner_sid(lock.handle).as_deref().is_none_or(|o| !sids.owns(o)) {
        return LockOutcome::Failed;
    }
    // Harden DACL on the verified open file handle (never `SetSecurityInfo` on a directory).
    // SAFETY: `lock.handle` opened with `WRITE_DAC` and verified regular non-reparse single-link file owned by us.
    if unsafe { SetKernelObjectSecurity(lock.handle, DACL_SECURITY_INFORMATION, sd.0) }.is_err() {
        return LockOutcome::Failed;
    }

    LockOutcome::Acquired { lock, learning_dir: timing_dir.join(LEARNING_SUBDIR) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const CHILD_LOCK_ENV: &str = "SHANJIE_TEST_LOCK_BASE";
    const CHILD_KNOWN_FOLDER_TEST: &str = "learn_lock::tests::child_known_folder_systemroot_only";
    const CHILD_LOCK_TEST: &str = "learn_lock::tests::child_try_acquire_host_lock";

    fn is_exact_child(name: &str) -> bool {
        let a: Vec<String> = std::env::args().collect();
        a.iter().any(|x| x == "--exact") && a.iter().any(|x| x == name)
    }

    #[test]
    fn child_known_folder_systemroot_only() {
        if !is_exact_child(CHILD_KNOWN_FOLDER_TEST) {
            return;
        }
        // Must succeed even when the ONLY environment variable is `SystemRoot`.
        assert!(std::env::var_os("LOCALAPPDATA").is_none(), "LOCALAPPDATA must be absent in SystemRoot-only child");
        let p = local_app_data().expect("SHGetKnownFolderPath must succeed with SystemRoot-only environment");
        assert!(p.is_absolute() && p.is_dir(), "resolved LocalAppData must be an existing absolute directory");
    }

    /// WIN-W4 §1.1 / §3.1 (F11): `SHGetKnownFolderPath(FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, None)`
    /// resolves cleanly in a child process whose ONLY environment variable is `SystemRoot`.
    #[test]
    fn shgetknownfolderpath_works_in_systemroot_only_child() {
        let sys_root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("SYSTEMROOT")).expect("SystemRoot env");
        let out = Command::new(std::env::current_exe().expect("current_exe"))
            .env_clear()
            .env("SystemRoot", sys_root)
            .args(["--exact", CHILD_KNOWN_FOLDER_TEST, "--nocapture"])
            .output()
            .expect("spawn SystemRoot-only child");
        assert!(out.status.success(), "SystemRoot-only child failed: stdout={} stderr={}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"), "child test must actually execute");
    }

    #[test]
    fn child_try_acquire_host_lock() {
        if !is_exact_child(CHILD_LOCK_TEST) {
            return;
        }
        let base = PathBuf::from(std::env::var_os(CHILD_LOCK_ENV).expect("lock base env"));
        match acquire_in_base(&base, "ShanjieLockTest") {
            LockOutcome::Acquired { .. } => println!("LOCK_RESULT=ACQUIRED"),
            LockOutcome::AlreadyHeld => println!("LOCK_RESULT=HELD"),
            LockOutcome::Failed => println!("LOCK_RESULT=FAILED"),
        }
    }

    /// WIN-W4 §1.1 / §3.1 (F9): two processes racing on `host.lock` — the second process receives `AlreadyHeld`
    /// while the first holds `HostLock`, and succeeds immediately once the first drops `HostLock`.
    #[test]
    fn dual_process_host_lock_enforces_mutual_exclusion() {
        let base = std::env::temp_dir().join(format!("shanjie-host-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create temp base");

        let lock = match acquire_in_base(&base, "ShanjieLockTest") {
            LockOutcome::Acquired { lock, learning_dir } => {
                assert_eq!(learning_dir, base.join("ShanjieLockTest").join("learning"));
                lock
            }
            _ => panic!("first process must acquire host.lock"),
        };

        // While parent holds `lock`, child process MUST observe `AlreadyHeld`.
        let out1 = Command::new(std::env::current_exe().expect("current_exe"))
            .env(CHILD_LOCK_ENV, &base)
            .args(["--exact", CHILD_LOCK_TEST, "--nocapture"])
            .output()
            .expect("spawn child 1");
        assert!(out1.status.success());
        assert!(String::from_utf8_lossy(&out1.stdout).contains("LOCK_RESULT=HELD"), "second process must see AlreadyHeld while first holds lock");

        // After parent drops `lock`, next child process MUST acquire cleanly.
        drop(lock);
        let out2 = Command::new(std::env::current_exe().expect("current_exe"))
            .env(CHILD_LOCK_ENV, &base)
            .args(["--exact", CHILD_LOCK_TEST, "--nocapture"])
            .output()
            .expect("spawn child 2");
        assert!(out2.status.success());
        assert!(String::from_utf8_lossy(&out2.stdout).contains("LOCK_RESULT=ACQUIRED"), "process must acquire after holder drops lock");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// WIN-W4 §1.1 (F9): if `<timing_dir>` is a junction/reparse point, `acquire_in_base` fails closed.
    #[test]
    fn acquire_rejects_junction_timing_dir() {
        let base = std::env::temp_dir().join(format!("shanjie-host-lock-junc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let target = base.join("real-target");
        let junc = base.join("ShanjieJunc");
        std::fs::create_dir_all(&target).expect("create target");

        // `cmd /c mklink /J` works without SeCreateSymbolicLinkPrivilege (plain Medium desktop & CI).
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J", &junc.to_string_lossy(), &target.to_string_lossy()])
            .status()
            .expect("run mklink /J");
        assert!(status.success(), "mklink /J must succeed");

        assert!(matches!(acquire_in_base(&base, "ShanjieJunc"), LockOutcome::Failed), "junction timing_dir must fail closed");
        assert!(!target.join(LOCK_FILE_NAME).exists(), "must not create host.lock inside junction target");

        let _ = std::fs::remove_dir(&junc);
        let _ = std::fs::remove_dir_all(&base);
    }
}
