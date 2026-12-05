//! Hardened embedded MSI extractor (WIN-W11 S2).
//!
//! Security properties:
//! - Reads `RT_RCDATA` ID 101 from the current module, checks size (`0 < len <= 256 MiB`) and OLE2 magic.
//! - Generates a 128-bit cryptographic random directory name (`shanjie-setup-<32-hex>`) via dynamically loaded `bcrypt.dll!BCryptGenRandom`.
//! - Creates the directory atomically with a protected DACL (`D:P`):
//!   - Elevated: `<SystemWindowsDirectory>\Temp` with `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)`.
//!   - Non-elevated: user temp dir with `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})S:(ML;;NW;;;ME)`.
//!   - Fails closed on `ERROR_ALREADY_EXISTS` (never reuses an existing directory).
//! - Pins the created directory with `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT` and NO `FILE_SHARE_DELETE`,
//!   verifies `!FILE_ATTRIBUTE_REPARSE_POINT` and directory owner.
//! - Writes `bopomola-<ver>-<arch>.msi` (`x64` or `arm64`, by the build target) with `CREATE_NEW | FILE_FLAG_OPEN_REPARSE_POINT` while streaming SHA-256; aborts and deletes on mismatch
//!   against compile-time `EMBEDDED_MSI_SHA256`.
//! - RAII `Drop` removes the extracted MSI and directory on every exit path (success, cancel, failure, panic).

#[cfg(windows)]
use crate::progress::ERR_EXTRACT_TEMP_FAILED;
use crate::progress::{ERR_EXTRACT_HASH_MISMATCH, ERR_EXTRACT_RESOURCE_MISSING};
use crate::sha256::{self, Sha256};
use crate::version::Version;

/// Embedded MSI resource type (`RT_RCDATA = 10`) and resource ID (`101`).
pub const RT_RCDATA_ID: u16 = 10;
pub const EMBEDDED_MSI_RES_ID: u16 = 101;

/// Maximum permitted embedded MSI size (256 MiB).
pub const MAX_EMBEDDED_MSI_BYTES: usize = 256 * 1024 * 1024;

/// Compound File Binary (OLE2) magic header required on every MSI file.
pub const MSI_OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Validates embedded MSI byte length and OLE2 magic header.
pub fn validate_msi_header(bytes: &[u8]) -> Result<(), u32> {
    if bytes.is_empty() || bytes.len() > MAX_EMBEDDED_MSI_BYTES || !bytes.starts_with(&MSI_OLE2_MAGIC) {
        return Err(ERR_EXTRACT_RESOURCE_MISSING);
    }
    Ok(())
}

/// Validates a canonical Windows SID string (`S-1-<authority>(-<subauthority>)+`) before embedding into SDDL.
pub fn is_valid_sid_string(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("S-1-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let Some(auth) = parts.next() else {
        return false;
    };
    if auth.is_empty() || auth.len() > 12 || !auth.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut count = 0usize;
    for sub in parts {
        if sub.is_empty() || sub.len() > 10 || !sub.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 1 && count <= 15
}

/// Builds the protected SDDL string for the extraction directory (S2).
pub fn build_temp_dir_sddl(elevated: bool, user_sid: &str) -> Result<String, ()> {
    if elevated {
        Ok("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)".to_owned())
    } else {
        if !is_valid_sid_string(user_sid) {
            return Err(());
        }
        Ok(format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})S:(ML;;NW;;;ME)"))
    }
}

/// Formats the 128-bit random directory name `shanjie-setup-<32-lowercase-hex>`.
pub fn format_temp_dir_name(random_16: &[u8; 16]) -> String {
    format!("shanjie-setup-{}", sha256::to_hex(random_16))
}

/// Architecture of the MSI a setup executable embeds (the build target of that executable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsiArch {
    X64,
    Arm64,
}

impl MsiArch {
    const fn as_str(self) -> &'static str {
        match self {
            MsiArch::X64 => "x64",
            MsiArch::Arm64 => "arm64",
        }
    }
}

/// The architecture this executable was built for. Chosen at compile time, never guessed at run time; any other Windows
/// target architecture does not build.
#[cfg(all(windows, target_arch = "x86_64"))]
pub const BUILD_MSI_ARCH: MsiArch = MsiArch::X64;
#[cfg(all(windows, target_arch = "aarch64"))]
pub const BUILD_MSI_ARCH: MsiArch = MsiArch::Arm64;
#[cfg(all(windows, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
compile_error!("shanjie-setup-ui supports only x86_64 and aarch64 Windows targets");

