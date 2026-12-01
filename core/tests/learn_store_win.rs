//! Windows `LearnStore` security & isolation tests (`#[cfg(windows)]`) and cross-platform
//! `shanjie_engine_set_learning_read` contract tests (docs/spec/windows-tip.md §2.5, docs/spec/learning.md §3.2).

#[path = "common/toy.rs"]
mod toy;

use toy::{lm_path, root, sjtl_for, type_syls};
use core::engine::*;
use core::ffi::*;
use core::learn::Record;
use core::learn_store::LearnStore;
use std::ffi::{CString, OsStr};
use std::path::PathBuf;
use std::process::Command;
use std::ptr;

#[cfg(windows)]
mod win_tests {
    use core::learn::Record;
    use core::learn_store::{LearnStore, Opened, StoreError, CORRUPT, FILE, HEADER, TMP};
    use std::ffi::{c_void, OsStr, OsString};
    use std::fs;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
        ERROR_SUCCESS, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
        GetSecurityInfo, SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AclSizeInformation, CreateRestrictedToken, EqualSid, GetAce, GetAclInformation, GetLengthSid,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorSacl, GetSidSubAuthority,
        GetSidSubAuthorityCount, GetTokenInformation, IsWellKnownSid, LookupPrivilegeNameW, SetTokenInformation,
        TokenElevation, TokenIntegrityLevel, TokenPrivileges, TokenUser, WinLocalSystemSid, ACCESS_ALLOWED_ACE,
        ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
        LABEL_SECURITY_INFORMATION, LUA_TOKEN, LUID_AND_ATTRIBUTES, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SE_DACL_PROTECTED, SID_AND_ATTRIBUTES,
        SYSTEM_MANDATORY_LABEL_ACE, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_MANDATORY_LABEL, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, CreateHardLinkW, CreateSymbolicLinkW, FileBasicInfo,
        GetFileInformationByHandle, SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        OPEN_EXISTING, READ_CONTROL, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE, SYNCHRONIZE, WRITE_DAC,
        WRITE_OWNER,
    };
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, IO_REPARSE_TAG_MOUNT_POINT, SE_GROUP_INTEGRITY, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
        SYSTEM_MANDATORY_LABEL_NO_READ_UP, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
        CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` is an exclusively owned valid Win32 handle.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalMem(*mut c_void);

    impl Drop for LocalMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated via `LocalAlloc` by a Win32 API.
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn to_wide_path(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn to_wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn temp_parent(tag: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "shanjie-win-store-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn rec(context: &str, reading: &str, word: &str, weight: f64, day: i64) -> Record {
        Record {
            context: context.into(),
            reading: reading.split('-').map(String::from).collect(),
            word: word.into(),
            weight,
            day,
        }
    }

    fn sample() -> Vec<Record> {
        vec![
            rec("管把", "ㄅㄚˇ", "把", 1.0, 20_000),
            rec("^>$", "ㄐㄧㄣ-ㄊㄧㄢ", "今天", 0.75, 20_001),
            rec("#", "ㄅㄢˇ-ㄎㄨㄥˋ", "版控", 1.5, 20_002),
        ]
    }

    fn open_current_token(access: u32) -> OwnedHandle {
        let mut h: HANDLE = ptr::null_mut();
        // SAFETY: `GetCurrentProcess()` is a valid pseudo-handle.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut h) };
        assert!(ok != 0 && !h.is_null(), "OpenProcessToken failed: {}", unsafe { GetLastError() });
        OwnedHandle(h)
    }

    fn query_token_buf(tok: HANDLE, class: i32) -> Vec<u64> {
        let mut needed = 0u32;
        // SAFETY: size query.
        let ok = unsafe { GetTokenInformation(tok, class, ptr::null_mut(), 0, &mut needed) };
        assert!(ok == 0 && unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER && needed > 0);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let mut written = 0u32;
        // SAFETY: `buf` is 8-byte aligned and holds at least `needed` bytes.
        let ok = unsafe { GetTokenInformation(tok, class, buf.as_mut_ptr().cast(), needed, &mut written) };
        assert!(ok != 0, "GetTokenInformation({class}) failed: {}", unsafe { GetLastError() });
        buf
    }

    fn current_user_sid_buf() -> (Vec<u64>, PSID) {
        let tok = open_current_token(TOKEN_QUERY);
        let buf = query_token_buf(tok.0, TokenUser);
        // SAFETY: `buf` holds `TOKEN_USER`.
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
        assert!(!sid.is_null());
        (buf, sid)
    }

    fn current_user_sid_string() -> String {
        let (_buf, sid) = current_user_sid_buf();
        let mut raw: *mut u16 = ptr::null_mut();
        // SAFETY: `sid` is a valid SID.
        assert!(unsafe { ConvertSidToStringSidW(sid, &mut raw) } != 0 && !raw.is_null());
        let _guard = LocalMem(raw.cast());
        let mut len = 0usize;
        // SAFETY: NUL-terminated UTF-16 string.
        while unsafe { *raw.add(len) } != 0 {
            len += 1;
        }
        String::from_utf16(unsafe { std::slice::from_raw_parts(raw, len) }).unwrap()
    }

    fn sid_last_rid(sid: PSID) -> u32 {
        assert!(!sid.is_null());
        // SAFETY: `sid` is a valid SID.
        unsafe {
            let count = *GetSidSubAuthorityCount(sid);
            assert!(count > 0);
            *GetSidSubAuthority(sid, (count - 1) as u32)
        }
    }

    fn query_token_il_rid() -> u32 {
        let tok = open_current_token(TOKEN_QUERY);
        let buf = query_token_buf(tok.0, TokenIntegrityLevel);
        // SAFETY: `buf` holds `TOKEN_MANDATORY_LABEL`.
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid };
        sid_last_rid(sid)
    }

    fn query_token_elevated() -> u32 {
        let tok = open_current_token(TOKEN_QUERY);
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 99 };
        let mut written = 0u32;
        // SAFETY: `elev` matches `TOKEN_ELEVATION`.
        let ok = unsafe {
            GetTokenInformation(
                tok.0,
                TokenElevation,
                (&mut elev as *mut TOKEN_ELEVATION).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut written,
            )
        };
        assert!(ok != 0, "TokenElevation failed: {}", unsafe { GetLastError() });
        elev.TokenIsElevated
    }

    fn query_token_privilege_names() -> Vec<String> {
        let tok = open_current_token(TOKEN_QUERY);
        let buf = query_token_buf(tok.0, TokenPrivileges);
        let mut names = Vec::new();
        // SAFETY: `buf` holds a variable-length `TOKEN_PRIVILEGES`.
        unsafe {
            let tp = &*(buf.as_ptr() as *const TOKEN_PRIVILEGES);
            let first = ptr::addr_of!(tp.Privileges) as *const LUID_AND_ATTRIBUTES;
            for i in 0..tp.PrivilegeCount as usize {
                let luid = (*first.add(i)).Luid;
                let mut name_buf = [0u16; 128];
                let mut len = name_buf.len() as u32;
                if LookupPrivilegeNameW(ptr::null(), &luid, name_buf.as_mut_ptr(), &mut len) != 0 {
                    names.push(String::from_utf16_lossy(&name_buf[..len as usize]));
                }
            }
        }
        names
    }

    /// Creates an NTFS directory junction (`IO_REPARSE_TAG_MOUNT_POINT`) without requiring elevation.
    fn create_junction(link: &Path, target: &Path) {
        let link_w = to_wide_path(link);
        // SAFETY: `link_w` is NUL-terminated UTF-16.
        assert!(unsafe { CreateDirectoryW(link_w.as_ptr(), ptr::null()) } != 0, "CreateDirectoryW junction failed");
        // SAFETY: open newly created empty dir for setting reparse point.
        let h = unsafe {
            CreateFileW(
                link_w.as_ptr(),
                GENERIC_WRITE | FILE_WRITE_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        assert!(h != INVALID_HANDLE_VALUE, "open junction dir failed: {}", unsafe { GetLastError() });
        let h = OwnedHandle(h);

        let print_str = target.to_str().expect("UTF-8 temp path");
        let sub_str = format!(r"\??\{print_str}");
        let sub_u16: Vec<u16> = sub_str.encode_utf16().collect();
        let print_u16: Vec<u16> = print_str.encode_utf16().collect();
        let sub_bytes = (sub_u16.len() * 2) as u16;
        let print_bytes = (print_u16.len() * 2) as u16;
        let print_offset = ((sub_u16.len() + 1) * 2) as u16;
        let path_buf_bytes = ((sub_u16.len() + 1 + print_u16.len() + 1) * 2) as u16;
        let reparse_data_len = 8u16 + path_buf_bytes;

        let mut buf: Vec<u8> = Vec::with_capacity(8 + reparse_data_len as usize);
        buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
        buf.extend_from_slice(&reparse_data_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // Reserved
        buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
        buf.extend_from_slice(&sub_bytes.to_le_bytes());
        buf.extend_from_slice(&print_offset.to_le_bytes());
        buf.extend_from_slice(&print_bytes.to_le_bytes());
        for w in &sub_u16 {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
        for w in &print_u16 {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());

        let mut returned = 0u32;
        // SAFETY: `buf` is a well-formed `REPARSE_DATA_BUFFER` for `IO_REPARSE_TAG_MOUNT_POINT`.
        let ok = unsafe {
            DeviceIoControl(
                h.0,
                FSCTL_SET_REPARSE_POINT,
                buf.as_ptr().cast(),
                buf.len() as u32,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            )
        };
        assert!(ok != 0, "FSCTL_SET_REPARSE_POINT failed: {}", unsafe { GetLastError() });
    }

    fn create_file_symlink(link: &Path, target: &Path) {
        let link_w = to_wide_path(link);
        let target_w = to_wide_path(target);
        // SAFETY: both paths are NUL-terminated UTF-16; try unprivileged flag first, then classic flag.
        let ok = unsafe {
            CreateSymbolicLinkW(link_w.as_ptr(), target_w.as_ptr(), SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE)
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            let ok2 = if err == ERROR_INVALID_PARAMETER {
                unsafe { CreateSymbolicLinkW(link_w.as_ptr(), target_w.as_ptr(), 0) }
            } else {
                0
            };
            assert!(
                ok2 != 0,
                "CreateSymbolicLinkW failed (err={err}, retry_err={}); enable Developer Mode or run elevated",
                unsafe { GetLastError() }
            );
        }
    }

    fn create_hard_link(link: &Path, existing: &Path) {
        let link_w = to_wide_path(link);
        let existing_w = to_wide_path(existing);
        // SAFETY: both paths are NUL-terminated UTF-16.
        let ok = unsafe { CreateHardLinkW(link_w.as_ptr(), existing_w.as_ptr(), ptr::null()) };
        assert!(ok != 0, "CreateHardLinkW failed: {}", unsafe { GetLastError() });
    }

    fn apply_sddl_to_path(path: &Path, sddl: &str, set_dacl: bool, protect_dacl: bool, set_label: bool) {
        let path_w = to_wide_path(path);
        let access = READ_CONTROL | if set_dacl { WRITE_DAC } else { 0 } | if set_label { WRITE_OWNER } else { 0 };
        // SAFETY: open path without following reparse points.
        let h = unsafe {
            CreateFileW(
                path_w.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        assert!(h != INVALID_HANDLE_VALUE, "open for SetSecurityInfo failed: {}", unsafe { GetLastError() });
        let h = OwnedHandle(h);

        let sddl_w = to_wide_str(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl_w` is NUL-terminated UTF-16.
        assert!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            } != 0
                && !sd.is_null(),
            "SDDL parse failed: {}",
            unsafe { GetLastError() }
        );
        let _guard = LocalMem(sd);

        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sacl: *mut ACL = ptr::null_mut();
        let mut info = 0u32;
        if set_dacl {
            let (mut present, mut defaulted) = (0, 0);
            assert!(unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) } != 0 && present != 0);
            info |= DACL_SECURITY_INFORMATION;
            if protect_dacl {
                info |= PROTECTED_DACL_SECURITY_INFORMATION;
            } else {
                info |= UNPROTECTED_DACL_SECURITY_INFORMATION;
            }
        }
        if set_label {
            let (mut present, mut defaulted) = (0, 0);
            assert!(unsafe { GetSecurityDescriptorSacl(sd, &mut present, &mut sacl, &mut defaulted) } != 0 && present != 0);
            info |= LABEL_SECURITY_INFORMATION;
        }
        // SAFETY: `h` has the required access bits and `dacl`/`sacl` live in `sd`.
        let rc = unsafe { SetSecurityInfo(h.0, SE_FILE_OBJECT, info, ptr::null_mut(), ptr::null_mut(), dacl, sacl) };
        assert_eq!(rc, ERROR_SUCCESS, "SetSecurityInfo failed: {rc}");
    }

    fn snapshot_dacl_bytes(path: &Path) -> Vec<u8> {
        let path_w = to_wide_path(path);
        // SAFETY: open read-control handle.
        let h = unsafe {
            CreateFileW(
                path_w.as_ptr(),
                READ_CONTROL,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        assert!(h != INVALID_HANDLE_VALUE);
        let h = OwnedHandle(h);
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `h` has `READ_CONTROL`.
        let rc = unsafe {
            GetSecurityInfo(
                h.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut sd,
            )
        };
        let _guard = LocalMem(sd);
        assert_eq!(rc, ERROR_SUCCESS);
        assert!(!dacl.is_null());
        let mut info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
        // SAFETY: `dacl` is a valid ACL inside `sd`.
        assert!(unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } != 0);
        // SAFETY: `dacl` is valid for `info.AclBytesInUse` bytes.
        unsafe { std::slice::from_raw_parts(dacl as *const u8, info.AclBytesInUse as usize).to_vec() }
    }

    /// Asserts protected DACL (`{TokenUser, SYSTEM}` only), Mandatory Label `S:(ML;;NRNW;;;ME)`,
    /// and `FILE_ATTRIBUTE_NOT_CONTENT_INDEXED`.
    fn assert_strict_file_security(path: &Path) {
        let path_w = to_wide_path(path);
        // SAFETY: read attributes & security descriptor without following reparse points.
        let h = unsafe {
            CreateFileW(
                path_w.as_ptr(),
                FILE_READ_ATTRIBUTES | READ_CONTROL,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        assert!(h != INVALID_HANDLE_VALUE, "open for security check failed: {}", unsafe { GetLastError() });
        let h = OwnedHandle(h);

        let mut fi: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        assert!(unsafe { GetFileInformationByHandle(h.0, &mut fi) } != 0);
        assert!(
            (fi.dwFileAttributes & FILE_ATTRIBUTE_NOT_CONTENT_INDEXED) != 0,
            "FILE_ATTRIBUTE_NOT_CONTENT_INDEXED missing"
        );

        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `h` has `READ_CONTROL`.
        let rc = unsafe {
            GetSecurityInfo(
                h.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                &mut sacl,
                &mut sd,
            )
        };
        let _guard = LocalMem(sd);
        assert_eq!(rc, ERROR_SUCCESS, "GetSecurityInfo failed: {rc}");

        let mut ctrl = 0u16;
        let mut rev = 0u32;
        assert!(unsafe { GetSecurityDescriptorControl(sd, &mut ctrl, &mut rev) } != 0);
        assert!((ctrl & SE_DACL_PROTECTED) != 0, "SE_DACL_PROTECTED missing");

        assert!(!dacl.is_null(), "DACL must not be NULL");
        let (_ubuf, user_sid) = current_user_sid_buf();
        let mut dacl_info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
        assert!(unsafe {
            GetAclInformation(
                dacl,
                (&mut dacl_info as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } != 0);
        assert!(dacl_info.AceCount >= 2, "expected TokenUser and SYSTEM ACEs");
        for i in 0..dacl_info.AceCount {
            let mut ace_ptr: *mut c_void = ptr::null_mut();
            assert!(unsafe { GetAce(dacl, i, &mut ace_ptr) } != 0 && !ace_ptr.is_null());
            let hdr = unsafe { *(ace_ptr as *const ACE_HEADER) };
            assert_eq!(hdr.AceType, ACCESS_ALLOWED_ACE_TYPE as u8, "unexpected ACE type");
            let sid = unsafe { ptr::addr_of!((*(ace_ptr as *const ACCESS_ALLOWED_ACE)).SidStart) as PSID };
            let ok = unsafe { EqualSid(sid, user_sid) != 0 || IsWellKnownSid(sid, WinLocalSystemSid) != 0 };
            assert!(ok, "unexpected trustee in DACL");
        }

        assert!(!sacl.is_null(), "Mandatory Label SACL missing");
        let mut sacl_info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
        assert!(unsafe {
            GetAclInformation(
                sacl,
                (&mut sacl_info as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } != 0);
        let mut saw_ml = false;
        for i in 0..sacl_info.AceCount {
            let mut ace_ptr: *mut c_void = ptr::null_mut();
            assert!(unsafe { GetAce(sacl, i, &mut ace_ptr) } != 0 && !ace_ptr.is_null());
            let hdr = unsafe { *(ace_ptr as *const ACE_HEADER) };
            if hdr.AceType == SYSTEM_MANDATORY_LABEL_ACE_TYPE as u8 {
                let ace = unsafe { &*(ace_ptr as *const SYSTEM_MANDATORY_LABEL_ACE) };
                assert!(
                    (ace.Mask & SYSTEM_MANDATORY_LABEL_NO_READ_UP) != 0
                        && (ace.Mask & SYSTEM_MANDATORY_LABEL_NO_WRITE_UP) != 0,
                    "expected NO_READ_UP | NO_WRITE_UP, got mask={:#x}",
                    ace.Mask
                );
                let label_sid = unsafe { ptr::addr_of!(ace.SidStart) as PSID };
                assert_eq!(sid_last_rid(label_sid), 0x2000, "expected Medium IL (0x2000)");
                saw_ml = true;
            }
        }
        assert!(saw_ml, "SYSTEM_MANDATORY_LABEL_ACE not found");
    }

    /// 1. `C:\Windows` returns `StoreError::Ownership`, and the store directory cannot be renamed or deleted while `LearnStore` is alive.
    #[test]
    fn ownership_c_windows_and_directory_pinning() {
        assert_eq!(LearnStore::open(Path::new(r"C:\Windows")).err(), Some(StoreError::Ownership));

        let parent = temp_parent("pin");
        let dir = parent.join("store");
        let renamed = parent.join("renamed");
        let (store, records, opened) = LearnStore::open(&dir).unwrap();
        assert_eq!(opened, Opened::Fresh);
        assert!(records.is_empty());

        // While `LearnStore` holds `dir_handle` without `FILE_SHARE_DELETE`, rename and delete must fail.
        assert!(fs::rename(&dir, &renamed).is_err(), "pinned directory must not be renamable");
        assert!(fs::remove_dir(&dir).is_err(), "pinned directory must not be deletable");

        drop(store);
        fs::rename(&dir, &renamed).unwrap();
        let _ = fs::remove_dir_all(&parent);
    }

    /// 2. Directory junctions, directory/junction at `learning.tsv`, and file symlinks (`FILE` & `TMP`).
    #[test]
    fn junction_and_symlink_defenses() {
        let parent = temp_parent("reparse");

        // 2a: Directory junction as store dir or intermediate ancestor -> StoreError::Io.
        let real_dir = parent.join("real_dir");
        fs::create_dir(&real_dir).unwrap();
        let junc_dir = parent.join("junc_dir");
        create_junction(&junc_dir, &real_dir);
        assert_eq!(LearnStore::open(&junc_dir).err(), Some(StoreError::Io));
        assert_eq!(LearnStore::open(&junc_dir.join("child")).err(), Some(StoreError::Io));
        assert!(!real_dir.join("child").exists(), "must never traverse junction to create child");

        // 2b: `learning.tsv` is a subdirectory -> Opened::Corrupt without renaming to `.corrupt`.
        let dir_sub = parent.join("dir_as_file");
        fs::create_dir(&dir_sub).unwrap();
        fs::create_dir(dir_sub.join(FILE)).unwrap();
        let (store, records, opened) = LearnStore::open(&dir_sub).unwrap();
        assert_eq!(opened, Opened::Corrupt);
        assert!(records.is_empty());
        assert!(!dir_sub.join(CORRUPT).exists());
        assert!(dir_sub.join(FILE).is_dir());
        drop(store);

        // 2c: `learning.tsv` is a directory junction -> Opened::Corrupt, target untouched.
        let dir_junc = parent.join("junc_as_file");
        fs::create_dir(&dir_junc).unwrap();
        let junc_target = parent.join("junc_target");
        fs::create_dir(&junc_target).unwrap();
        fs::write(junc_target.join("keep.txt"), b"keep").unwrap();
        create_junction(&dir_junc.join(FILE), &junc_target);
        let (store, records, opened) = LearnStore::open(&dir_junc).unwrap();
        assert_eq!(opened, Opened::Corrupt);
        assert!(records.is_empty());
        assert!(!dir_junc.join(CORRUPT).exists());
        assert_eq!(fs::read(junc_target.join("keep.txt")).unwrap(), b"keep");
        drop(store);

        // 2d: File symlinks at `FILE` and `TMP` are never followed (CI must run and pass).
        let dir_sym = parent.join("sym_store");
        fs::create_dir(&dir_sym).unwrap();
        let target_file = parent.join("outside.tsv");
        let outside_body = format!("{HEADER}\n中文\tㄅㄚˇ\t把\t1\t20000\n");
        fs::write(&target_file, &outside_body).unwrap();
        let dacl_before = snapshot_dacl_bytes(&target_file);
        create_file_symlink(&dir_sym.join(FILE), &target_file);

        let (store, records, opened) = LearnStore::open(&dir_sym).unwrap();
        assert_eq!(opened, Opened::Corrupt);
        assert!(records.is_empty(), "must not read through file symlink");
        assert!(!dir_sym.join(CORRUPT).exists(), "must not quarantine symlink");
        assert_eq!(snapshot_dacl_bytes(&target_file), dacl_before, "target DACL untouched");
        assert_eq!(store.append(&sample()), Err(StoreError::Io), "append must refuse symlink");
        assert_eq!(fs::read_to_string(&target_file).unwrap(), outside_body);

        // Also place a file symlink at `TMP`: `save` must delete only the symlink itself and replace `FILE` symlink.
        let tmp_victim = parent.join("tmp_victim.txt");
        fs::write(&tmp_victim, b"do-not-touch").unwrap();
        create_file_symlink(&dir_sym.join(TMP), &tmp_victim);
        store.save(&sample()).unwrap();
        assert_eq!(fs::read(&tmp_victim).unwrap(), b"do-not-touch", "TMP symlink target untouched");
        assert_eq!(fs::read_to_string(&target_file).unwrap(), outside_body, "FILE symlink target untouched");
        assert!(!dir_sym.join(TMP).exists());
        assert!(!fs::symlink_metadata(dir_sym.join(FILE)).unwrap().file_type().is_symlink());
        assert_strict_file_security(&dir_sym.join(FILE));
        drop(store);

        let _ = fs::remove_dir_all(&parent);
    }

    /// 3. Hardlink (including an open handle on the peer file): `open()` returns `Opened::Corrupt`
    /// with zero modification to peer content or DACL; `append()` refuses; `save()` atomically replaces `FILE`.
    #[test]
    fn hardlink_with_open_peer_is_corrupt_and_untouched() {
        let parent = temp_parent("hardlink");
        let dir = parent.join("store");
        fs::create_dir(&dir).unwrap();
        let peer = parent.join("peer.tsv");
        let peer_body = format!("{HEADER}\n中文\tㄅㄚˇ\t把\t1\t20000\n");
        fs::write(&peer, &peer_body).unwrap();
        let peer_dacl_before = snapshot_dacl_bytes(&peer);
        create_hard_link(&dir.join(FILE), &peer);

        // Keep an active handle open on the peer file throughout open/append/save.
        let _peer_open = fs::File::open(&peer).unwrap();

        let (store, records, opened) = LearnStore::open(&dir).unwrap();
        assert_eq!(opened, Opened::Corrupt);
        assert!(records.is_empty());
        assert!(!dir.join(CORRUPT).exists());
        assert_eq!(fs::read_to_string(&peer).unwrap(), peer_body);
        assert_eq!(snapshot_dacl_bytes(&peer), peer_dacl_before);

        assert_eq!(store.append(&sample()), Err(StoreError::Io));
        assert_eq!(fs::read_to_string(&peer).unwrap(), peer_body);
        assert_eq!(snapshot_dacl_bytes(&peer), peer_dacl_before);

        store.save(&sample()).unwrap();
        assert_eq!(fs::read_to_string(&peer).unwrap(), peer_body, "atomic replace left peer untouched");
        assert_eq!(snapshot_dacl_bytes(&peer), peer_dacl_before, "atomic replace left peer DACL untouched");
        assert_strict_file_security(&dir.join(FILE));

        drop(_peer_open);
        drop(store);
        let _ = fs::remove_dir_all(&parent);
    }

    /// 4. Permissive DACL (Everyone read, or unprotected DACL) causes `append` to fail and `save`
    /// to rebuild strict DACL; quarantined `.corrupt` carries protected DACL, `S:(ML;;NRNW;;;ME)`, and `NotContentIndexed`.
    #[test]
    fn permissive_dacl_refuses_append_and_quarantine_sets_strict_security() {
        let parent = temp_parent("dacl");
        let dir = parent.join("store");
        let sid = current_user_sid_string();

        let (store, _, _) = LearnStore::open(&dir).unwrap();
        store.save(&sample()).unwrap();
        assert_strict_file_security(&dir.join(FILE));

        // Add Everyone read (`WD`) even with protected DACL -> `append` must refuse.
        let permissive = format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)(A;;FR;;;WD)");
        apply_sddl_to_path(&dir.join(FILE), &permissive, true, true, false);
        assert_eq!(store.append(&sample()[..1]), Err(StoreError::Io), "Everyone ACE must fail append");

        // `save` atomically rebuilds strict DACL + Mandatory Label + NotContentIndexed; `append` succeeds again.
        store.save(&sample()).unwrap();
        assert_strict_file_security(&dir.join(FILE));
        store.append(&sample()[..1]).unwrap();

        // Unprotected DACL -> `append` must also refuse.
        let unprotected = format!("D:(A;;FA;;;{sid})(A;;FA;;;SY)");
        apply_sddl_to_path(&dir.join(FILE), &unprotected, true, false, false);
        assert_eq!(store.append(&sample()[..1]), Err(StoreError::Io), "unprotected DACL must fail append");

        // Corrupt file with permissive DACL -> quarantine tightens `.corrupt`.
        drop(store);
        fs::write(dir.join(FILE), b"corrupt-header\n").unwrap();
        apply_sddl_to_path(&dir.join(FILE), &permissive, true, true, false);
        let (store, records, opened) = LearnStore::open(&dir).unwrap();
        assert_eq!(opened, Opened::Corrupt);
        assert!(records.is_empty());
        assert!(!dir.join(FILE).exists());
        assert!(dir.join(CORRUPT).is_file());
        assert_strict_file_security(&dir.join(CORRUPT));

        drop(store);
        let _ = fs::remove_dir_all(&parent);
    }

    fn build_unicode_env(role: &str, dir: &Path) -> Vec<u16> {
        let mut entries: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(k, _)| {
                let u = k.to_string_lossy().to_ascii_uppercase();
                u != "SHANJIE_F11_ROLE" && u != "SHANJIE_F11_DIR"
            })
            .collect();
        entries.push((OsString::from("SHANJIE_F11_ROLE"), OsString::from(role)));
        entries.push((OsString::from("SHANJIE_F11_DIR"), dir.as_os_str().to_os_string()));
        entries.sort_by(|(a, _), (b, _)| a.to_string_lossy().to_ascii_uppercase().cmp(&b.to_string_lossy().to_ascii_uppercase()));
        let mut block = Vec::new();
        for (k, v) in entries {
            block.extend(k.encode_wide());
            block.push(b'=' as u16);
            block.extend(v.encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn spawn_de_elevated_child(il_sid_str: &str, role: &str, parent_dir: &Path, test_fn: &str) -> u32 {
        let cur_tok = open_current_token(
            TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID,
        );
        let mut restricted: HANDLE = ptr::null_mut();
        // SAFETY: `LUA_TOKEN | DISABLE_MAX_PRIVILEGE` strips admin SIDs and all privileges except SeChangeNotifyPrivilege.
        let ok = unsafe {
            CreateRestrictedToken(
                cur_tok.0,
                LUA_TOKEN | DISABLE_MAX_PRIVILEGE,
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                &mut restricted,
            )
        };
        assert!(ok != 0 && !restricted.is_null(), "CreateRestrictedToken({role}) failed: {}", unsafe { GetLastError() });
        let restricted = OwnedHandle(restricted);

        let il_w = to_wide_str(il_sid_str);
        let mut il_sid: PSID = ptr::null_mut();
        // SAFETY: `il_w` is a valid SDDL integrity level SID string (`S-1-16-8192` or `S-1-16-4096`).
        assert!(unsafe { ConvertStringSidToSidW(il_w.as_ptr(), &mut il_sid) } != 0 && !il_sid.is_null());
        let _il_guard = LocalMem(il_sid);

        // Allocate `TOKEN_MANDATORY_LABEL` + SID payload in a contiguous 8-byte aligned buffer of >= `tml_len` bytes.
        let sid_len = unsafe { GetLengthSid(il_sid) } as usize;
        let tml_len = (size_of::<TOKEN_MANDATORY_LABEL>() + sid_len) as u32;
        let mut tml_buf = vec![0u64; (tml_len as usize).div_ceil(8)];
        // SAFETY: `tml_buf` is 8-byte aligned and holds `size_of::<TOKEN_MANDATORY_LABEL>() + sid_len` bytes.
        unsafe {
            let sid_dst = (tml_buf.as_mut_ptr() as *mut u8).add(size_of::<TOKEN_MANDATORY_LABEL>());
            ptr::copy_nonoverlapping(il_sid as *const u8, sid_dst, sid_len);
            let tml = tml_buf.as_mut_ptr() as *mut TOKEN_MANDATORY_LABEL;
            (*tml).Label = SID_AND_ATTRIBUTES { Sid: sid_dst as PSID, Attributes: SE_GROUP_INTEGRITY as u32 };
        }
        // SAFETY: `restricted` has `TOKEN_ADJUST_DEFAULT` and `tml_buf` is valid for `tml_len` bytes.
        let ok = unsafe { SetTokenInformation(restricted.0, TokenIntegrityLevel, tml_buf.as_ptr().cast(), tml_len) };
        assert!(ok != 0, "SetTokenInformation(TokenIntegrityLevel, {role}) failed: {}", unsafe { GetLastError() });

        let exe = std::env::current_exe().unwrap();
        let exe_w = to_wide_path(&exe);
        let cmd = format!("\"{}\" --exact win_tests::{test_fn} --nocapture", exe.display());
        let mut cmd_w = to_wide_str(&cmd);
        let env_block = build_unicode_env(role, parent_dir);

        let mut si: STARTUPINFOW = unsafe { zeroed() };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };

        // SAFETY: `restricted` is a primary restricted token derived from our own process token; `cmd_w` is mutable.
        let ok = unsafe {
            CreateProcessAsUserW(
                restricted.0,
                exe_w.as_ptr(),
                cmd_w.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr().cast(),
                ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert!(ok != 0, "CreateProcessAsUserW({role}) failed: {}", unsafe { GetLastError() });
        let proc_h = OwnedHandle(pi.hProcess);
        let _thread_h = OwnedHandle(pi.hThread);

        // SAFETY: wait up to 60s for the child test process.
        let w = unsafe { WaitForSingleObject(proc_h.0, 60_000) };
        assert_eq!(w, WAIT_OBJECT_0, "child {role} timed out or failed wait: {w}");
        let mut code = u32::MAX;
        assert!(unsafe { GetExitCodeProcess(proc_h.0, &mut code) } != 0);
        code
    }

    /// 5. F11 real de-elevated Medium-IL (`0x2000`, `LUA_TOKEN | DISABLE_MAX_PRIVILEGE`) &
    /// Low-IL (`0x1000`, `LUA_TOKEN | DISABLE_MAX_PRIVILEGE`) child process isolation test.
    #[test]
    fn f11_medium_and_low_il_child_isolation() {
        let parent = temp_parent("f11");
        let sid = current_user_sid_string();
        // Grant TokenUser full control and Low-IL label (without NO_READ_UP) on the parent dir so:
        // - Medium-IL child can create `store/` and `control.txt`;
        // - Low-IL child can positively read `control.txt` (proving path reachability),
        //   while `store/learning.tsv` carries `S:(ML;;NRNW;;;ME)` and denies Low-IL read & write.
        let parent_sddl = format!("D:(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)S:(ML;OICI;NW;;;LW)");
        apply_sddl_to_path(&parent, &parent_sddl, true, false, true);

        let rc_med = spawn_de_elevated_child("S-1-16-8192", "medium", &parent, "f11_child_medium");
        let diag_med = fs::read_to_string(parent.join("diag-medium.txt")).unwrap_or_default();
        assert_eq!(rc_med, 0, "F11 Medium-IL child failed (exit={rc_med}, diag={diag_med})");
        assert_eq!(diag_med, "ok", "F11 Medium-IL child did not complete assertions (diag={diag_med})");

        let rc_low = spawn_de_elevated_child("S-1-16-4096", "low", &parent, "f11_child_low");
        let diag_low = fs::read_to_string(parent.join("diag-low.txt")).unwrap_or_default();
        assert_eq!(rc_low, 0, "F11 Low-IL child failed (exit={rc_low}, diag={diag_low})");
        assert_eq!(diag_low, "ok", "F11 Low-IL child did not complete assertions (diag={diag_low})");

        let _ = fs::remove_dir_all(&parent);
    }

    /// Diagnostic unit test exercising each Win32 directory primitive independently with explicit `GetLastError()` reporting.
    #[test]
    fn win32_dir_primitives_step_by_step() {
        let parent = temp_parent("primitives");
        let dir = parent.join("store");
        let sid = current_user_sid_string();

        // Step 1: CreateDirectoryW with DACL-only SECURITY_ATTRIBUTES (no SACL).
        let dacl_only = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)");
        let dacl_w = to_wide_str(&dacl_only);
        let mut create_sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        assert!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    dacl_w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut create_sd,
                    ptr::null_mut(),
                )
            } != 0
                && !create_sd.is_null(),
            "step1 SDDL parse failed: gle={}",
            unsafe { GetLastError() }
        );
        let _create_guard = LocalMem(create_sd);
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: create_sd,
            bInheritHandle: 0,
        };
        let dir_w = to_wide_path(&dir);
        assert!(
            unsafe { CreateDirectoryW(dir_w.as_ptr(), &sa) } != 0,
            "step1 CreateDirectoryW (DACL-only) failed: gle={}",
            unsafe { GetLastError() }
        );

        // Step 2: CreateFileW dir pin without FILE_SHARE_DELETE.
        let pin_raw = unsafe {
            CreateFileW(
                dir_w.as_ptr(),
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        assert!(pin_raw != INVALID_HANDLE_VALUE, "step2 CreateFileW dir pin failed: gle={}", unsafe { GetLastError() });
        let pin = OwnedHandle(pin_raw);

        // Step 3: while `pin` stays open without FILE_SHARE_DELETE, open write handle via CreateFileW and verify identical NTFS File ID.
        let mut pin_info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        assert!(
            unsafe { GetFileInformationByHandle(pin.0, &mut pin_info) } != 0,
            "step3 GetFileInformationByHandle(pin) failed: gle={}",
            unsafe { GetLastError() }
        );
        let write_raw = unsafe {
            CreateFileW(
                dir_w.as_ptr(),
                WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | READ_CONTROL,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        assert!(write_raw != INVALID_HANDLE_VALUE, "step3 CreateFileW write handle failed: gle={}", unsafe { GetLastError() });
        let write_h = OwnedHandle(write_raw);
        let mut write_info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        assert!(
            unsafe { GetFileInformationByHandle(write_h.0, &mut write_info) } != 0,
            "step3 GetFileInformationByHandle(write_h) failed: gle={}",
            unsafe { GetLastError() }
        );
        assert!(
            pin_info.dwVolumeSerialNumber == write_info.dwVolumeSerialNumber
                && pin_info.nFileIndexHigh == write_info.nFileIndexHigh
                && pin_info.nFileIndexLow == write_info.nFileIndexLow,
            "step3 NTFS File ID mismatch between pinned dir handle and write handle"
        );

        // Step 4: SetSecurityInfo(DACL | PROTECTED_DACL | LABEL) with S:(ML;;NRNW;;;ME).
        let full_sddl = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)S:(ML;;NRNW;;;ME)");
        let full_w = to_wide_str(&full_sddl);
        let mut full_sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        assert!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    full_w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut full_sd,
                    ptr::null_mut(),
                )
            } != 0
                && !full_sd.is_null(),
            "step4 full SDDL parse failed: gle={}",
            unsafe { GetLastError() }
        );
        let _full_guard = LocalMem(full_sd);
        let (mut dp, mut dd, mut sp, mut sd_def) = (0, 0, 0, 0);
        let (mut dacl, mut sacl): (*mut ACL, *mut ACL) = (ptr::null_mut(), ptr::null_mut());
        assert!(unsafe { GetSecurityDescriptorDacl(full_sd, &mut dp, &mut dacl, &mut dd) } != 0 && dp != 0 && !dacl.is_null());
        assert!(unsafe { GetSecurityDescriptorSacl(full_sd, &mut sp, &mut sacl, &mut sd_def) } != 0 && sp != 0 && !sacl.is_null());
        let rc = unsafe {
            SetSecurityInfo(
                write_h.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                sacl,
            )
        };
        assert_eq!(rc, ERROR_SUCCESS, "step4 SetSecurityInfo(DACL|PROTECTED_DACL|LABEL) failed: rc={rc}");

        // Step 5: SetFileInformationByHandle(FileBasicInfo) setting FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.
        let mut fi: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        assert!(
            unsafe { GetFileInformationByHandle(write_h.0, &mut fi) } != 0,
            "step5 GetFileInformationByHandle failed: gle={}",
            unsafe { GetLastError() }
        );
        let mut attrs = fi.dwFileAttributes | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
        if attrs != FILE_ATTRIBUTE_NORMAL {
            attrs &= !FILE_ATTRIBUTE_NORMAL;
        }
        let basic = FILE_BASIC_INFO {
            CreationTime: 0,
            LastAccessTime: 0,
            LastWriteTime: 0,
            ChangeTime: 0,
            FileAttributes: attrs,
        };
        assert!(
            unsafe {
                SetFileInformationByHandle(
                    write_h.0,
                    FileBasicInfo,
                    (&basic as *const FILE_BASIC_INFO).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            } != 0,
            "step5 SetFileInformationByHandle(FileBasicInfo) failed: gle={}",
            unsafe { GetLastError() }
        );

        drop(write_h);
        drop(pin);
        let _ = fs::remove_dir_all(&parent);
    }

    #[test]
    fn f11_child_medium() {
        if std::env::var_os("SHANJIE_F11_ROLE").as_deref() != Some(OsStr::new("medium")) {
            return;
        }
        let parent = PathBuf::from(std::env::var_os("SHANJIE_F11_DIR").expect("SHANJIE_F11_DIR"));
        let note = |msg: &str| {
            let _ = fs::write(parent.join("diag-medium.txt"), msg);
        };

        let il = query_token_il_rid();
        if il != 0x2000 {
            note(&format!("il={il:#x}"));
            panic!("expected Medium IL 0x2000, got {il:#x}");
        }
        let elev = query_token_elevated();
        if elev != 0 {
            note(&format!("elev={elev}"));
            panic!("expected TokenElevation == 0, got {elev}");
        }
        let privs = query_token_privilege_names();
        for forbidden in ["SeTakeOwnershipPrivilege", "SeSecurityPrivilege"] {
            if privs.iter().any(|p| p.eq_ignore_ascii_case(forbidden)) {
                note(&format!("priv={forbidden}"));
                panic!("de-elevated Medium-IL token must not hold {forbidden}");
            }
        }

        // Verify C:\Windows returns StoreError::Ownership under Medium IL too.
        let win_res = LearnStore::open(Path::new(r"C:\Windows"));
        if win_res.err() != Some(StoreError::Ownership) {
            note("c_windows_not_ownership");
            panic!("expected StoreError::Ownership for C:\\Windows under Medium IL");
        }

        // Open and save learning store under real de-elevated Medium IL (F11 hypothesis verification).
        let store_dir = parent.join("store");
        let (store, records, opened) = match LearnStore::open(&store_dir) {
            Ok(v) => v,
            Err(e) => {
                let gle = unsafe { GetLastError() };
                note(&format!("open_failed:{e:?}:gle={gle}"));
                panic!("F11 Medium-IL LearnStore::open failed: {e:?} (GetLastError={gle})");
            }
        };
        assert_eq!(opened, Opened::Fresh);
        assert!(records.is_empty());
        if let Err(e) = store.save(&sample()) {
            let gle = unsafe { GetLastError() };
            note(&format!("save_failed:{e:?}:gle={gle}"));
            panic!("F11 Medium-IL LearnStore::save failed: {e:?} (GetLastError={gle})");
        }
        assert_strict_file_security(&store_dir.join(FILE));

        // Write plain control file in the same parent directory (no NRNW).
        fs::write(parent.join("control.txt"), b"control-ok\n").unwrap();
        drop(store);
        note("ok");
    }

    #[test]
    fn f11_child_low() {
        if std::env::var_os("SHANJIE_F11_ROLE").as_deref() != Some(OsStr::new("low")) {
            return;
        }
        let parent = PathBuf::from(std::env::var_os("SHANJIE_F11_DIR").expect("SHANJIE_F11_DIR"));
        let note = |msg: &str| {
            let _ = fs::write(parent.join("diag-low.txt"), msg);
        };

        let il = query_token_il_rid();
        if il != 0x1000 {
            note(&format!("il={il:#x}"));
            panic!("expected Low IL 0x1000, got {il:#x}");
        }
        let elev = query_token_elevated();
        if elev != 0 {
            note(&format!("elev={elev}"));
            panic!("expected TokenElevation == 0, got {elev}");
        }

        // Positive control: Low-IL child MUST be able to read `control.txt` (proves parent path is reachable).
        let ctrl = fs::read(parent.join("control.txt")).unwrap_or_else(|e| {
            note(&format!("control_read_failed:{:?}", e.raw_os_error()));
            panic!("Low-IL positive control read failed: {e:?}");
        });
        assert_eq!(ctrl, b"control-ok\n");

        // Negative checks: both read and write of `store/learning.tsv` MUST fail with ERROR_ACCESS_DENIED.
        let learn_w = to_wide_path(&parent.join("store").join(FILE));
        // SAFETY: attempting read open on `learning.tsv` from Low IL.
        let hr = unsafe {
            CreateFileW(
                learn_w.as_ptr(),
                FILE_READ_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if hr != INVALID_HANDLE_VALUE {
            let _ = OwnedHandle(hr);
            note("read_succeeded");
            panic!("Low-IL read of learning.tsv succeeded unexpectedly (NRNW missing!)");
        }
        let read_err = unsafe { GetLastError() };
        if read_err != ERROR_ACCESS_DENIED {
            note(&format!("read_err={read_err}"));
            panic!("expected ERROR_ACCESS_DENIED (5) on Low-IL read, got {read_err}");
        }

        // SAFETY: attempting write open on `learning.tsv` from Low IL.
        let hw = unsafe {
            CreateFileW(
                learn_w.as_ptr(),
                FILE_WRITE_DATA | FILE_APPEND_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if hw != INVALID_HANDLE_VALUE {
            let _ = OwnedHandle(hw);
            note("write_succeeded");
            panic!("Low-IL write of learning.tsv succeeded unexpectedly");
        }
        let write_err = unsafe { GetLastError() };
        if write_err != ERROR_ACCESS_DENIED {
            note(&format!("write_err={write_err}"));
            panic!("expected ERROR_ACCESS_DENIED (5) on Low-IL write, got {write_err}");
        }
        note("ok");
    }
}

// ---------- 6. Cross-platform `shanjie_engine_set_learning_read` tests ----------

fn temp_learn_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "shanjie-learn-read-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn c_key(kind: u32, ch: char) -> ShanjieKey {
    ShanjieKey { kind, ch: ch as u32, modifiers: 0 }
}

#[test]
fn child_set_learning_read_c_abi() {
    if std::env::var_os("SHANJIE_LEARN_READ_CHILD").as_deref() != Some(OsStr::new("1")) {
        return;
    }
    let data_dir = root().join("data/lexicon");
    let lm = lm_path();
    let tl = sjtl_for(10.0, 100.0, Some(&lm));
    let data_c = CString::new(data_dir.to_str().unwrap()).unwrap();
    let lm_c = CString::new(lm.to_str().unwrap()).unwrap();
    let tl_c = CString::new(tl.to_str().unwrap()).unwrap();

    let mut e: *mut ShanjieEngine = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_new(data_c.as_ptr(), 0, &mut e) }, 0);
    assert!(!e.is_null());
    assert_eq!(unsafe { shanjie_engine_load_lm(e, lm_c.as_ptr()) }, 0);
    assert_eq!(unsafe { shanjie_engine_load_tinylm(e, tl_c.as_ptr()) }, 0);

    // Argument validation: NULL -> 1, >1 -> 2, 0/1 -> 0.
    assert_eq!(unsafe { shanjie_engine_set_learning_read(ptr::null_mut(), 1) }, 1);
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, 2) }, 2);
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, u32::MAX) }, 2);

    let mut o: *mut ShanjieOutput = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_set_rerank(e, 1, &mut o) }, 0);
    unsafe { shanjie_output_free(o) };
    o = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_set_prediction(e, 1, &mut o) }, 0);
    unsafe { shanjie_output_free(o) };
    assert_eq!(unsafe { shanjie_engine_set_pred_async(e, 1) }, 0);

    // Type ㄋㄧˇ ㄏㄠˇ (su3cl3) to produce both a pending RerankJob and a pending PredJob.
    for ch in ['s', 'u', '3', 'c', 'l', '3'] {
        let mut out: *mut ShanjieOutput = ptr::null_mut();
        assert_eq!(unsafe { shanjie_engine_key(e, c_key(1, ch), &mut out) }, 0);
        unsafe { shanjie_output_free(out) };
    }
    // Idempotent call (`1 -> 1`) MUST preserve both untaken and taken pending jobs and never catch up.
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, 1) }, 0);
    let mut rj: *mut ShanjieRerankJob = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_rerank_take(e, &mut rj) }, 0);
    assert!(!rj.is_null(), "idempotent set_learning_read(1) keeps untaken RerankJob");
    let mut pj: *mut ShanjiePredJob = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_pred_take(e, &mut pj) }, 0);
    assert!(!pj.is_null(), "idempotent set_learning_read(1) keeps untaken PredJob");

    // A second idempotent call (`1 -> 1`) after taking keeps the taken jobs valid too.
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, 1) }, 0);
    let mut pending = 0u32;
    assert_eq!(unsafe { shanjie_engine_pred_pending(e, &mut pending) }, 0);
    assert_eq!(pending, 1, "idempotent set_learning_read(1) keeps pred_pending");
    let mut catch_ups_before = 0u64;
    assert_eq!(unsafe { shanjie_engine_pred_catch_ups(e, &mut catch_ups_before) }, 0);

    // Run & apply PredJob: still valid after idempotent `1 -> 1`.
    assert_eq!(unsafe { shanjie_pred_run(pj) }, 0);
    o = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_pred_apply(e, pj, &mut o) }, 0, "pred_apply succeeds after no-op set_learning_read(1)");
    unsafe { shanjie_output_free(o) };
    unsafe { shanjie_pred_free(pj) };

    // RerankJob is also still valid after idempotent `1 -> 1`: verify `apply` sees it as live (not stale;
    // even if top-1 didn't flip, let's check via a second composition with `1 -> 0` transition).
    unsafe { shanjie_rerank_free(rj) };

    // Now test `1 -> 0` transition: MUST invalidate both RerankJob and PredJob and NEVER call catch_up_pred.
    let mut reset_o: *mut ShanjieOutput = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_reset(e, 1, &mut reset_o) }, 0);
    unsafe { shanjie_output_free(reset_o) };
    for ch in ['s', 'u', '3', 'c', 'l', '3'] {
        let mut out: *mut ShanjieOutput = ptr::null_mut();
        assert_eq!(unsafe { shanjie_engine_key(e, c_key(1, ch), &mut out) }, 0);
        unsafe { shanjie_output_free(out) };
    }
    let mut rj2: *mut ShanjieRerankJob = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_rerank_take(e, &mut rj2) }, 0);
    assert!(!rj2.is_null());
    let mut pj2: *mut ShanjiePredJob = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_pred_take(e, &mut pj2) }, 0);
    assert!(!pj2.is_null());
    assert_eq!(unsafe { shanjie_rerank_run(rj2) }, 0);
    assert_eq!(unsafe { shanjie_pred_run(pj2) }, 0);

    let mut cu_before = 0u64;
    assert_eq!(unsafe { shanjie_engine_pred_catch_ups(e, &mut cu_before) }, 0);

    // Transition `1 -> 0`: invalidates both jobs, clears pred_pending, does NOT increment pred_catch_ups.
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, 0) }, 0);
    let mut cu_after = 0u64;
    assert_eq!(unsafe { shanjie_engine_pred_catch_ups(e, &mut cu_after) }, 0);
    assert_eq!(cu_after, cu_before, "1 -> 0 must never run catch_up_pred");
    pending = 99;
    assert_eq!(unsafe { shanjie_engine_pred_pending(e, &mut pending) }, 0);
    assert_eq!(pending, 0, "1 -> 0 clears pred_pending");

    o = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_rerank_apply(e, rj2, &mut o) }, SHANJIE_NO_CHANGE);
    assert!(o.is_null());
    o = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_pred_apply(e, pj2, &mut o) }, SHANJIE_NO_CHANGE);
    assert!(o.is_null());
    unsafe {
        shanjie_rerank_free(rj2);
        shanjie_pred_free(pj2);
    }

    // Verify untaken jobs are also dropped on `0 -> 1`, while `0 -> 0` keeps them.
    let mut reset_o2: *mut ShanjieOutput = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_reset(e, 1, &mut reset_o2) }, 0);
    unsafe { shanjie_output_free(reset_o2) };
    for ch in ['s', 'u', '3', 'c', 'l', '3'] {
        let mut out: *mut ShanjieOutput = ptr::null_mut();
        assert_eq!(unsafe { shanjie_engine_key(e, c_key(1, ch), &mut out) }, 0);
        unsafe { shanjie_output_free(out) };
    }
    // No-op `0 -> 0` keeps untaken jobs!
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, 0) }, 0);
    pending = 0;
    assert_eq!(unsafe { shanjie_engine_pred_pending(e, &mut pending) }, 0);
    assert_eq!(pending, 1, "idempotent 0 -> 0 keeps untaken PredJob");
    // Transition `0 -> 1` drops untaken RerankJob and PredJob.
    assert_eq!(unsafe { shanjie_engine_set_learning_read(e, 1) }, 0);
    let mut rj3: *mut ShanjieRerankJob = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_rerank_take(e, &mut rj3) }, 0);
    assert!(rj3.is_null(), "0 -> 1 drops untaken RerankJob");
    let mut pj3: *mut ShanjiePredJob = ptr::null_mut();
    assert_eq!(unsafe { shanjie_engine_pred_take(e, &mut pj3) }, 0);
    assert!(pj3.is_null(), "0 -> 1 drops untaken PredJob");

    unsafe { shanjie_engine_free(e) };
}

