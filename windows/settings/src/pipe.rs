//! Verified named-pipe client for `shanjie-settings.exe` -> `shanjie-host.exe` (WIN-W1 §1.4, W1-02).
//!
//! Opens the pipe strictly with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and performs the full
//! `server_ok` verification (same session, pipe owner SID == current user, server token Medium/non-AC/non-restricted,
//! and server image == `<install_dir>\shanjie-host.exe`) before sending any message.
//!
//! R2: `DiagSnapshot` carries diagnostic text and intentionally does not derive `Debug`.

use crate::pipeio::Pipe;
use crate::token::{self, Facts};
use shanjie_win_proto::{self as proto, ClientConfig, ClientMsg, ServerMsg};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE, HLOCAL};
use windows::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, GetNamedPipeServerSessionId};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

pub const PIPE_ACCESS: u32 = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
pub const PIPE_FLAGS: FILE_FLAGS_AND_ATTRIBUTES = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
const TIMEOUT: Duration = Duration::from_secs(2);

/// Diagnostic snapshot returned by `T_DIAG` (no `Debug` derive per R2).
pub struct DiagSnapshot {
    pub clear_gen: u64,
    pub empty: bool,
    pub text: Vec<u16>,
}

fn exe_path() -> Option<PathBuf> {
    let mut cap = 512usize;
    loop {
        let mut buf = vec![0u16; cap];
        // SAFETY: `buf` holds `cap` units.
        let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
        if n == 0 {
            return None;
        }
        if n < cap {
            return Some(PathBuf::from(OsString::from_wide(&buf[..n])));
        }
        if cap >= 65536 {
            return None;
        }
        cap *= 2;
    }
}

fn expected_host_exe() -> Option<PathBuf> {
    Some(exe_path()?.parent()?.join("shanjie-host.exe"))
}

fn pipe_owner(h: HANDLE) -> Option<Vec<u8>> {
    let mut owner = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid out pointers; LocalAlloc SD freed after copying SID bytes.
    unsafe {
        if GetSecurityInfo(h, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut sd)) != ERROR_SUCCESS {
            return None;
        }
        let b = token::sid_bytes(owner);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        b
    }
}

fn server_token_ok(me: &Facts, p: HANDLE) -> bool {
    let mut t = HANDLE::default();
    // SAFETY: valid out pointer; closed below.
    if unsafe { OpenProcessToken(p, TOKEN_QUERY, &mut t) }.is_err() {
        return false;
    }
    let f = token::facts(t);
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(t);
    }
    f.is_some_and(|f| f.user == me.user && f.integrity == token::MEDIUM_RID && f.app_container.is_none() && !f.restricted)
}

fn image_ok(expected_host: &Path, p: HANDLE) -> bool {
    let mut buf = vec![0u16; 32_768];
    let mut n = buf.len() as u32;
    // SAFETY: `buf` holds `n` UTF-16 units.
    if unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n) }.is_err() {
        return false;
    }
    let want: Vec<u16> = expected_host.as_os_str().encode_wide().collect();
    // SAFETY: two live slices.
    unsafe { CompareStringOrdinal(&buf[..n as usize], &want, true) == CSTR_EQUAL }
}

/// Full `server_ok` verification (W1-02): same session, pipe owner == current user,
/// server token == same user + Medium + non-AC + non-restricted, and image == `expected_host`.
pub fn server_ok(me: &Facts, h: HANDLE, expected_host: &Path) -> bool {
    let mut session = u32::MAX;
    // SAFETY: valid out pointer.
    let same_session = unsafe { GetNamedPipeServerSessionId(h, &mut session) }.is_ok() && session == me.session;
    if !same_session || pipe_owner(h).as_deref() != Some(me.user.as_slice()) {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: valid out pointer.
    if unsafe { GetNamedPipeServerProcessId(h, &mut pid) }.is_err() || pid == 0 {
        return false;
    }
    // SAFETY: query-only process handle, closed below.
    let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let ok = server_token_ok(me, p) && image_ok(expected_host, p);
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(p);
    }
    ok
}

/// Outcome of requesting `T_CLEAR_LEARNING` over the named pipe (WIN-W4 §1.2, F3, F9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearPipeResult {
    /// Verified host answered `T_CLEARED { ok }`.
    HostAnswered(bool),
    /// Pipe returned `ERROR_FILE_NOT_FOUND` (no resident host running in this session); caller may run locked offline clear.
    HostNotRunning,
    /// Pipe existed but verification, I/O, or protocol failed; caller MUST fail closed (never run offline clear).
    Failed,
}

