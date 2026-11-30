//! S4 learning file (docs/spec/learning.md §10): `learning.tsv` in the directory the shell
//! passes (`~/Library/Application Support/shanjie/` in the app; a temporary directory in tests).
//!
//! Format: the header `#shanjie-learning v1`, then one record per line, five tab-separated fields:
//! context key (≤ 2 Han characters, `^>` plus a reading, "" for global, or "#" for a new word of new-word B), reading
//! (syllables joined by `-`, as in the lexicon), word, weight, day. A record
//! that would not read back as itself (a tab, newline or control character in a field, a `-` or an
//! empty syllable in the reading, a bad context, weight or day) is never written and is skipped one
//! line at a time on load. A bad context includes the ones docs/spec/learning.md §5.3 retired: a single character
//! under a one-Han key or a synthetic key that is `^>$` or an English/digit class (rule 10 keeps `^>` plus a syllable reading), and every bare "^" (sentence-start records are `^>` plus
//! the next syllable's reading, `^>$` when none follows). When a (context, reading, word) appears on several lines, the last one
//! wins: `append` adds newer versions of records at the end.
//!
//! Directory 0700 with an owner check. Two write paths (the engine picks one, docs/spec/learning.md §10.3):
//! - `save`, the full rewrite: the fixed temporary name `learning.tsv.tmp` (unlink, create_new,
//!   O_NOFOLLOW, mode 0600), write, F_BARRIERFSYNC (F_FULLFSYNC if that fails), rename;
//! - `append`: an existing file only, O_WRONLY|O_APPEND|O_NOFOLLOW|O_NONBLOCK, refused unless fstat
//!   shows a regular file of ours, no group/other bits, one link, at least a header's length, and
//!   room under 16 MB; one write, no fsync; a short write is a failure.
//!
//! Loads open with O_NOFOLLOW|O_NONBLOCK, require a regular file by fstat and cap it at 16 MB. A
//! bad header or an oversized file is renamed to `learning.tsv.corrupt` (0600, one copy). Nothing
//! here logs: no path and no record ever leaves this module except as data.
//!
//! Windows (docs/spec/windows-tip.md §2.5): protected DACL (`TokenUser` + `SYSTEM`), Mandatory
//! Integrity Label `S:(ML;;NRNW;;;ME)`, `FILE_ATTRIBUTE_NOT_CONTENT_INDEXED`, two-step zero-TOCTOU
//! directory pinning (`dir_handle` without `FILE_SHARE_DELETE`) and file load/quarantine via
//! NTFS File-ID-verified `CreateFileW` and `SetFileInformationByHandle` (`FileRenameInfoEx` / `FileDispositionInfoEx`).
#![cfg_attr(not(any(unix, windows)), allow(dead_code, unused_imports))]

use crate::learn::{context_key, is_han, is_single, single_key_ok, EN_PREFIX, FINE_SEP, Record, GLOBAL, NEWWORD, NEWWORD_MAX, NEWWORD_MIN, NEXT_PREFIX, SENTINEL};
use std::fmt::Write as _;
#[cfg(unix)]
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
#[cfg(unix)]
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const FILE: &str = "learning.tsv";
pub const TMP: &str = "learning.tsv.tmp";
pub const CORRUPT: &str = "learning.tsv.corrupt";
pub const HEADER: &str = "#shanjie-learning v1";
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Lines appended since the last full rewrite that force the next write to be a full rewrite (docs/spec/learning.md §10.3):
/// bounds how many superseded lines the file and the load carry. Each re-picked span appends at most
/// 3 lines (taught, displaced, global), each new word learned, used or halved one (new-word B); one Enter can carry
/// several.
pub const JOURNAL_MAX: usize = 1024;

// <fcntl.h> values (Unix only). std has no names for them and the crate has no libc dependency; the shipping
// target is macOS only (CI builds and tests core on macOS). iOS shares the block (`target_vendor = "apple"`) so the
// core cross-compiles and its tests run in the iOS simulator; the iOS SDK's sys/fcntl.h and sys/errno.h have the same
// values. The symlink and FIFO tests in core/tests/learn_store.rs fail if a value is wrong.
#[cfg(target_vendor = "apple")]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(target_vendor = "apple")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(target_vendor = "apple")]
const ELOOP: i32 = 62;
#[cfg(target_vendor = "apple")]
const F_FULLFSYNC: i32 = 51;
#[cfg(target_vendor = "apple")]
const F_BARRIERFSYNC: i32 = 85;
// Linux values, only so the test suite and the evaluation tools run off the Mac (the Windows box's WSL, x86_64 and Graviton cloud
// machines); nothing ships for Linux. The same symlink and FIFO tests check them there. O_NOFOLLOW is per architecture: x86_64 takes
// the generic <asm-generic/fcntl.h> value, arm64 overrides it in <asm/fcntl.h> (O_DIRECTORY 040000, O_NOFOLLOW 0100000);
// O_NONBLOCK and ELOOP are the generic values on both.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const O_NOFOLLOW: i32 = 0o400000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const O_NOFOLLOW: i32 = 0o100000;
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
const ELOOP: i32 = 40;
#[cfg(all(target_os = "linux", not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
compile_error!("learn_store.rs has <fcntl.h> values only for macOS, x86_64 Linux and aarch64 Linux (O_NOFOLLOW differs by architecture)");

#[cfg(unix)]
extern "C" {
    fn geteuid() -> u32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

/// F_BARRIERFSYNC, else F_FULLFSYNC (docs/spec/learning.md §10.5): orders the data before the rename without waiting for the
/// drive's cache flush on the key path (Rust's `sync_all` is F_FULLFSYNC on macOS, p99 35 ms in
/// docs/spec/learning.md §10.5). False when both fail.
#[cfg(target_vendor = "apple")]
fn barrier(f: &File) -> bool {
    // SAFETY: a valid open descriptor; neither command takes an argument.
    unsafe { fcntl(f.as_raw_fd(), F_BARRIERFSYNC) != -1 || fcntl(f.as_raw_fd(), F_FULLFSYNC) != -1 }
}

/// Linux has neither command; fdatasync gives the same ordering for the off-Mac test runs.
#[cfg(target_os = "linux")]
fn barrier(f: &File) -> bool {
    f.sync_data().is_ok()
}

/// Latest accepted day (9999-12-31 as days since 1970-01-01); earlier than 0 is rejected too.
const MAX_DAY: i64 = 2_932_896;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Any I/O failure (creating the directory, writing, renaming, deleting other than ENOENT).
    Io,
    /// The directory exists but is not owned by this user.
    Ownership,
}