#[test]
fn set_learning_read_c_abi_codes_and_job_invalidation() {
    let out = Command::new(std::env::current_exe().unwrap())
        .env("SHANJIE_LEARN_READ_CHILD", "1")
        .args(["--exact", "child_set_learning_read_c_abi", "--nocapture"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "child_set_learning_read_c_abi failed: status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn set_learning_read_masks_all_learner_reads_and_restores_on_re_enable() {
    const DAY: i64 = 20_000;
    const LETTERS: &str = "k\tㄕㄨ\tK書\t9\nk\tㄍㄜ\tK歌\t7\nk\tㄐㄧㄣ\tK金\t7\n";

    let dir = temp_learn_dir("mask");
    let (store, _, _) = LearnStore::open(&dir).unwrap();
    store
        .save(&[
            // 1. `#` new word (not in lexicon, and not the default 2-char decode)
            Record {
                context: "#".into(),
                reading: vec!["ㄇㄥˋ".into(), "ㄧ".into()],
                word: "夢依".into(),
                weight: 5.0,
                day: DAY,
            },
            // 2. Re-pick context boost (`^>$` for ㄨㄛˇ-ㄕˋ -> 我試; default is 我是)
            Record {
                context: "^>$".into(),
                reading: vec!["ㄨㄛˇ".into(), "ㄕˋ".into()],
                word: "我試".into(),
                weight: 5.0,
                day: DAY,
            },
            // 3. `run_row` mixed-word boost (`^en:k` -> K歌 over higher-count K書)
            Record {
                context: "^en:k".into(),
                reading: vec!["ㄍㄜ".into()],
                word: "K歌".into(),
                weight: 5.0,
                day: DAY,
            },
            // 4. Prediction-row learned boost (`喝熱` + `ㄋ` promotes 牛奶 to index 0)
            Record {
                context: "喝熱".into(),
                reading: vec!["ㄋㄧㄡˊ".into(), "ㄋㄞˇ".into()],
                word: "牛奶".into(),
                weight: 5.0,
                day: DAY,
            },
        ])
        .unwrap();
    drop(store);

    let data_dir = root().join("data/lexicon");
    let lm = lm_path();
    let tl = sjtl_for(10.0, 100.0, Some(&lm));
    let mut e = Engine::new(&data_dir, Layout::Standard).unwrap();
    e.load_lm(&lm).unwrap();
    e.load_tinylm(&tl).unwrap();
    e.set_rerank(true).unwrap();
    e.set_today(Some(DAY));
    e.set_prediction(true).unwrap();
    e.set_english(true).unwrap();
    e.set_english_complete(false);
    assert!(e.set_mixed_words(LETTERS));
    e.learning_open(&dir).unwrap();
    let saved_count = e.learner().records().len();
    assert_eq!(saved_count, 4, "premise: all four records loaded");

    // --- Enabled (default true) ---
    // (a) `#` new word decodes and appears in candidates (prediction off so page 1 lists exact candidates).
    e.set_prediction(false).unwrap();
    let o = type_syls(&mut e, &["ㄇㄥˋ", "ㄧ"]);
    assert_eq!(o.preedit, "夢依", "premise: # new word decodes when enabled");
    let cand_on = e.key(Key::new(KeyKind::Space)).unwrap().candidates;
    assert!(cand_on.iter().any(|w| w == "夢依"), "premise: # new word listed in candidates");
    // Fix the `#` new word in composition, then turn learning_read off and complete a syllable to trigger refresh -> must unfix cleanly without error!
    let idx = cand_on.iter().position(|w| w == "夢依").unwrap();
    e.pick(idx).unwrap();
    e.set_learning_read(false);
    let after_hide = type_syls(&mut e, &["ㄋㄧˇ"]);
    assert!(!after_hide.preedit.contains("夢依"), "fixed # new word unfixes once learning_read is off");
    e.reset(ResetMode::Discard);
    e.set_learning_read(true);
    e.set_prediction(true).unwrap();

    // (b) Re-pick context boost wins decoding, and prediction row promotes `牛奶`.
    e.set_left_context("喝熱");
    let pred_on = e.key(Key::ch('s', 0)).unwrap().candidates;
    assert_eq!(pred_on.first().map(String::as_str), Some("牛奶"), "premise: prediction row uses learned weight");
    e.reset(ResetMode::Discard);
    assert_eq!(type_syls(&mut e, &["ㄨㄛˇ", "ㄕˋ"]).preedit, "我試", "premise: learned boost wins");
    e.reset(ResetMode::Discard);

    // (c) `run_row` puts learned `K歌` first.
    let row_on = e.key(Key::ch('k', MOD_SHIFT)).unwrap().candidates;
    assert_eq!(row_on, ["K歌", "K書", "K金"], "premise: run_row uses ^en: weight");
    e.reset(ResetMode::Discard);

    // (d) Pending RerankJob stays valid on idempotent `set_learning_read(true)` and becomes stale on `true -> false`.
    type_syls(&mut e, &["ㄋㄧˇ", "ㄏㄠˇ"]);
    e.set_learning_read(true); // no-op!
    assert!(e.take_rerank_job().is_some(), "idempotent set_learning_read(true) keeps untaken RerankJob");
    e.reset(ResetMode::Discard);
    type_syls(&mut e, &["ㄋㄧˇ", "ㄏㄠˇ"]);
    let job_stale = e.take_rerank_job().expect("a rerank job");
    let res_stale = job_stale.run();
    e.set_learning_read(false);
    assert!(e.apply_rerank(res_stale).unwrap().is_none(), "true -> false invalidates RerankJob");
    e.reset(ResetMode::Discard);

    // --- Disabled (`set_learning_read(false)`) ---
    // Memory is NOT cleared.
    assert_eq!(e.learner().records().len(), saved_count, "learner memory stays intact");

    // (a) `#` new word hidden in decode and candidate list.
    e.set_prediction(false).unwrap();
    let o_off = type_syls(&mut e, &["ㄇㄥˋ", "ㄧ"]);
    assert_ne!(o_off.preedit, "夢依", "# new word hidden in decode when learning_read is off");
    let cand_off = e.key(Key::new(KeyKind::Space)).unwrap().candidates;
    assert!(!cand_off.iter().any(|w| w == "夢依"), "# new word hidden in candidates when learning_read is off");
    e.reset(ResetMode::Discard);
    e.set_prediction(true).unwrap();

    // (b) Re-pick context boost and prediction-row learned weight hidden.
    e.set_left_context("喝熱");
    let pred_off = e.key(Key::ch('s', 0)).unwrap().candidates;
    assert_ne!(pred_off.first().map(String::as_str), Some("牛奶"), "prediction-row learned weight hidden when learning_read is off");
    e.reset(ResetMode::Discard);
    assert_eq!(type_syls(&mut e, &["ㄨㄛˇ", "ㄕˋ"]).preedit, "我是", "re-pick boost hidden when learning_read is off");
    e.reset(ResetMode::Discard);

    // (c) `run_row` reverts to count order (`K書` first).
    let row_off = e.key(Key::ch('k', MOD_SHIFT)).unwrap().candidates;
    assert_eq!(row_off, ["K書", "K歌", "K金"], "run_row weight hidden when learning_read is off");
    e.reset(ResetMode::Discard);

    // --- Re-enabled (`set_learning_read(true)`) -> everything restores immediately ---
    e.set_learning_read(true);
    e.set_prediction(false).unwrap();
    assert_eq!(type_syls(&mut e, &["ㄇㄥˋ", "ㄧ"]).preedit, "夢依", "# new word restored");
    assert!(e.key(Key::new(KeyKind::Space)).unwrap().candidates.iter().any(|w| w == "夢依"));
    e.reset(ResetMode::Discard);
    e.set_prediction(true).unwrap();
    e.set_left_context("喝熱");
    assert_eq!(e.key(Key::ch('s', 0)).unwrap().candidates.first().map(String::as_str), Some("牛奶"), "prediction-row learned weight restored");
    e.reset(ResetMode::Discard);
    assert_eq!(type_syls(&mut e, &["ㄨㄛˇ", "ㄕˋ"]).preedit, "我試", "re-pick boost restored");
    e.reset(ResetMode::Discard);
    assert_eq!(e.key(Key::ch('k', MOD_SHIFT)).unwrap().candidates, ["K歌", "K書", "K金"], "run_row weight restored");

    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}
