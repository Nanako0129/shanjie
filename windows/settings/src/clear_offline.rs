//! Pure Win32 locked offline clear of learned choice memory for `shanjie-settings.exe`
//! (WIN-W4 §1.2, §3.1, F3, F9). Does NOT depend on `core`.
//!
//! Invoked ONLY when opening the resident host's named pipe returns `ERROR_FILE_NOT_FOUND`
//! (no resident host running in the current logon session).
//!
//! Security invariants:
//! 1. Resolves `%LOCALAPPDATA%` via `SHGetKnownFolderPath(FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, None)`.
//! 2. Opens `<IDS.timing_dir>` and `learning` with `OPEN_EXISTING | FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`
//!    and NO `FILE_SHARE_DELETE`: if either directory does not exist, returns `Ok(true)` immediately
//!    WITHOUT creating any directory or `host.lock`.
//! 3. Verifies on each pinned handle: `FILE_TYPE_DISK`, `FILE_ATTRIBUTE_DIRECTORY`, `!FILE_ATTRIBUTE_REPARSE_POINT`,
//!    and owner SID == current user.
//! 4. Acquires `<IDS.timing_dir>\host.lock` (`OPEN_ALWAYS`, `FILE_FLAG_OPEN_REPARSE_POINT`, `share_mode = 0`,
//!    strict DACL `D:P(A;;FA;;;<TokenUser>)(A;;FA;;;SY)`): `ERROR_SHARING_VIOLATION` fails closed (`Err(())`)
//!    so another session's host is never raced.
//! 5. Under lock, deletes ONLY `learning.tsv`, `learning.tsv.tmp`, and `learning.tsv.corrupt` via
//!    `FILE_FLAG_OPEN_REPARSE_POINT` + handle verification + `FileDispositionInfoEx`, then cleans up `host.lock`.

use crate::pipeio;
use crate::token;
use shanjie_win_proto::ids::IDS;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, ERROR_SUCCESS,
    GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT};
use windows::Win32::Security::{
    GetTokenInformation, TokenOwner, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_OWNER, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileDispositionInfo, FileDispositionInfoEx, GetFileInformationByHandle, GetFileType, SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_NONE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, OPEN_ALWAYS,
    OPEN_EXISTING, READ_CONTROL,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, SHGetKnownFolderPath};

const LOCK_FILE_NAME: &str = "host.lock";
const LEARNING_SUBDIR: &str = "learning";
const LEARNING_FILES: [&str; 3] = ["learning.tsv", "learning.tsv.tmp", "learning.tsv.corrupt"];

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

fn local_app_data() -> Option<PathBuf> {
    // SAFETY: valid KNOWNFOLDERID; CoTaskMem string freed below.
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
        // SAFETY: current process pseudo handle; closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.ok()?;
        let _tok_guard = OwnedHandle(tok);
        let mut needed = 0u32;
        // SAFETY: size query.
        let _ = unsafe { GetTokenInformation(tok, TokenOwner, None, 0, &mut needed) };
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: 8-byte aligned buffer of size `needed`.
        unsafe { GetTokenInformation(tok, TokenOwner, Some(buf.as_mut_ptr().cast()), needed, &mut needed) }.ok()?;
        // SAFETY: kernel-populated `TOKEN_OWNER`.
        let owner = unsafe { token::sid_bytes((*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner) }?;
        Some(Self { user: facts.user, owner, user_str })
    }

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
    // SAFETY: valid out pointers; LocalAlloc SD freed after copying SID bytes.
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
    // SAFETY: valid open handle.
    if unsafe { GetFileType(h) } != FILE_TYPE_DISK {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: valid out struct.
    unsafe { GetFileInformationByHandle(h, &mut info) }.ok()?;
    Some(info)
}

fn mark_delete(h: HANDLE) -> bool {
    let ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0),
    };
    // SAFETY: valid open handle with `DELETE` access and valid struct pointer/size.
    match unsafe {
        SetFileInformationByHandle(
            h,
            FileDispositionInfoEx,
            (&ex as *const FILE_DISPOSITION_INFO_EX).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    } {
        Ok(()) => true,
        Err(e) => {
            let code = pipeio::win32(&e);
            if code == ERROR_INVALID_FUNCTION.0 || code == ERROR_NOT_SUPPORTED.0 || code == ERROR_INVALID_PARAMETER.0 {
                let legacy = FILE_DISPOSITION_INFO { DeleteFile: true };
                // SAFETY: fallback on filesystems without POSIX disposition semantics.
                unsafe {
                    SetFileInformationByHandle(
                        h,
                        FileDispositionInfo,
                        (&legacy as *const FILE_DISPOSITION_INFO).cast(),
                        std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                    )
                }
                .is_ok()
            } else {
                false
            }
        }
    }
}