/// Formats the temporary MSI filename `bopomola-<major>.<minor>.<patch>-<arch>.msi`. Pure: the arch is a parameter, so the
/// tests give the same result on every host.
pub fn msi_temp_filename(version: Version, arch: MsiArch) -> String {
    format!("bopomola-{}-{}.msi", version.display(), arch.as_str())
}

/// Verifies streaming SHA-256 of `bytes` against `expected` in 64 KiB chunks.
pub fn verify_bytes_sha256(bytes: &[u8], expected: &[u8; 32]) -> Result<(), u32> {
    let mut hasher = Sha256::new();
    for chunk in bytes.chunks(65_536) {
        hasher.update(chunk);
    }
    let got = hasher.finalize();
    if sha256::ct_eq_32(&got, expected) {
        Ok(())
    } else {
        Err(ERR_EXTRACT_HASH_MISMATCH)
    }
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::sys_win::{self, wide_nul};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, IsValidSid, IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, DeleteFileW, FlushFileBuffers, GetFileInformationByHandle,
        GetTempPathW, RemoveDirectoryW, WriteFile, BY_HANDLE_FILE_INFORMATION, CREATE_NEW,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
        FILE_LIST_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
        SYNCHRONIZE,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        FindResourceW, GetModuleHandleW, LoadResource, LockResource, SizeofResource,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

    const DELETE_RIGHT: u32 = 0x0001_0000;

    /// RAII handle to an extracted MSI in a protected temporary directory.
    ///
    /// Keeps the directory handle open without `FILE_SHARE_DELETE` until drop, preventing
    /// directory rename/swap races while Windows Installer reads `bopomola-<ver>-<arch>.msi`.
    pub struct ExtractedMsi {
        dir_wide: Vec<u16>,
        file_wide: Vec<u16>,
        dir_handle: HANDLE,
        file_created: bool,
    }

    impl ExtractedMsi {
        /// NUL-terminated UTF-16 path to the verified `bopomola-<ver>-<arch>.msi` file.
        pub fn msi_path_wide(&self) -> &[u16] {
            &self.file_wide
        }
    }

    impl Drop for ExtractedMsi {
        fn drop(&mut self) {
            // SAFETY: best-effort cleanup on every exit path; handles and buffers are owned by self.
            // `DeleteFileW` runs ONLY when `file_created` is true, and `ExtractedMsi` is constructed
            // ONLY after `verify_dir_handle_and_owner` has succeeded.
            unsafe {
                if self.file_created && !self.file_wide.is_empty() {
                    DeleteFileW(self.file_wide.as_ptr());
                }
                if !self.dir_handle.is_null() && self.dir_handle != INVALID_HANDLE_VALUE {
                    CloseHandle(self.dir_handle);
                    self.dir_handle = INVALID_HANDLE_VALUE;
                }
                if !self.dir_wide.is_empty() {
                    RemoveDirectoryW(self.dir_wide.as_ptr());
                }
            }
        }
    }

    fn read_embedded_resource() -> Result<&'static [u8], u32> {
        // SAFETY: reads read-only PE resource mapped into the current module image.
        unsafe {
            let hmod = GetModuleHandleW(std::ptr::null());
            if hmod.is_null() {
                return Err(ERR_EXTRACT_RESOURCE_MISSING);
            }
            let hres = FindResourceW(
                hmod,
                EMBEDDED_MSI_RES_ID as usize as *const u16,
                RT_RCDATA_ID as usize as *const u16,
            );
            if hres.is_null() {
                return Err(ERR_EXTRACT_RESOURCE_MISSING);
            }
            let size = SizeofResource(hmod, hres) as usize;
            if size == 0 || size > MAX_EMBEDDED_MSI_BYTES {
                return Err(ERR_EXTRACT_RESOURCE_MISSING);
            }
            let hglob = LoadResource(hmod, hres);
            if hglob.is_null() {
                return Err(ERR_EXTRACT_RESOURCE_MISSING);
            }
            let ptr = LockResource(hglob) as *const u8;
            if ptr.is_null() {
                return Err(ERR_EXTRACT_RESOURCE_MISSING);
            }
            let slice = std::slice::from_raw_parts(ptr, size);
            validate_msi_header(slice)?;
            Ok(slice)
        }
    }

    fn parent_temp_dir(elevated: bool) -> Result<String, u32> {
        let mut buf = vec![0u16; 512];
        if elevated {
            // SAFETY: queries system Windows directory into bounded buffer.
            let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if n == 0 || n >= buf.len() {
                return Err(ERR_EXTRACT_TEMP_FAILED);
            }
            let win_dir = String::from_utf16_lossy(&buf[..n]);
            let trimmed = win_dir.trim_end_matches('\\');
            Ok(format!("{trimmed}\\Temp"))
        } else {
            // SAFETY: queries user temp directory into bounded buffer.
            let n = unsafe { GetTempPathW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
            if n == 0 || n >= buf.len() {
                return Err(ERR_EXTRACT_TEMP_FAILED);
            }
            let tmp = String::from_utf16_lossy(&buf[..n]);
            Ok(tmp.trim_end_matches('\\').to_owned())
        }
    }

    fn verify_dir_handle_and_owner(
        dir_handle: HANDLE,
        elevated: bool,
        user_sid_bytes: &[u8],
    ) -> Result<(), u32> {
        // SAFETY: queries metadata and owner SID of the pinned directory handle.
        unsafe {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(dir_handle, &mut info) == 0 {
                return Err(ERR_EXTRACT_TEMP_FAILED);
            }
            if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(ERR_EXTRACT_TEMP_FAILED);
            }

            let mut owner_sid: PSID = std::ptr::null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let rc = GetSecurityInfo(
                dir_handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner_sid,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            );
            if rc != 0 || sd.is_null() {
                if !sd.is_null() {
                    LocalFree(sd);
                }
                return Err(ERR_EXTRACT_TEMP_FAILED);
            }

            let owner_ok = if !owner_sid.is_null() && IsValidSid(owner_sid) != 0 {
                let user_psid = user_sid_bytes.as_ptr() as PSID;
                let matches_user = !user_sid_bytes.is_empty() && EqualSid(owner_sid, user_psid) != 0;
                if elevated {
                    matches_user
                        || IsWellKnownSid(owner_sid, WinBuiltinAdministratorsSid) != 0
                        || IsWellKnownSid(owner_sid, WinLocalSystemSid) != 0
                } else {
                    matches_user
                }
            } else {
                false
            };

            LocalFree(sd);
            if owner_ok {
                Ok(())
            } else {
                Err(ERR_EXTRACT_TEMP_FAILED)
            }
        }
    }

    /// Extracts embedded `RT_RCDATA` ID 101 into a freshly created protected directory and verifies
    /// its streaming SHA-256 against `expected_sha256`.
    pub fn extract_embedded_msi(
        bundled_version: Version,
        expected_sha256: &[u8; 32],
        elevated: bool,
        user_sid_bytes: &[u8],
        user_sid_str: &str,
    ) -> Result<ExtractedMsi, u32> {
        let msi_bytes = read_embedded_resource()?;
        extract_bytes_to_protected_dir(
            msi_bytes,
            bundled_version,
            expected_sha256,
            elevated,
            user_sid_bytes,
            user_sid_str,
        )
    }

    /// Core hardened extraction routine, separated so unit tests can exercise it with synthetic bytes
    /// and tampered SHA-256 hashes without needing an embedded resource.
    pub fn extract_bytes_to_protected_dir(
        msi_bytes: &[u8],
        bundled_version: Version,
        expected_sha256: &[u8; 32],
        elevated: bool,
        user_sid_bytes: &[u8],
        user_sid_str: &str,
    ) -> Result<ExtractedMsi, u32> {
        validate_msi_header(msi_bytes)?;

        let mut rand_bytes = [0u8; 16];
        if !sys_win::bcrypt_random(&mut rand_bytes) {
            return Err(ERR_EXTRACT_TEMP_FAILED);
        }

        let parent = parent_temp_dir(elevated)?;
        let dir_name = format_temp_dir_name(&rand_bytes);
        let dir_str = format!("{parent}\\{dir_name}");
        let file_name = msi_temp_filename(bundled_version, BUILD_MSI_ARCH);
        let file_str = format!("{dir_str}\\{file_name}");
        let dir_wide = wide_nul(&dir_str);
        let file_wide = wide_nul(&file_str);

        let sddl = build_temp_dir_sddl(elevated, user_sid_str).map_err(|_| ERR_EXTRACT_TEMP_FAILED)?;
        let sddl_wide = wide_nul(&sddl);

        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: converts validated SDDL string into a self-relative security descriptor freed via LocalFree.
        let ok_sd = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok_sd == 0 || sd.is_null() {
            return Err(ERR_EXTRACT_TEMP_FAILED);
        }

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd as *mut c_void,
            bInheritHandle: 0,
        };

        // Atomic creation with protected DACL; fails closed on ERROR_ALREADY_EXISTS.
        // SAFETY: valid NUL-terminated path and SECURITY_ATTRIBUTES.
        let created = unsafe { CreateDirectoryW(dir_wide.as_ptr(), &sa) };
        if created == 0 {
            let _ = unsafe { GetLastError() };
            unsafe { LocalFree(sd) };
            return Err(ERR_EXTRACT_TEMP_FAILED);
        }

        // Pin directory handle WITHOUT FILE_SHARE_DELETE and with OPEN_REPARSE_POINT.
        // SAFETY: opens the directory just created; closed by guard on error or ExtractedMsi::drop.
        let dir_handle = unsafe {
            CreateFileW(
                dir_wide.as_ptr(),
                READ_CONTROL | FILE_LIST_DIRECTORY | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if dir_handle.is_null() || dir_handle == INVALID_HANDLE_VALUE {
            unsafe {
                LocalFree(sd);
            }
            return Err(ERR_EXTRACT_TEMP_FAILED);
        }

        // Verify handle attributes (!REPARSE_POINT) and owner BEFORE constructing ExtractedMsi.
        // On failure, ONLY CloseHandle + LocalFree — NEVER call DeleteFileW or RemoveDirectoryW
        // on an unverified or reparse directory.
        if let Err(code) = verify_dir_handle_and_owner(dir_handle, elevated, user_sid_bytes) {
            unsafe {
                CloseHandle(dir_handle);
                LocalFree(sd);
            }
            return Err(code);
        }

        // Construct ExtractedMsi only after directory verification succeeds so Drop cleans up safely.
        let mut extracted = ExtractedMsi {
            dir_wide,
            file_wide,
            dir_handle,
            file_created: false,
        };

        // Create bopomola-<ver>-<arch>.msi with CREATE_NEW | FILE_FLAG_OPEN_REPARSE_POINT.
        // SAFETY: creates a brand-new regular file inside our pinned, owner-verified directory.
        let file_handle = unsafe {
            CreateFileW(
                extracted.file_wide.as_ptr(),
                FILE_GENERIC_WRITE | DELETE_RIGHT,
                FILE_SHARE_READ,
                &sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        unsafe { LocalFree(sd) };

        if file_handle.is_null() || file_handle == INVALID_HANDLE_VALUE {
            drop(extracted);
            return Err(ERR_EXTRACT_TEMP_FAILED);
        }
        extracted.file_created = true;

        // Stream-write in 64 KiB chunks while computing SHA-256.
        let mut hasher = Sha256::new();
        let mut write_ok = true;
        for chunk in msi_bytes.chunks(65_536) {
            hasher.update(chunk);
            let mut offset = 0usize;
            while offset < chunk.len() {
                let mut written = 0u32;
                let rem = &chunk[offset..];
                // SAFETY: writes from live slice into valid file handle.
                let ok = unsafe {
                    WriteFile(
                        file_handle,
                        rem.as_ptr(),
                        rem.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    write_ok = false;
                    break;
                }
                offset += written as usize;
            }
            if !write_ok {
                break;
            }
        }

        // SAFETY: flush and close the write handle so Windows Installer can open the file read-only.
        unsafe {
            if write_ok {
                let _ = FlushFileBuffers(file_handle);
            }
            CloseHandle(file_handle);
        }

        if !write_ok {
            drop(extracted);
            return Err(ERR_EXTRACT_TEMP_FAILED);
        }

        let computed = hasher.finalize();
        if !sha256::ct_eq_32(&computed, expected_sha256) {
            drop(extracted);
            return Err(ERR_EXTRACT_HASH_MISMATCH);
        }

        Ok(extracted)
    }
}

#[cfg(windows)]
pub use win_impl::{extract_bytes_to_protected_dir, extract_embedded_msi, ExtractedMsi};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_header_validation_rejects_empty_oversize_and_non_ole2() {
        assert_eq!(validate_msi_header(&[]), Err(ERR_EXTRACT_RESOURCE_MISSING));
        assert_eq!(validate_msi_header(b"MZ\x90\x00\x03\x00\x00\x00"), Err(ERR_EXTRACT_RESOURCE_MISSING));
        assert_eq!(validate_msi_header(&MSI_OLE2_MAGIC[..7]), Err(ERR_EXTRACT_RESOURCE_MISSING));
        assert_eq!(validate_msi_header(&MSI_OLE2_MAGIC), Ok(()));
    }

    #[test]
    fn sddl_builder_validates_sid_and_separates_elevated_from_user() {
        assert_eq!(
            build_temp_dir_sddl(true, "ignored").unwrap(),
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        );
        assert_eq!(
            build_temp_dir_sddl(false, "S-1-5-21-100-200-300-1001").unwrap(),
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;S-1-5-21-100-200-300-1001)S:(ML;;NW;;;ME)"
        );
        for bad_sid in [
            "",
            "S-1-5-21-1)(A;;FA;;;WD",
            "WD",
            "S-2-5-21-1001",
            "S-1-5-",
            "S-1-5-abc",
        ] {
            assert!(build_temp_dir_sddl(false, bad_sid).is_err(), "must reject {bad_sid:?}");
        }
    }

    #[test]
    fn random_dir_name_format_and_sha256_mismatch_abort() {
        let name = format_temp_dir_name(&[0xAB; 16]);
        assert_eq!(name, "shanjie-setup-abababababababababababababababab");

        let mut payload = MSI_OLE2_MAGIC.to_vec();
        payload.extend_from_slice(b"synthetic-msi-body");
        let good = sha256::digest(&payload);
        assert_eq!(verify_bytes_sha256(&payload, &good), Ok(()));

        let mut tampered = payload.clone();
        tampered[10] ^= 0x01;
        assert_eq!(verify_bytes_sha256(&tampered, &good), Err(ERR_EXTRACT_HASH_MISMATCH));
    }

    #[test]
    fn msi_temp_filename_formats_version_and_arch_without_separators_or_spaces() {
        // The arch is a parameter, so both names are asserted on any host (Apple Silicon Mac, x64 or ARM64 Windows).
        let v = Version { major: 1, minor: 2, patch: 3 };
        let edge = Version { major: 0, minor: 0, patch: 65535 };
        for (arch, tail) in [(MsiArch::X64, "x64"), (MsiArch::Arm64, "arm64")] {
            let name = msi_temp_filename(v, arch);
            assert_eq!(name, format!("bopomola-1.2.3-{tail}.msi"));
            assert!(!name.contains(['/', '\\', ' ']));
            let name = msi_temp_filename(edge, arch);
            assert_eq!(name, format!("bopomola-0.0.65535-{tail}.msi"));
            assert!(!name.contains(['/', '\\', ' ']));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_extract_verifies_hash_and_cleans_up_on_drop_and_mismatch() {
        use crate::sys_win;
        use std::path::PathBuf;

        let facts = sys_win::process_token_facts().expect("process token facts");
        let mut payload = MSI_OLE2_MAGIC.to_vec();
        payload.extend_from_slice(&[0x42u8; 4096]);
        let good_hash = sha256::digest(&payload);
        let ver = Version { major: 1, minor: 2, patch: 3 };

        // 1. Valid extraction creates file, and Drop removes both file and directory.
        let extracted = extract_bytes_to_protected_dir(
            &payload,
            ver,
            &good_hash,
            facts.elevated,
            &facts.user_sid,
            &facts.user_sid_str,
        )
        .expect("extract valid bytes");
        let msi_path_str = String::from_utf16_lossy(
            extracted.msi_path_wide().strip_suffix(&[0]).unwrap_or(extracted.msi_path_wide()),
        );
        assert!(
            msi_path_str.ends_with(&format!("\\bopomola-1.2.3-{}.msi", BUILD_MSI_ARCH.as_str())),
            "unexpected extracted path: {msi_path_str}"
        );
        let msi_path = PathBuf::from(&msi_path_str);
        let dir_path = msi_path.parent().expect("parent dir").to_path_buf();
        assert!(msi_path.is_file(), "extracted msi must exist while guard is live");
        drop(extracted);
        assert!(!msi_path.exists(), "extracted msi must be removed on Drop");
        assert!(!dir_path.exists(), "extracted dir must be removed on Drop");

        // 2. Hash mismatch fails with ERR_EXTRACT_HASH_MISMATCH and leaves no file.
        let mut wrong_hash = good_hash;
        wrong_hash[0] ^= 0xFF;
        let err = extract_bytes_to_protected_dir(
            &payload,
            ver,
            &wrong_hash,
            facts.elevated,
            &facts.user_sid,
            &facts.user_sid_str,
        )
        .err();
        assert_eq!(err, Some(ERR_EXTRACT_HASH_MISMATCH));
    }
}