enum OpenPipeErr {
    NotFound,
    Other,
}

fn open_verified_detailed(me: &Facts, pipe_name: &[u16], expected_host: &Path) -> Result<Pipe, OpenPipeErr> {
    // SAFETY: NUL-terminated pipe name; `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`.
    let h = unsafe { CreateFileW(PCWSTR(pipe_name.as_ptr()), PIPE_ACCESS, FILE_SHARE_MODE(0), None, OPEN_EXISTING, PIPE_FLAGS, None) }.map_err(|e| {
        if crate::pipeio::win32(&e) == ERROR_FILE_NOT_FOUND.0 {
            OpenPipeErr::NotFound
        } else {
            OpenPipeErr::Other
        }
    })?;
    let pipe = Pipe::new(h).ok_or(OpenPipeErr::Other)?;
    if !server_ok(me, pipe.handle(), expected_host) {
        return Err(OpenPipeErr::Other);
    }
    Ok(pipe)
}

#[cfg_attr(not(test), allow(dead_code))]
fn open_verified(me: &Facts, pipe_name: &[u16], expected_host: &Path) -> Option<Pipe> {
    open_verified_detailed(me, pipe_name, expected_host).ok()
}

fn connect_and_hello_detailed(me: &Facts) -> Result<(Pipe, u64, ClientConfig), OpenPipeErr> {
    let sid = token::sid_string(&me.user).ok_or(OpenPipeErr::Other)?;
    let pipe_name: Vec<u16> = proto::pipe_name(&sid, me.session).encode_utf16().chain([0]).collect();
    let host_exe = expected_host_exe().ok_or(OpenPipeErr::Other)?;
    let pipe = open_verified_detailed(me, &pipe_name, &host_exe)?;
    let deadline = Some(Instant::now() + TIMEOUT);
    // SAFETY: plain queries.
    let (pid, tid) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    let seq = 1u64;
    let hello = proto::encode_client(seq, &ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid, tid, app_id: Vec::new() }).ok_or(OpenPipeErr::Other)?;
    pipe.write_all(&hello, deadline).map_err(|_| OpenPipeErr::Other)?;
    let frame = pipe.read_frame(deadline).map_err(|_| OpenPipeErr::Other)?;
    match proto::decode_server(&frame).ok_or(OpenPipeErr::Other)? {
        (s, ServerMsg::Welcome { config, .. }) if s == seq => Ok((pipe, seq, config)),
        _ => Err(OpenPipeErr::Other),
    }
}

fn connect_and_hello(me: &Facts) -> Option<(Pipe, u64, ClientConfig)> {
    connect_and_hello_detailed(me).ok()
}

/// Fetches the host's latest `ClientConfig` (including live `learning_status_flags`) via `T_GET_CONFIG`.
pub fn get_config(me: &Facts) -> Option<ClientConfig> {
    let (pipe, mut seq, _) = connect_and_hello(me)?;
    let deadline = Some(Instant::now() + TIMEOUT);
    seq += 1;
    let req = proto::encode_client(seq, &ClientMsg::GetConfig)?;
    pipe.write_all(&req, deadline).ok()?;
    let frame = pipe.read_frame(deadline).ok()?;
    match proto::decode_server(&frame)? {
        (s, ServerMsg::Config(cfg)) if s == seq => Some(cfg),
        _ => None,
    }
}

/// Fetches the host's current diagnostic snapshot via `T_GET_DIAG`.
pub fn get_diag(me: &Facts) -> Option<DiagSnapshot> {
    let (pipe, mut seq, _) = connect_and_hello(me)?;
    let deadline = Some(Instant::now() + TIMEOUT);
    seq += 1;
    let req = proto::encode_client(seq, &ClientMsg::GetDiag)?;
    pipe.write_all(&req, deadline).ok()?;
    let frame = pipe.read_frame(deadline).ok()?;
    match proto::decode_server(&frame)? {
        (s, ServerMsg::Diag { clear_gen, empty, text }) if s == seq => Some(DiagSnapshot { clear_gen, empty, text }),
        _ => None,
    }
}