enum OpenDirResult {
    Found(OwnedHandle),
    Missing,
    Error,
}

fn open_pinned_dir(path: &Path, require_owner: Option<&CallerSids>) -> OpenDirResult {
    let Some(w) = wide_nul(path) else {
        return OpenDirResult::Error;
    };
    let access = if require_owner.is_some() {
        FILE_READ_ATTRIBUTES.0 | READ_CONTROL.0
    } else {
        FILE_READ_ATTRIBUTES.0
    };
    // SAFETY: NUL-terminated path; NO `FILE_SHARE_DELETE` so directory is pinned while open.
    let h = match unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    } {
        Ok(h) => OwnedHandle(h),
        Err(e) => {
            let code = pipeio::win32(&e);
            return if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_PATH_NOT_FOUND.0 {
                OpenDirResult::Missing
            } else {
                OpenDirResult::Error
            };
        }
    };
    let Some(info) = handle_file_info(h.0) else {
        return OpenDirResult::Error;
    };
    if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0 || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return OpenDirResult::Error;
    }
    if let Some(sids) = require_owner {
        if handle_owner_sid(h.0).as_deref().is_none_or(|o| !sids.owns(o)) {
            return OpenDirResult::Error;
        }
    }
    OpenDirResult::Found(h)
}

/// Clears `%LOCALAPPDATA%\<IDS.timing_dir>\learning` offline using pure Win32 safe handle checks and `host.lock`.
/// Returns `Ok(true)` on clean clear (or when directories do not exist), `Err(())` on any lock contention or security check failure.
pub fn clear() -> Result<bool, ()> {
    let base = local_app_data().ok_or(())?;
    clear_in_base(&base, IDS.timing_dir)
}