/// What `open` found, for tests and for the shell's status display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// No file yet: start empty.
    Fresh,
    /// Loaded; `skipped` bad lines were ignored.
    Loaded { skipped: usize },
    /// Header wrong, not a regular file, or over MAX_BYTES: renamed to CORRUPT (when it was a file),
    /// start empty.
    Corrupt,
}

/// The five-field lines of the valid records, appended to `buf`.
fn lines(records: &[Record], buf: &mut String) {
    for r in records.iter().filter(|r| valid(r)) {
        let _ = writeln!(buf, "{}\t{}\t{}\t{}\t{}", r.context, r.reading.join("-"), r.word, r.weight, r.day);
    }
}

pub struct LearnStore {
    dir: PathBuf,
    #[cfg(windows)]
    abs_dir: PathBuf,
    #[cfg(windows)]
    _dir_handle: win::OwnedHandle,
}

#[cfg(unix)]
fn io<T>(r: std::io::Result<T>) -> Result<T, StoreError> {
    r.map_err(|_| StoreError::Io)
}

/// Removes `p`; a missing file is success.
#[cfg(unix)]
fn remove(p: &Path) -> Result<(), StoreError> {
    match fs::remove_file(p) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(StoreError::Io),
        _ => Ok(()),
    }
}

fn clean(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(char::is_control)
}

/// A legal context key for `r` (docs/spec/learning.md §5.3): `GLOBAL` for words of 2+ characters; one or two Han
/// characters (a single-character word only with exactly two); `NEXT_PREFIX` plus a clean,
/// non-empty reading (`$` when nothing follows) for words of 2+ characters (sentence-start key), and for a single-character word
/// only when that reading is a syllable's (rule 10: not `$`, not the English/digit classes; `single_key_ok`), or the mid key of two syllables
/// or the fine key of three (docs/spec/learning.md §7.1, `learn::mid_key`, `learn::fine_key`). A bare "^" is
/// never legal: sentence-start records live under the synthetic keys. A new-word record (context exactly
/// `NEWWORD`, docs/spec/learning.md §8.3) needs a word of NEWWORD_MIN..=NEWWORD_MAX Han characters and one syllable per
/// character; the single-character rules above are not relaxed for it.
fn legal_context(r: &Record) -> bool {
    let c = r.context.as_str();
    if c == GLOBAL {
        return !is_single(&r.word);
    }
    if c == NEWWORD {
        let n = r.word.chars().count();
        return (NEWWORD_MIN..=NEWWORD_MAX).contains(&n) && r.word.chars().all(is_han) && r.reading.len() == n;
    }
    // docs/spec/learning.md §4.4: `^en:` plus the English part of a mixed word in lower case (`[a-z][a-z0-9]{0,15}`); the word is that English
    // part in any case and then one Han character per syllable, and no syllable is a token's reading.
    if let Some(en) = c.strip_prefix(EN_PREFIX) {
        let e = en.as_bytes();
        let english = (1..=16).contains(&e.len()) && e[0].is_ascii_lowercase() && e.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        return english
            && r.word.get(..en.len()).is_some_and(|head| head.eq_ignore_ascii_case(en))
            && r.word[en.len()..].chars().count() == r.reading.len()
            && r.word[en.len()..].chars().all(is_han)
            && r.reading.iter().all(|s| !s.starts_with(crate::learn::PUNCT_PREFIX));
    }
    if let Some(next) = c.strip_prefix(NEXT_PREFIX) {
        // A mid or fine key (docs/spec/learning.md §7.1): a single character only, and exactly the well-formed shape (`single_key_ok`); it holds a control character, so `clean` would refuse it.
        if next.contains(FINE_SEP) {
            return is_single(&r.word) && single_key_ok(c);
        }
        return clean(next) && (!is_single(&r.word) || single_key_ok(c));
    }
    c != SENTINEL && context_key(c) == c && (!is_single(&r.word) || single_key_ok(c))
}

/// Whether `r` survives a write and a read unchanged; the one rule for both directions. A record under
/// an illegal context key (`legal_context`) is invalid: skipped at load, so it counts toward nothing
/// (capacity, has_reading, words_of, is_empty) and is absent after the first full rewrite. This is the
/// one place that migrates the records written before docs/spec/learning.md §5.3 (single character under "^" or the
/// global key) and before docs/spec/learning.md §5.3 (single character under a one-character key, every bare "^").
fn valid(r: &Record) -> bool {
    legal_context(r)
        && !r.reading.is_empty()
        && r.reading.iter().all(|s| clean(s) && !s.contains('-'))
        && clean(&r.word)
        && r.weight.is_finite()
        && r.weight >= 0.0
        && (0..=MAX_DAY).contains(&r.day)
}

fn parse(line: &str) -> Option<Record> {
    let f: Vec<&str> = line.split('\t').collect();
    let &[context, reading, word, weight, day] = f.as_slice() else { return None };
    let r = Record {
        context: context.to_string(),
        reading: reading.split('-').map(str::to_string).collect(),
        word: word.to_string(),
        weight: weight.parse().ok()?,
        day: day.parse().ok()?,
    };
    valid(&r).then_some(r)
}

#[cfg(unix)]
impl LearnStore {
    /// Creates `dir` (0700) if needed, checks its owner, loads `FILE`.
    pub fn open(dir: &Path) -> Result<(LearnStore, Vec<Record>, Opened), StoreError> {
        match DirBuilder::new().recursive(true).mode(0o700).create(dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(StoreError::Io),
            _ => {}
        }
        // lstat: a symlink in place of the directory is refused rather than followed.
        let md = io(fs::symlink_metadata(dir))?;
        if !md.is_dir() {
            return Err(StoreError::Io);
        }
        // SAFETY: geteuid has no preconditions and cannot fail.
        if md.uid() != unsafe { geteuid() } {
            return Err(StoreError::Ownership);
        }
        if md.mode() & 0o777 != 0o700 {
            io(fs::set_permissions(dir, Permissions::from_mode(0o700)))?;
        }
        let store = LearnStore { dir: dir.to_path_buf() };
        let (records, opened) = store.load()?;
        Ok((store, records, opened))
    }