/// Sends `T_CLEAR_LEARNING` to the host, distinguishing `ERROR_FILE_NOT_FOUND` (host not running)
/// from verification/protocol failures so offline clear runs ONLY when no resident host exists.
pub fn clear_learning_status(me: &Facts) -> ClearPipeResult {
    let (pipe, mut seq, _) = match connect_and_hello_detailed(me) {
        Ok(v) => v,
        Err(OpenPipeErr::NotFound) => return ClearPipeResult::HostNotRunning,
        Err(OpenPipeErr::Other) => return ClearPipeResult::Failed,
    };
    let deadline = Some(Instant::now() + TIMEOUT);
    seq += 1;
    let Some(req) = proto::encode_client(seq, &ClientMsg::ClearLearning) else {
        return ClearPipeResult::Failed;
    };
    if pipe.write_all(&req, deadline).is_err() {
        return ClearPipeResult::Failed;
    }
    let Ok(frame) = pipe.read_frame(deadline) else {
        return ClearPipeResult::Failed;
    };
    match proto::decode_server(&frame) {
        Some((s, ServerMsg::Cleared { ok })) if s == seq => ClearPipeResult::HostAnswered(ok),
        _ => ClearPipeResult::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
    use windows::Win32::System::Threading::GetCurrentProcess;

    /// WIN-W1 §3.1 (W1-02): `server_ok` strictly enforces fail-closed image path, pipe owner SID == current user,
    /// and Medium non-AC non-restricted server token (passing on both Medium desktop and elevated CI/188 runners).
    #[test]
    fn server_ok_rejects_mismatched_server_image() {
        let me = token::process_facts().expect("own token");
        let own_exe = exe_path().expect("own exe path");
        let bogus_host = PathBuf::from(r"C:\NonExistent\shanjie-host.exe");

        // 1. Image path verification: exact match succeeds, mismatched path fails closed.
        // SAFETY: pseudo handle of current process.
        unsafe {
            let self_proc = GetCurrentProcess();
            assert!(image_ok(&own_exe, self_proc), "own image path matches");
            assert!(!image_ok(&bogus_host, self_proc), "mismatched image path rejected");
            let want_token_ok = me.integrity == token::MEDIUM_RID && me.app_container.is_none() && !me.restricted;
            assert_eq!(server_token_ok(&me, self_proc), want_token_ok, "server_token_ok matches strict Medium non-AC non-restricted rule");
        }

        // 2. End-to-end pipe verification: mismatched server image is ALWAYS rejected.
        let name: Vec<u16> = format!(r"\\.\pipe\shanjie-settings-test-srv-{}", std::process::id()).encode_utf16().chain([0]).collect();
        // SAFETY: test pipe owned by `Pipe`.
        let server = unsafe {
            let h = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                None,
            );
            assert!(h != INVALID_HANDLE_VALUE, "test pipe created");
            Pipe::new(h).expect("event")
        };
        let mut ov = OVERLAPPED { hEvent: server.event(), ..Default::default() };
        // SAFETY: `ov` stays alive across connect.
        let pending = unsafe { ConnectNamedPipe(server.handle(), Some(&mut ov)) };

        assert!(open_verified(&me, &name, &bogus_host).is_none(), "mismatched server image must be refused");

        if let Err(e) = pending {
            if crate::pipeio::win32(&e) == ERROR_IO_PENDING.0 {
                let mut n = 0u32;
                // SAFETY: `ov` is live.
                let _ = unsafe { GetOverlappedResult(server.handle(), &ov, &mut n, true) };
            } else {
                assert!(crate::pipeio::win32(&e) == ERROR_PIPE_CONNECTED.0);
            }
        }
        drop(server);

        // 3. Matching own image on a fresh pipe instance:
        //    - Plain Medium desktop where pipe owner == user SID -> passes `server_ok`.
        //    - Elevated shell (e.g. CI/188 with HIGH_RID / BUILTIN\Administrators owner) -> STILL fails closed.
        let name2: Vec<u16> = format!(r"\\.\pipe\shanjie-settings-test-srv-ok-{}", std::process::id()).encode_utf16().chain([0]).collect();
        // SAFETY: test pipe owned by `Pipe`.
        let server2 = unsafe {
            let h = CreateNamedPipeW(
                PCWSTR(name2.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                None,
            );
            assert!(h != INVALID_HANDLE_VALUE);
            Pipe::new(h).expect("event")
        };
        let mut ov2 = OVERLAPPED { hEvent: server2.event(), ..Default::default() };
        // SAFETY: `ov2` stays alive.
        let _ = unsafe { ConnectNamedPipe(server2.handle(), Some(&mut ov2)) };
        let expect_pass = me.integrity == token::MEDIUM_RID
            && me.app_container.is_none()
            && !me.restricted
            && pipe_owner(server2.handle()).as_deref() == Some(me.user.as_slice());
        assert_eq!(
            open_verified(&me, &name2, &own_exe).is_some(),
            expect_pass,
            "server_ok must pass iff Medium non-AC non-restricted user owns the pipe and image matches"
        );
    }
}