/// Parameterized offline clear under `local_app_data\<timing_dir_name>\learning` (unit-testable on temp dirs).
pub fn clear_in_base(local_app_data: &Path, timing_dir_name: &str) -> Result<bool, ()> {
    if timing_dir_name.is_empty() || timing_dir_name.contains(['\\', '/', ':']) || timing_dir_name == "." || timing_dir_name == ".." {
        return Err(());
    }
    let sids = CallerSids::current().ok_or(())?;

    // Verify `<local_app_data>` is a real non-reparse disk directory.
    let _base_guard = match open_pinned_dir(local_app_data, None) {
        OpenDirResult::Found(h) => h,
        OpenDirResult::Missing | OpenDirResult::Error => return Err(()),
    };

    // Step 1 & 2: Open and pin `<timing_dir>` and `learning` without `FILE_SHARE_DELETE`.
    // Missing either directory returns `Ok(true)` immediately WITHOUT creating any directory or `host.lock`!
    let timing_dir = local_app_data.join(timing_dir_name);
    let _timing_guard = match open_pinned_dir(&timing_dir, Some(&sids)) {
        OpenDirResult::Found(h) => h,
        OpenDirResult::Missing => return Ok(true),
        OpenDirResult::Error => return Err(()),
    };

    let learning_dir = timing_dir.join(LEARNING_SUBDIR);
    let _learning_guard = match open_pinned_dir(&learning_dir, Some(&sids)) {
        OpenDirResult::Found(h) => h,
        OpenDirResult::Missing => return Ok(true),
        OpenDirResult::Error => return Err(()),
    };

    // Step 3: Acquire exclusive `host.lock` (`share_mode = 0`, `FILE_FLAG_OPEN_REPARSE_POINT`, strict DACL).
    let sd = sids.strict_sd().ok_or(())?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0 .0,
        bInheritHandle: false.into(),
    };
    let lock_path = timing_dir.join(LOCK_FILE_NAME);
    let lock_w = wide_nul(&lock_path).ok_or(())?;
    // SAFETY: NUL-terminated path and live `SECURITY_ATTRIBUTES`; closed by `OwnedHandle`.
    let lock_h = match unsafe {
        CreateFileW(
            PCWSTR(lock_w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0 | READ_CONTROL.0 | DELETE.0,
            FILE_SHARE_NONE,
            Some(&sa),
            OPEN_ALWAYS,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        Ok(h) => OwnedHandle(h),
        Err(e) if pipeio::win32(&e) == ERROR_SHARING_VIOLATION.0 => return Err(()),
        Err(_) => return Err(()),
    };
    let lock_info = handle_file_info(lock_h.0).ok_or(())?;
    if (lock_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        || (lock_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        || lock_info.nNumberOfLinks != 1
    {
        return Err(());
    }
    if handle_owner_sid(lock_h.0).as_deref().is_none_or(|o| !sids.owns(o)) {
        return Err(());
    }

    // Step 4: Under lock, safely delete only the three fixed learning files.
    let mut all_ok = true;
    for name in LEARNING_FILES {
        let p = learning_dir.join(name);
        let Some(pw) = wide_nul(&p) else {
            all_ok = false;
            continue;
        };
        // SAFETY: NUL-terminated path; `FILE_FLAG_OPEN_REPARSE_POINT` prevents following symlinks.
        let fh = match unsafe {
            CreateFileW(
                PCWSTR(pw.as_ptr()),
                DELETE.0 | FILE_READ_ATTRIBUTES.0 | READ_CONTROL.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        } {
            Ok(h) => OwnedHandle(h),
            Err(e) => {
                let code = pipeio::win32(&e);
                if code != ERROR_FILE_NOT_FOUND.0 && code != ERROR_PATH_NOT_FOUND.0 {
                    all_ok = false;
                }
                continue;
            }
        };
        let Some(info) = handle_file_info(fh.0) else {
            all_ok = false;
            continue;
        };
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            || info.nNumberOfLinks != 1
            || handle_owner_sid(fh.0).as_deref().is_none_or(|o| !sids.owns(o))
        {
            all_ok = false;
            continue;
        }
        if !mark_delete(fh.0) {
            all_ok = false;
        }
    }

    // Remove the empty `host.lock` atomically on close while still holding the exclusive handle.
    let _ = mark_delete(lock_h.0);
    drop(lock_h);

    if all_ok {
        Ok(true)
    } else {
        Err(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn temp_base(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("shanjie-settings-offline-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("create temp base");
        p
    }

    /// WIN-W4 §3.1 (a): missing `<timing_dir>` or missing `learning` returns `Ok(true)` and creates NO directory or `host.lock`.
    #[test]
    fn offline_clear_missing_dirs_returns_ok_and_creates_nothing() {
        let base = temp_base("missing");
        let timing = base.join("ShanjieTest");
        assert_eq!(clear_in_base(&base, "ShanjieTest"), Ok(true));
        assert!(!timing.exists(), "must not create timing dir when absent");

        // Create `<timing_dir>` without `learning`: still returns Ok(true) and must NOT create `learning` or `host.lock`!
        std::fs::create_dir_all(&timing).expect("create timing dir");
        assert_eq!(clear_in_base(&base, "ShanjieTest"), Ok(true));
        assert!(!timing.join(LEARNING_SUBDIR).exists(), "must not create learning dir when absent");
        assert!(!timing.join(LOCK_FILE_NAME).exists(), "must not create host.lock when learning dir absent");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// WIN-W4 §3.1 (b): unlocked `learning` directory deletes the 3 learning files cleanly and leaves unrelated files untouched.
    #[test]
    fn offline_clear_unlocked_deletes_only_three_learning_files() {
        let base = temp_base("unlocked");
        let timing = base.join("ShanjieTest");
        let learning = timing.join(LEARNING_SUBDIR);
        std::fs::create_dir_all(&learning).expect("create learning dir");

        for name in LEARNING_FILES {
            std::fs::write(learning.join(name), b"#shanjie-learning v1\n").expect("write learning file");
        }
        let unrelated = learning.join("keep-me.txt");
        std::fs::write(&unrelated, b"untouched").expect("write unrelated file");

        assert_eq!(clear_in_base(&base, "ShanjieTest"), Ok(true));
        for name in LEARNING_FILES {
            assert!(!learning.join(name).exists(), "{name} must be deleted");
        }
        assert!(unrelated.exists(), "non-whitelisted file must remain untouched");
        assert!(!timing.join(LOCK_FILE_NAME).exists(), "empty host.lock cleaned up after unlock");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// WIN-W4 §3.1 (c): when `host.lock` is held (`share_mode = 0`), offline clear fails closed and leaves `learning.tsv` intact.
    #[test]
    fn offline_clear_fails_closed_when_host_lock_is_held() {
        let base = temp_base("locked");
        let timing = base.join("ShanjieTest");
        let learning = timing.join(LEARNING_SUBDIR);
        std::fs::create_dir_all(&learning).expect("create learning dir");
        let tsv = learning.join("learning.tsv");
        std::fs::write(&tsv, b"#shanjie-learning v1\n").expect("write learning.tsv");

        // Hold `host.lock` exclusively (`share_mode = 0`), simulating a host in another logon session.
        let lock_w = wide_nul(&timing.join(LOCK_FILE_NAME)).expect("wide lock path");
        // SAFETY: test lock handle closed below.
        let held = OwnedHandle(
            unsafe {
                CreateFileW(
                    PCWSTR(lock_w.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_ALWAYS,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            }
            .expect("hold host.lock"),
        );

        assert_eq!(clear_in_base(&base, "ShanjieTest"), Err(()), "held host.lock must fail closed");
        assert!(tsv.exists(), "learning.tsv must remain untouched while host.lock is held");

        drop(held);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// WIN-W4 §3.1 (d): when `<timing_dir>` or `learning` is a junction/reparse point, fails closed and leaves target files intact.
    #[test]
    fn offline_clear_rejects_junction_directories_and_spares_targets() {
        let base = temp_base("junction");
        let target = base.join("real-target");
        std::fs::create_dir_all(&target).expect("create target");
        let victim = target.join("learning.tsv");
        std::fs::write(&victim, b"precious").expect("write target file");

        // Case 1: `learning` itself is a junction pointing to `real-target`.
        let timing = base.join("ShanjieJuncLearn");
        std::fs::create_dir_all(&timing).expect("create timing");
        let junc_learn = timing.join(LEARNING_SUBDIR);
        let st1 = Command::new("cmd")
            .args(["/C", "mklink", "/J", &junc_learn.to_string_lossy(), &target.to_string_lossy()])
            .status()
            .expect("mklink /J learning");
        assert!(st1.success());

        assert_eq!(clear_in_base(&base, "ShanjieJuncLearn"), Err(()), "junction learning dir must fail closed");
        assert!(victim.exists(), "target file inside junction must remain intact");
        assert!(!timing.join(LOCK_FILE_NAME).exists(), "must not create host.lock when learning dir fails verification");
        let _ = std::fs::remove_dir(&junc_learn);

        // Case 2: `<timing_dir>` itself is a junction pointing to a dir that has `learning\learning.tsv`.
        let outer_target = base.join("outer-target");
        std::fs::create_dir_all(outer_target.join(LEARNING_SUBDIR)).expect("create outer target");
        let victim2 = outer_target.join(LEARNING_SUBDIR).join("learning.tsv");
        std::fs::write(&victim2, b"precious2").expect("write victim2");

        let junc_timing = base.join("ShanjieJuncTiming");
        let st2 = Command::new("cmd")
            .args(["/C", "mklink", "/J", &junc_timing.to_string_lossy(), &outer_target.to_string_lossy()])
            .status()
            .expect("mklink /J timing");
        assert!(st2.success());

        assert_eq!(clear_in_base(&base, "ShanjieJuncTiming"), Err(()), "junction timing dir must fail closed");
        assert!(victim2.exists(), "target file under junction timing dir must remain intact");
        let _ = std::fs::remove_dir(&junc_timing);

        let _ = std::fs::remove_dir_all(&base);
    }
}