    fn load(&self) -> Result<(Vec<Record>, Opened), StoreError> {
        let path = self.dir.join(FILE);
        // O_NONBLOCK: a FIFO opens at once instead of waiting for a writer; O_NOFOLLOW: a symlink
        // fails with ELOOP instead of being read.
        let f = match OpenOptions::new().read(true).custom_flags(O_NOFOLLOW | O_NONBLOCK).open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok((Vec::new(), Opened::Fresh)),
            // Not a file: nothing to keep. The first save renames over the link itself.
            Err(e) if e.raw_os_error() == Some(ELOOP) => return Ok((Vec::new(), Opened::Corrupt)),
            Err(_) => return Err(StoreError::Io),
        };
        let md = io(f.metadata())?;
        if !md.is_file() {
            return Ok((Vec::new(), Opened::Corrupt));
        }
        let mut bytes = Vec::new();
        if md.len() <= MAX_BYTES {
            io((&f).take(MAX_BYTES + 1).read_to_end(&mut bytes))?;
        }
        let mut lines = bytes.split(|&b| b == b'\n');
        if md.len() > MAX_BYTES || bytes.len() as u64 > MAX_BYTES || lines.next() != Some(HEADER.as_bytes()) {
            self.quarantine(&path, &f)?;
            return Ok((Vec::new(), Opened::Corrupt));
        }
        let (mut records, mut skipped) = (Vec::<Record>::new(), 0);
        // Last line wins for a repeated (context, reading, word): appends carry the newer version.
        let mut at = std::collections::HashMap::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let Some(r) = std::str::from_utf8(line).ok().and_then(parse) else {
                skipped += 1;
                continue;
            };
            match at.entry((r.context.clone(), r.reading.clone(), r.word.clone())) {
                std::collections::hash_map::Entry::Occupied(e) => records[*e.get()] = r,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(records.len());
                    records.push(r);
                }
            }
        }
        Ok((records, Opened::Loaded { skipped }))
    }

    /// Renames the open file to CORRUPT (replacing an older copy), then 0600 through the open
    /// descriptor, so the mode lands on the renamed file and never on anything a path points to.
    fn quarantine(&self, path: &Path, f: &File) -> Result<(), StoreError> {
        io(fs::rename(path, self.dir.join(CORRUPT)))?;
        io(f.set_permissions(Permissions::from_mode(0o600)))
    }

    /// Full rewrite: atomic replace of `FILE` with `records`. A failed barrier is a failure.
    pub fn save(&self, records: &[Record]) -> Result<(), StoreError> {
        self.rewrite(records, false)
    }

    /// Full rewrite for a forget (docs/spec/learning.md §10.3): renames even when both barriers fail, since leaving the
    /// forgotten word on disk is worse than a less durable file (privacy over durability).
    pub fn save_forgetting(&self, records: &[Record]) -> Result<(), StoreError> {
        self.rewrite(records, true)
    }

    fn rewrite(&self, records: &[Record], rename_unsynced: bool) -> Result<(), StoreError> {
        let mut buf = String::with_capacity(64 + records.len() * 40);
        buf.push_str(HEADER);
        buf.push('\n');
        // Straight into `buf`: a String per record took 2-3 times as long at CAPACITY (measured).
        lines(records, &mut buf);
        let tmp = self.dir.join(TMP);
        remove(&tmp)?;
        let written = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW)
                .open(&tmp)?;
            f.write_all(buf.as_bytes())?;
            if !barrier(&f) && !rename_unsynced {
                return Err(std::io::Error::other("sync"));
            }
            drop(f);
            fs::rename(&tmp, self.dir.join(FILE))
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(StoreError::Io);
        }
        Ok(())
    }

    /// Appends `records` (the ones a commit changed) to the existing `FILE` in one write (docs/spec/learning.md §10.3). Any
    /// refusal or a short write is `Err`; the caller then does a full rewrite, which also replaces
    /// whatever a short write left at the end.
    pub fn append(&self, records: &[Record]) -> Result<(), StoreError> {
        let mut buf = String::new();
        lines(records, &mut buf);
        // O_NOFOLLOW: a symlink fails with ELOOP; O_NONBLOCK: a FIFO without a reader fails with
        // ENXIO instead of waiting. No O_CREAT: a missing file is a failure, not a new headerless file.
        let mut f = io(OpenOptions::new().append(true).custom_flags(O_NOFOLLOW | O_NONBLOCK).open(self.dir.join(FILE)))?;
        let md = io(f.metadata())?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let ours = md.uid() == unsafe { geteuid() };
        // At least the header and its newline: a file emptied by hand gets a full rewrite instead of
        // headerless lines that the next load would quarantine whole.
        let fits = md.len() > HEADER.len() as u64 && md.len() + buf.len() as u64 <= MAX_BYTES;
        if !md.is_file() || !ours || md.mode() & 0o077 != 0 || md.nlink() != 1 || !fits {
            return Err(StoreError::Io);
        }
        match f.write(buf.as_bytes()) {
            Ok(n) if n == buf.len() => Ok(()),
            _ => Err(StoreError::Io),
        }
    }

    /// Deletes FILE, TMP and CORRUPT (ENOENT is success); keeps the directory and its backup flag.
    /// Every file is attempted even after a failure.
    pub fn clear(&self) -> Result<(), StoreError> {
        [FILE, TMP, CORRUPT].iter().fold(Ok(()), |acc, name| acc.and(remove(&self.dir.join(name))))
    }
}

impl LearnStore {
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(windows)]
mod win {
    use super::{lines, parse, LearnStore, Opened, Record, StoreError, CORRUPT, FILE, HEADER, MAX_BYTES, TMP};
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Path, PathBuf};
    use std::ptr;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER,
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SetSecurityInfo,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AclSizeInformation, EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetSecurityDescriptorSacl, GetTokenInformation, IsWellKnownSid, TokenOwner, TokenUser, WinLocalSystemSid,
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
        LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SE_DACL_PROTECTED, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx, FileRenameInfo,
        FileRenameInfoEx, FlushFileBuffers, GetFileInformationByHandle, GetFileType, ReadFile,
        SetFileInformationByHandle, WriteFile, BY_HANDLE_FILE_INFORMATION, CREATE_NEW, DELETE, FILE_APPEND_DATA,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_READ_DATA, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
        FILE_WRITE_ATTRIBUTES, OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE, WRITE_DAC, WRITE_OWNER,
    };
    use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::System::WindowsProgramming::{
        FILE_RENAME_FLAG_POSIX_SEMANTICS, FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
    };

    pub(super) struct OwnedHandle(HANDLE);

    // SAFETY: A Win32 file/directory/token HANDLE is process-wide kernel state, not thread-affine;
    // transferring exclusive ownership to another thread is sound (`CloseHandle` may run on any thread).
    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn new(h: HANDLE) -> Result<Self, StoreError> {
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                Err(StoreError::Io)
            } else {
                Ok(Self(h))
            }
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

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
                // SAFETY: `self.0` was allocated by a Win32 API returning a `LocalAlloc` block.
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn path_to_wide(p: &Path) -> Result<Vec<u16>, StoreError> {
        let mut wide: Vec<u16> = Vec::new();
        for w in p.as_os_str().encode_wide() {
            if w == 0 {
                return Err(StoreError::Io);
            }
            wide.push(w);
        }
        if wide.is_empty() {
            return Err(StoreError::Io);
        }
        wide.push(0);
        Ok(wide)
    }

    fn str_to_wide(s: &str) -> Result<Vec<u16>, StoreError> {
        let mut wide: Vec<u16> = Vec::with_capacity(s.len() + 1);
        for w in s.encode_utf16() {
            if w == 0 {
                return Err(StoreError::Io);
            }
            wide.push(w);
        }
        wide.push(0);
        Ok(wide)
    }

    fn absolute_path(p: &Path) -> Result<PathBuf, StoreError> {
        if p.is_absolute() {
            Ok(p.to_path_buf())
        } else {
            std::env::current_dir().map(|cwd| cwd.join(p)).map_err(|_| StoreError::Io)
        }
    }

    struct TokenIdentity {
        // `Vec<u64>` guarantees 8-byte alignment for `TOKEN_USER` / `TOKEN_OWNER` on both 32-bit and 64-bit targets.
        user_buf: Vec<u64>,
        owner_buf: Vec<u64>,
    }

    impl TokenIdentity {
        fn current() -> Result<Self, StoreError> {
            let mut raw_tok: HANDLE = ptr::null_mut();
            // SAFETY: `GetCurrentProcess()` returns a pseudo-handle valid for `OpenProcessToken`.
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_tok) };
            if ok == 0 {
                return Err(StoreError::Io);
            }
            let tok = OwnedHandle::new(raw_tok)?;
            let user_buf = query_token_info(tok.raw(), TokenUser, size_of::<TOKEN_USER>())?;
            let owner_buf = query_token_info(tok.raw(), TokenOwner, size_of::<TOKEN_OWNER>())?;
            let id = Self { user_buf, owner_buf };
            if id.user_sid().is_null() || id.owner_sid().is_null() {
                return Err(StoreError::Io);
            }
            Ok(id)
        }

        fn user_sid(&self) -> PSID {
            // SAFETY: `user_buf` is 8-byte aligned and holds a kernel-populated `TOKEN_USER`.
            unsafe { (*(self.user_buf.as_ptr() as *const TOKEN_USER)).User.Sid }
        }

        fn owner_sid(&self) -> PSID {
            // SAFETY: `owner_buf` is 8-byte aligned and holds a kernel-populated `TOKEN_OWNER`.
            unsafe { (*(self.owner_buf.as_ptr() as *const TOKEN_OWNER)).Owner }
        }

        fn is_owned_by_us(&self, sid: PSID) -> bool {
            if sid.is_null() {
                return false;
            }
            // SAFETY: `sid`, `user_sid()`, and `owner_sid()` are non-null valid SIDs.
            unsafe { EqualSid(sid, self.user_sid()) != 0 || EqualSid(sid, self.owner_sid()) != 0 }
        }

        fn is_allowed_ace_sid(&self, sid: PSID) -> bool {
            if sid.is_null() {
                return false;
            }
            // SAFETY: `sid` and `user_sid()` are non-null valid SIDs.
            unsafe { EqualSid(sid, self.user_sid()) != 0 || IsWellKnownSid(sid, WinLocalSystemSid) != 0 }
        }

        fn user_sid_string(&self) -> Result<String, StoreError> {
            let mut raw_str: *mut u16 = ptr::null_mut();
            // SAFETY: `user_sid()` is a valid SID; `ConvertSidToStringSidW` allocates a NUL-terminated UTF-16 string.
            if unsafe { ConvertSidToStringSidW(self.user_sid(), &mut raw_str) } == 0 || raw_str.is_null() {
                return Err(StoreError::Io);
            }
            let _guard = LocalMem(raw_str.cast());
            let mut len = 0usize;
            // SAFETY: `raw_str` is NUL-terminated; cap scan length defensively at 256 UTF-16 units.
            while len < 256 && unsafe { *raw_str.add(len) } != 0 {
                len += 1;
            }
            if len == 0 || len == 256 {
                return Err(StoreError::Io);
            }
            // SAFETY: `raw_str` is valid for `len` UTF-16 code units.
            let slice = unsafe { std::slice::from_raw_parts(raw_str, len) };
            let s = String::from_utf16(slice).map_err(|_| StoreError::Io)?;
            if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(StoreError::Io);
            }
            Ok(s)
        }

        fn dir_dacl_sddl(&self) -> Result<String, StoreError> {
            let sid = self.user_sid_string()?;
            // No `OICI`: every store file sets its own explicit protected DACL, and omitting inheritance
            // prevents `SetSecurityInfo` on the directory from propagating ACL edits onto any pre-existing
            // hardlink peer inside the directory.
            Ok(format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)"))
        }

        fn dir_sddl(&self) -> Result<String, StoreError> {
            let sid = self.user_sid_string()?;
            Ok(format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)S:(ML;;NRNW;;;ME)"))
        }

        fn file_dacl_sddl(&self) -> Result<String, StoreError> {
            let sid = self.user_sid_string()?;
            Ok(format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)"))
        }

        fn file_sddl(&self) -> Result<String, StoreError> {
            let sid = self.user_sid_string()?;
            Ok(format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)S:(ML;;NRNW;;;ME)"))
        }
    }

    fn query_token_info(tok: HANDLE, class: i32, min_bytes: usize) -> Result<Vec<u64>, StoreError> {
        let mut needed: u32 = 0;
        // SAFETY: First call queries required buffer size.
        let ok = unsafe { GetTokenInformation(tok, class, ptr::null_mut(), 0, &mut needed) };
        if ok != 0 {
            return Err(StoreError::Io);
        }
        // SAFETY: `GetLastError` reads thread-local last error.
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || (needed as usize) < min_bytes {
            return Err(StoreError::Io);
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let mut written: u32 = 0;
        // SAFETY: `buf` is at least `needed` bytes long and 8-byte aligned.
        let ok = unsafe { GetTokenInformation(tok, class, buf.as_mut_ptr().cast(), needed, &mut written) };
        if ok == 0 || (written as usize) < min_bytes {
            return Err(StoreError::Io);
        }
        Ok(buf)
    }

    struct SecurityDesc {
        mem: LocalMem,
    }

    impl SecurityDesc {
        fn from_sddl(sddl: &str) -> Result<Self, StoreError> {
            let wide = str_to_wide(sddl)?;
            let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
            // SAFETY: `wide` is NUL-terminated UTF-16; `sd` is allocated with `LocalAlloc`.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(), SDDL_REVISION_1, &mut sd, ptr::null_mut())
            };
            if ok == 0 || sd.is_null() {
                return Err(StoreError::Io);
            }
            Ok(Self { mem: LocalMem(sd) })
        }

        fn raw(&self) -> PSECURITY_DESCRIPTOR {
            self.mem.0
        }

        fn apply_to_handle(&self, h: HANDLE) -> Result<(), StoreError> {
            let mut dacl_present = 0;
            let mut dacl_defaulted = 0;
            let mut dacl: *mut ACL = ptr::null_mut();
            // SAFETY: `self.raw()` is a valid security descriptor owned by `self`.
            if unsafe { GetSecurityDescriptorDacl(self.raw(), &mut dacl_present, &mut dacl, &mut dacl_defaulted) } == 0
                || dacl_present == 0
                || dacl.is_null()
            {
                return Err(StoreError::Io);
            }
            let mut sacl_present = 0;
            let mut sacl_defaulted = 0;
            let mut sacl: *mut ACL = ptr::null_mut();
            // SAFETY: `self.raw()` is a valid security descriptor with a Mandatory Label SACL.
            if unsafe { GetSecurityDescriptorSacl(self.raw(), &mut sacl_present, &mut sacl, &mut sacl_defaulted) } == 0
                || sacl_present == 0
                || sacl.is_null()
            {
                return Err(StoreError::Io);
            }
            // SAFETY: `h` has `WRITE_DAC | WRITE_OWNER`; `dacl` and `sacl` remain valid for the duration of the call.
            let rc = unsafe {
                SetSecurityInfo(
                    h,
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    dacl,
                    sacl,
                )
            };
            if rc != ERROR_SUCCESS {
                return Err(StoreError::Io);
            }
            Ok(())
        }
    }

    fn file_info(h: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION, StoreError> {
        // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain Win32 C struct.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        // SAFETY: `h` is a valid open file/directory handle.
        if unsafe { GetFileInformationByHandle(h, &mut info) } == 0 {
            return Err(StoreError::Io);
        }
        Ok(info)
    }

    fn set_not_content_indexed(h: HANDLE) -> Result<(), StoreError> {
        let info = file_info(h)?;
        let mut attrs = info.dwFileAttributes | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
        if attrs != FILE_ATTRIBUTE_NORMAL {
            attrs &= !FILE_ATTRIBUTE_NORMAL;
        }
        // Zero timestamps leave all four NTFS timestamps unchanged.
        let basic = FILE_BASIC_INFO {
            CreationTime: 0,
            LastAccessTime: 0,
            LastWriteTime: 0,
            ChangeTime: 0,
            FileAttributes: attrs,
        };
        // SAFETY: `h` has `FILE_WRITE_ATTRIBUTES`; `basic` has the exact `FILE_BASIC_INFO` layout.
        let ok = unsafe {
            SetFileInformationByHandle(
                h,
                FileBasicInfo,
                (&basic as *const FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(StoreError::Io);
        }
        Ok(())
    }

    fn is_handle_owned_by_us(h: HANDLE, tok: &TokenIdentity) -> Result<bool, StoreError> {
        let mut owner_sid: PSID = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `h` has `READ_CONTROL`; `sd` is freed via `LocalMem` on return.
        let rc = unsafe {
            GetSecurityInfo(
                h,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner_sid,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut sd,
            )
        };
        let _guard = LocalMem(sd);
        if rc != ERROR_SUCCESS {
            return Err(StoreError::Io);
        }
        Ok(tok.is_owned_by_us(owner_sid))
    }

    fn verify_append_security(h: HANDLE, tok: &TokenIdentity) -> Result<(), StoreError> {
        let mut owner_sid: PSID = ptr::null_mut();
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `h` has `READ_CONTROL`; `sd` owns `owner_sid` and `dacl` until `_guard` drops.
        let rc = unsafe {
            GetSecurityInfo(
                h,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner_sid,
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut sd,
            )
        };
        let _guard = LocalMem(sd);
        if rc != ERROR_SUCCESS || sd.is_null() || !tok.is_owned_by_us(owner_sid) {
            return Err(StoreError::Io);
        }
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        // SAFETY: `sd` is valid.
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0
            || (control & SE_DACL_PROTECTED) == 0
        {
            return Err(StoreError::Io);
        }
        if dacl.is_null() {
            return Err(StoreError::Io);
        }
        let mut acl_info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
        // SAFETY: `dacl` is a valid non-null ACL inside `sd`.
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut acl_info as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(StoreError::Io);
        }
        for i in 0..acl_info.AceCount {
            let mut ace_ptr: *mut c_void = ptr::null_mut();
            // SAFETY: `i < acl_info.AceCount` on a valid ACL.
            if unsafe { GetAce(dacl, i, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                return Err(StoreError::Io);
            }
            // SAFETY: Every ACE begins with an `ACE_HEADER`.
            let header = unsafe { *(ace_ptr as *const ACE_HEADER) };
            // Reject any non-standard allow ACE (e.g. callback/object ACE) as well as unexpected types.
            if header.AceType != ACCESS_ALLOWED_ACE_TYPE as u8
                || (header.AceSize as usize) < size_of::<ACCESS_ALLOWED_ACE>()
            {
                return Err(StoreError::Io);
            }
            // SAFETY: `header.AceType == ACCESS_ALLOWED_ACE_TYPE` and `AceSize >= size_of::<ACCESS_ALLOWED_ACE>()`.
            let sid = unsafe { ptr::addr_of!((*(ace_ptr as *const ACCESS_ALLOWED_ACE)).SidStart) as PSID };
            if !tok.is_allowed_ace_sid(sid) {
                return Err(StoreError::Io);
            }
        }
        Ok(())
    }

    fn open_handle_raw(
        path: &Path,
        access: u32,
        share: u32,
        disposition: u32,
        flags: u32,
        sa: Option<&SECURITY_ATTRIBUTES>,
    ) -> Result<OwnedHandle, u32> {
        let wide = path_to_wide(path).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let sa_ptr = sa.map_or(ptr::null(), |s| s as *const SECURITY_ATTRIBUTES);
        // SAFETY: `wide` is NUL-terminated UTF-16; `sa_ptr` is NULL or valid for the call.
        let h = unsafe { CreateFileW(wide.as_ptr(), access, share, sa_ptr, disposition, flags, ptr::null_mut()) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            // SAFETY: `GetLastError` reads thread-local last error.
            Err(unsafe { GetLastError() })
        } else {
            Ok(OwnedHandle(h))
        }
    }

    fn same_file_id(a: &BY_HANDLE_FILE_INFORMATION, b: &BY_HANDLE_FILE_INFORMATION) -> bool {
        a.dwVolumeSerialNumber == b.dwVolumeSerialNumber
            && a.nFileIndexHigh == b.nFileIndexHigh
            && a.nFileIndexLow == b.nFileIndexLow
    }

    fn verify_dir_component(p: &Path) -> Result<bool, StoreError> {
        match open_handle_raw(
            p,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        ) {
            Ok(h) => {
                let info = file_info(h.raw())?;
                if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0
                    || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                {
                    return Err(StoreError::Io);
                }
                Ok(true)
            }
            Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Ok(false),
            Err(_) => Err(StoreError::Io),
        }
    }

    /// Walks every path component without following reparse points and creates missing directories
    /// with the strict security descriptor. Rejects `..` components and any reparse point along the path.
    fn ensure_dir_no_reparse(abs_dir: &Path, dir_sd: &SecurityDesc) -> Result<(), StoreError> {
        let mut cur = PathBuf::new();
        for comp in abs_dir.components() {
            match comp {
                Component::Prefix(p) => cur.push(p.as_os_str()),
                Component::RootDir => cur.push(Component::RootDir.as_os_str()),
                Component::CurDir => continue,
                Component::ParentDir => return Err(StoreError::Io),
                Component::Normal(seg) => {
                    cur.push(seg);
                    if verify_dir_component(&cur)? {
                        continue;
                    }
                    let wide = path_to_wide(&cur)?;
                    let sa = SECURITY_ATTRIBUTES {
                        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                        lpSecurityDescriptor: dir_sd.raw(),
                        bInheritHandle: 0,
                    };
                    // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` is valid for the call.
                    if unsafe { CreateDirectoryW(wide.as_ptr(), &sa) } == 0 {
                        // SAFETY: `GetLastError` reads thread-local last error.
                        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                            return Err(StoreError::Io);
                        }
                    }
                    if !verify_dir_component(&cur)? {
                        return Err(StoreError::Io);
                    }
                }
            }
        }
        Ok(())
    }

    fn is_ex_unsupported(err: u32) -> bool {
        matches!(err, ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER)
    }

    fn mark_delete_handle(h: HANDLE) -> Result<(), StoreError> {
        let ex = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        };
        // SAFETY: `h` has `DELETE`; `ex` matches `FileDispositionInfoEx`.
        if unsafe {
            SetFileInformationByHandle(
                h,
                FileDispositionInfoEx,
                (&ex as *const FILE_DISPOSITION_INFO_EX).cast(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        } != 0
        {
            return Ok(());
        }
        // SAFETY: `GetLastError` reads thread-local last error.
        if !is_ex_unsupported(unsafe { GetLastError() }) {
            return Err(StoreError::Io);
        }
        let basic = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: `h` has `DELETE`; `basic` matches `FileDispositionInfo`.
        if unsafe {
            SetFileInformationByHandle(
                h,
                FileDispositionInfo,
                (&basic as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(StoreError::Io);
        }
        Ok(())
    }

    /// Deletes a non-directory entry (deleting a file symlink itself without following it).
    /// Missing file is success; directories and directory junctions fail with `StoreError::Io`.
    fn delete_file_safe(path: &Path) -> Result<(), StoreError> {
        let h = match open_handle_raw(
            path,
            DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            None,
        ) {
            Ok(h) => h,
            Err(ERROR_FILE_NOT_FOUND) => return Ok(()),
            Err(_) => return Err(StoreError::Io),
        };
        let info = file_info(h.raw())?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return Err(StoreError::Io);
        }
        mark_delete_handle(h.raw())
    }

    fn rename_by_handle(h: HANDLE, dst_abs: &Path) -> Result<(), StoreError> {
        let wide = path_to_wide(dst_abs)?;
        // `FileNameLength` is in bytes and excludes the trailing NUL.
        let name_bytes = u32::try_from((wide.len() - 1).checked_mul(2).ok_or(StoreError::Io)?).map_err(|_| StoreError::Io)?;
        let header_len = offset_of!(FILE_RENAME_INFO, FileName);
        let total_len = header_len.checked_add(wide.len().checked_mul(2).ok_or(StoreError::Io)?).ok_or(StoreError::Io)?;
        let total_u32 = u32::try_from(total_len).map_err(|_| StoreError::Io)?;
        // `Vec<u64>` guarantees alignment >= align_of::<FILE_RENAME_INFO>() on both 32-bit and 64-bit targets.
        let mut buf = vec![0u64; total_len.div_ceil(8)];
        // SAFETY: `buf` is zero-initialized, 8-byte aligned, and at least `total_len` bytes long.
        unsafe {
            let info = buf.as_mut_ptr() as *mut FILE_RENAME_INFO;
            (*info).Anonymous.Flags = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
            (*info).RootDirectory = ptr::null_mut();
            (*info).FileNameLength = name_bytes;
            let dst = (buf.as_mut_ptr() as *mut u8).add(header_len) as *mut u16;
            ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        }
        // SAFETY: `h` has `DELETE`; `buf` contains a valid `FILE_RENAME_INFO` of `total_u32` bytes.
        if unsafe { SetFileInformationByHandle(h, FileRenameInfoEx, buf.as_ptr().cast(), total_u32) } != 0 {
            return Ok(());
        }
        // SAFETY: `GetLastError` reads thread-local last error.
        if !is_ex_unsupported(unsafe { GetLastError() }) {
            return Err(StoreError::Io);
        }
        // Fallback for filesystems that do not support `FileRenameInfoEx`.
        // SAFETY: `buf` holds the same `FILE_RENAME_INFO`; clear the union before writing `ReplaceIfExists`.
        unsafe {
            let info = buf.as_mut_ptr() as *mut FILE_RENAME_INFO;
            (*info).Anonymous.Flags = 0;
            (*info).Anonymous.ReplaceIfExists = 1;
        }
        // SAFETY: `h` has `DELETE`; `buf` contains a valid `FILE_RENAME_INFO` of `total_u32` bytes.
        if unsafe { SetFileInformationByHandle(h, FileRenameInfo, buf.as_ptr().cast(), total_u32) } == 0 {
            return Err(StoreError::Io);
        }
        Ok(())
    }

    fn read_capped(h: HANDLE, cap: u64) -> Result<Vec<u8>, StoreError> {
        let cap_usize = usize::try_from(cap).map_err(|_| StoreError::Io)?;
        let mut out = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        while out.len() < cap_usize {
            let want = (cap_usize - out.len()).min(chunk.len()) as u32;
            let mut got: u32 = 0;
            // SAFETY: `h` has `FILE_READ_DATA`; `chunk` is writable for `want` bytes.
            if unsafe { ReadFile(h, chunk.as_mut_ptr(), want, &mut got, ptr::null_mut()) } == 0 {
                return Err(StoreError::Io);
            }
            if got == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..got as usize]);
        }
        Ok(out)
    }

    fn write_all_handle(h: HANDLE, mut data: &[u8]) -> Result<(), StoreError> {
        while !data.is_empty() {
            let want = data.len().min(1 << 20) as u32;
            let mut wrote: u32 = 0;
            // SAFETY: `h` has write access; `data` is valid for `want` bytes.
            if unsafe { WriteFile(h, data.as_ptr(), want, &mut wrote, ptr::null_mut()) } == 0 || wrote == 0 {
                return Err(StoreError::Io);
            }
            data = &data[wrote as usize..];
        }
        Ok(())
    }

    impl LearnStore {
        /// Creates `dir` without traversing reparse points, pins it against rename/delete,
        /// checks ownership (`TokenUser || TokenOwner`), tightens DACL + Mandatory Label +
        /// `FILE_ATTRIBUTE_NOT_CONTENT_INDEXED` via NTFS File-ID-verified `CreateFileW`, then loads `FILE`.
        pub fn open(dir: &Path) -> Result<(LearnStore, Vec<Record>, Opened), StoreError> {
            let abs_dir = absolute_path(dir)?;
            let tok = TokenIdentity::current()?;
            // Use DACL-only SECURITY_ATTRIBUTES at CreateDirectoryW time (no SACL so SeSecurityPrivilege is
            // never required), then apply DACL + Mandatory Label (`S:(ML;;NRNW;;;ME)`) via SetSecurityInfo below.
            let dir_create_sd = SecurityDesc::from_sddl(&tok.dir_dacl_sddl()?)?;
            let dir_sd = SecurityDesc::from_sddl(&tok.dir_sddl()?)?;
            ensure_dir_no_reparse(&abs_dir, &dir_create_sd)?;

            // Step 1: read-only open without `FILE_SHARE_DELETE` pins the directory against rename/delete
            // while still allowing concurrent `LearnStore::open` calls on the same directory.
            let dir_handle = open_handle_raw(
                &abs_dir,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
            .map_err(|_| StoreError::Io)?;

            // SAFETY: `dir_handle` is a valid open handle.
            if unsafe { GetFileType(dir_handle.raw()) } != FILE_TYPE_DISK {
                return Err(StoreError::Io);
            }
            let info = file_info(dir_handle.raw())?;
            if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(StoreError::Io);
            }
            if !is_handle_owned_by_us(dir_handle.raw(), &tok)? {
                return Err(StoreError::Ownership);
            }

            // Step 2: while `dir_handle` remains open and pinned without `FILE_SHARE_DELETE`, open a
            // write handle via `CreateFileW` and verify identical NTFS File ID, type, attributes and owner (zero TOCTOU).
            let write_handle = open_handle_raw(
                &abs_dir,
                WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | READ_CONTROL,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
            .map_err(|_| StoreError::Io)?;
            // SAFETY: `write_handle` is a valid open handle.
            if unsafe { GetFileType(write_handle.raw()) } != FILE_TYPE_DISK {
                return Err(StoreError::Io);
            }
            let write_info = file_info(write_handle.raw())?;
            if !same_file_id(&info, &write_info)
                || (write_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0
                || (write_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                || !is_handle_owned_by_us(write_handle.raw(), &tok)?
            {
                return Err(StoreError::Io);
            }
            dir_sd.apply_to_handle(write_handle.raw())?;
            set_not_content_indexed(write_handle.raw())?;
            drop(write_handle);

            let store = LearnStore { dir: dir.to_path_buf(), abs_dir, _dir_handle: dir_handle };
            let (records, opened) = store.load(&tok)?;
            Ok((store, records, opened))
        }

        fn load(&self, tok: &TokenIdentity) -> Result<(Vec<Record>, Opened), StoreError> {
            let path = self.abs_dir.join(FILE);
            // Step 1: read-only open without following reparse points and with full sharing so even
            // an externally opened hardlink or directory/junction can be inspected and rejected safely.
            let h = match open_handle_raw(
                &path,
                FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                None,
            ) {
                Ok(h) => h,
                Err(ERROR_FILE_NOT_FOUND) => return Ok((Vec::new(), Opened::Fresh)),
                Err(_) => return Err(StoreError::Io),
            };
            // SAFETY: `h` is a valid open handle.
            if unsafe { GetFileType(h.raw()) } != FILE_TYPE_DISK {
                return Ok((Vec::new(), Opened::Corrupt));
            }
            let Ok(info) = file_info(h.raw()) else {
                return Ok((Vec::new(), Opened::Corrupt));
            };
            if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                || info.nNumberOfLinks != 1
                || !is_handle_owned_by_us(h.raw(), tok)?
            {
                // Never read, modify ACLs, or rename directories, reparse points, foreign-owned files,
                // or hardlinks: leave them untouched for a subsequent atomic `save()` to replace.
                return Ok((Vec::new(), Opened::Corrupt));
            }
            let file_len = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
            let bytes = if file_len <= MAX_BYTES { read_capped(h.raw(), MAX_BYTES + 1)? } else { Vec::new() };
            let mut lines = bytes.split(|&b| b == b'\n');
            if file_len > MAX_BYTES || bytes.len() as u64 > MAX_BYTES || lines.next() != Some(HEADER.as_bytes()) {
                self.quarantine(h, &info, tok)?;
                return Ok((Vec::new(), Opened::Corrupt));
            }
            let (mut records, mut skipped) = (Vec::<Record>::new(), 0);
            let mut at = std::collections::HashMap::new();
            for line in lines.filter(|l| !l.is_empty()) {
                let Some(r) = std::str::from_utf8(line).ok().and_then(parse) else {
                    skipped += 1;
                    continue;
                };
                match at.entry((r.context.clone(), r.reading.clone(), r.word.clone())) {
                    std::collections::hash_map::Entry::Occupied(e) => records[*e.get()] = r,
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(records.len());
                        records.push(r);
                    }
                }
            }
            Ok((records, Opened::Loaded { skipped }))
        }

        /// Step 2 of load: while `h` remains open, opens a write/delete handle via `CreateFileW`
        /// and verifies identical NTFS File ID, type, attributes, link count and owner (zero TOCTOU),
        /// tightens its DACL, Mandatory Label and `FILE_ATTRIBUTE_NOT_CONTENT_INDEXED`, closes `h`,
        /// and atomically renames the file to `CORRUPT` via `FileRenameInfoEx`.
        fn quarantine(&self, h: OwnedHandle, h_info: &BY_HANDLE_FILE_INFORMATION, tok: &TokenIdentity) -> Result<(), StoreError> {
            let qh = open_handle_raw(
                &self.abs_dir.join(FILE),
                DELETE | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | READ_CONTROL,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
            .map_err(|_| StoreError::Io)?;
            // SAFETY: `qh` is a valid open handle.
            if unsafe { GetFileType(qh.raw()) } != FILE_TYPE_DISK {
                return Err(StoreError::Io);
            }
            let q_info = file_info(qh.raw())?;
            if !same_file_id(h_info, &q_info)
                || (q_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0
                || (q_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                || q_info.nNumberOfLinks != 1
                || !is_handle_owned_by_us(qh.raw(), tok)?
            {
                return Err(StoreError::Io);
            }
            let file_sd = SecurityDesc::from_sddl(&tok.file_sddl()?)?;
            file_sd.apply_to_handle(qh.raw())?;
            set_not_content_indexed(qh.raw())?;
            drop(h);
            rename_by_handle(qh.raw(), &self.abs_dir.join(CORRUPT))
        }

        pub fn save(&self, records: &[Record]) -> Result<(), StoreError> {
            self.rewrite(records, false)
        }

        pub fn save_forgetting(&self, records: &[Record]) -> Result<(), StoreError> {
            self.rewrite(records, true)
        }

        fn rewrite(&self, records: &[Record], rename_unsynced: bool) -> Result<(), StoreError> {
            let mut buf = String::with_capacity(64 + records.len() * 40);
            buf.push_str(HEADER);
            buf.push('\n');
            lines(records, &mut buf);

            let tok = TokenIdentity::current()?;
            // CreateFileW takes DACL-only SECURITY_ATTRIBUTES (protected DACL from creation without needing
            // SeSecurityPrivilege); `apply_to_handle` immediately sets `S:(ML;;NRNW;;;ME)` before any bytes are written.
            let file_create_sd = SecurityDesc::from_sddl(&tok.file_dacl_sddl()?)?;
            let file_sd = SecurityDesc::from_sddl(&tok.file_sddl()?)?;
            let tmp = self.abs_dir.join(TMP);
            delete_file_safe(&tmp)?;

            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: file_create_sd.raw(),
                bInheritHandle: 0,
            };
            let h = open_handle_raw(
                &tmp,
                DELETE | GENERIC_WRITE | READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
                0,
                CREATE_NEW,
                FILE_ATTRIBUTE_NOT_CONTENT_INDEXED | FILE_FLAG_OPEN_REPARSE_POINT,
                Some(&sa),
            )
            .map_err(|_| StoreError::Io)?;

            let res = (|| -> Result<(), StoreError> {
                file_sd.apply_to_handle(h.raw())?;
                set_not_content_indexed(h.raw())?;
                write_all_handle(h.raw(), buf.as_bytes())?;
                // SAFETY: `h` is a valid open handle with write access.
                if unsafe { FlushFileBuffers(h.raw()) } == 0 && !rename_unsynced {
                    return Err(StoreError::Io);
                }
                rename_by_handle(h.raw(), &self.abs_dir.join(FILE))
            })();

            if res.is_err() {
                let _ = mark_delete_handle(h.raw());
                drop(h);
                let _ = delete_file_safe(&tmp);
                return Err(StoreError::Io);
            }
            Ok(())
        }

        pub fn append(&self, records: &[Record]) -> Result<(), StoreError> {
            let mut buf = String::new();
            lines(records, &mut buf);
            let tok = TokenIdentity::current()?;
            let h = open_handle_raw(
                &self.abs_dir.join(FILE),
                FILE_APPEND_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
            .map_err(|_| StoreError::Io)?;

            // SAFETY: `h` is a valid open handle.
            if unsafe { GetFileType(h.raw()) } != FILE_TYPE_DISK {
                return Err(StoreError::Io);
            }
            let info = file_info(h.raw())?;
            if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                || info.nNumberOfLinks != 1
            {
                return Err(StoreError::Io);
            }
            let len = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
            let buf_len = buf.len() as u64;
            if len <= HEADER.len() as u64 || len.checked_add(buf_len).is_none_or(|n| n > MAX_BYTES) {
                return Err(StoreError::Io);
            }
            verify_append_security(h.raw(), &tok)?;

            let want = u32::try_from(buf.len()).map_err(|_| StoreError::Io)?;
            let mut wrote: u32 = 0;
            // SAFETY: `h` has `FILE_APPEND_DATA`; single `WriteFile` appends atomically at EOF.
            let ok = unsafe { WriteFile(h.raw(), buf.as_ptr(), want, &mut wrote, ptr::null_mut()) };
            if ok != 0 && wrote == want {
                Ok(())
            } else {
                Err(StoreError::Io)
            }
        }

        /// Deletes `FILE`, `TMP`, and `CORRUPT` via `FILE_FLAG_OPEN_REPARSE_POINT` + `FileDispositionInfoEx`,
        /// attempting all three while preserving the directory and its ACL.
        pub fn clear(&self) -> Result<(), StoreError> {
            let mut res = Ok(());
            for name in [FILE, TMP, CORRUPT] {
                if delete_file_safe(&self.abs_dir.join(name)).is_err() {
                    res = Err(StoreError::Io);
                }
            }
            res
        }
    }
}

/// Unsupported platforms (neither Unix nor Windows): fail closed without touching the filesystem.
#[cfg(not(any(unix, windows)))]
impl LearnStore {
    pub fn open(_dir: &Path) -> Result<(LearnStore, Vec<Record>, Opened), StoreError> {
        Err(StoreError::Io)
    }

    pub fn save(&self, _records: &[Record]) -> Result<(), StoreError> {
        Err(StoreError::Io)
    }

    pub fn save_forgetting(&self, _records: &[Record]) -> Result<(), StoreError> {
        Err(StoreError::Io)
    }

    pub fn append(&self, _records: &[Record]) -> Result<(), StoreError> {
        Err(StoreError::Io)
    }

    pub fn clear(&self) -> Result<(), StoreError> {
        Err(StoreError::Io)
    }
}
