//! Startup and the pipe server of the resident host (docs/spec/windows-tip.md §5; WIN-W1 §1.3).
//!
//! - `run`: self-check (exactly Medium, no AppContainer, not restricted, not elevated, not session 0,
//!   not a service account, no package identity), `SetDefaultDllDirectories(SYSTEM32)`, `--logon`
//!   profile check, WER exclusion, pipe creation, anti-symlink HKCU read, model load + warm-up,
//!   `ShanjieShared` extraction, install, and `settings_reg` watcher thread.
//! - `Client` records `restricted: bool` and verified non-zero `pid: Option<u32>`.
//! - `T_GET_DIAG` allows ONLY `!app_container && !restricted && !elevated && integrity == MEDIUM_RID`
//!   and verified `pid` image == `<install_dir>\shanjie-settings.exe`; all others disconnect silently.
//! - `T_CLEAR_LEARNING` allows ONLY `!app_container && !restricted && integrity >= MEDIUM_RID`; all
//!   others disconnect silently (W4 calls `engine::clear_learning()` and returns `Cleared { ok }`).

use crate::diag;
use crate::engine::{self, Answer, LearnAuth, Owner};
use crate::guard;
use crate::learn_lock::{self, LockOutcome};
use crate::pipeio::{self, Pipe};
use crate::profile::{self, AppIdentity, ClientPolicy};
use crate::settings_reg;
use crate::startup::{self, Launch};
pub use crate::startup::exit;
use crate::timing;
use crate::token::{self, Facts};
use shanjie_win_proto::ids::IDS;
use shanjie_win_proto::{self as proto, Accept, ClientMsg, HostSession, ServerMsg};
use std::collections::BTreeMap;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{RevertToSelf, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::ErrorReporting::WerAddExcludedApplication;
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, OpenProcess, OpenThreadToken, QueryFullProcessImageNameW, ResetEvent, WaitForSingleObject, INFINITE, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::TextServices::{CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfiles};

pub const INSTANCES: u32 = 64;
const PER_CLIENT: u32 = 4;
const HELLO: Duration = Duration::from_secs(1);
const WRITE: Duration = Duration::from_secs(1);
const LINGER: Duration = Duration::from_secs(1);
const BUFFER: u32 = 4096;

pub const EXIT_SELF_CHECK: i32 = 2;
pub const EXIT_SETUP: i32 = 3;
pub const EXIT_PIPE: i32 = 4;
pub const EXIT_LOAD: i32 = 5;
pub const EXIT_REVERT: i32 = 7;
pub const EXIT_NOT_ENABLED: i32 = 8;
const LANGID_ZH_TW: u16 = 0x0404;

fn sddl(user_sid: &str) -> String {
    format!("D:P(A;;0x12019F;;;{user_sid})(A;;0x120083;;;AC)(A;;0x120083;;;S-1-15-2-2)S:(ML;;NW;;;LW)")
}

fn soon(d: Duration) -> Option<Instant> {
    Some(Instant::now() + d)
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
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        if cap >= 65536 {
            return None;
        }
        cap *= 2;
    }
}

fn self_check(f: &Facts) -> bool {
    f.integrity == token::MEDIUM_RID && f.app_container.is_none() && !f.restricted && !f.elevated && f.session != 0 && !token::is_service_account(&f.user) && !token::has_package()
}

pub fn key_scheme_from(rc: u32, data: u32) -> (u32, u64) {
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    match rc {
        ERROR_SUCCESS if data <= 1 => (data, 1),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => (1, 0),
        _ => (1, 2),
    }
}

fn profile_enabled() -> bool {
    // SAFETY: plain COM calls with live arguments; `CoUninitialize` pairs successful `CoInitializeEx`.
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return false;
        }
        let (clsid, profile) = (GUID::from_u128(IDS.clsid), GUID::from_u128(IDS.profile));
        let profiles: windows::core::Result<ITfInputProcessorProfiles> = CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER);
        let answer = profiles.and_then(|p| p.IsEnabledLanguageProfile(&clsid, LANGID_ZH_TW, &profile)).is_ok_and(|b| b.as_bool());
        CoUninitialize();
        answer
    }
}

/// Verifies whether `pid` (must be `Some(non-zero)`) has an OS Win32 image path matching `want_utf16`
/// (ASCII case-insensitive, failing closed on any query error).
fn pid_image_matches(pid: Option<u32>, want_utf16: &[u16]) -> bool {
    let Some(pid) = pid.filter(|&p| p != 0) else {
        return false;
    };
    if want_utf16.is_empty() {
        return false;
    }
    // SAFETY: query-only process handle, closed below.
    let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` UTF-16 code units.
    let ok = unsafe { QueryFullProcessImageNameW(proc_h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(proc_h);
    }
    ok && len > 0 && startup::same_path(&buf[..len as usize], want_utf16)
}

pub fn run(launch: Launch) -> ! {
    guard::install_hook();
    let me = token::process_facts().filter(self_check).unwrap_or_else(|| exit(EXIT_SELF_CHECK));
    // SAFETY: plain call with constant flag.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.unwrap_or_else(|_| exit(EXIT_SETUP));
    if launch == Launch::Logon && !profile_enabled() {
        exit(EXIT_NOT_ENABLED);
    }
    let exe = exe_path().unwrap_or_else(|| exit(EXIT_SETUP));
    let exe_name: Vec<u16> = exe.file_name().unwrap_or_else(|| exit(EXIT_SETUP)).encode_wide().chain([0]).collect();
    // SAFETY: NUL-terminated.
    unsafe { WerAddExcludedApplication(PCWSTR(exe_name.as_ptr()), false) }.unwrap_or_else(|_| exit(EXIT_SETUP));
    timing::init("host");
    let sid = token::sid_string(&me.user).unwrap_or_else(|| exit(EXIT_SETUP));
    let name = proto::pipe_name(&sid, me.session);
    let dir = exe.parent().map(PathBuf::from).unwrap_or_else(|| exit(EXIT_SETUP));
    let settings_exe: Vec<u16> = dir.join("shanjie-settings.exe").as_os_str().encode_wide().collect();
    if !start_with_settings_exe(&name, INSTANCES, me, settings_exe) {
        exit(EXIT_PIPE);
    }
    // Anti-symlink HKCU read of all settings (W1-03).
    let initial = settings_reg::read_initial_settings();
    timing::record(timing::EV_KEY_SCHEME, u64::from(initial.settings.key_scheme), initial.key_scheme_source);
    timing::record(timing::EV_RERANK_SETTING, u64::from(initial.settings.rerank), initial.rerank_source);
    diag::init(initial.settings.diag_log);

    let t0 = timing::now_us();
    let e = engine::load_with_settings(&dir, &initial.settings).unwrap_or_else(|| exit(EXIT_LOAD));
    let t1 = timing::now_us();
    let e = engine::warmed_with_settings(&dir, &initial.settings, e).unwrap_or_else(|| exit(EXIT_LOAD));
    // Acquire the process's sole `ShanjieShared` before installing `e` (held exclusively by the watcher thread).
    // SAFETY: `e` is live and not yet shared with any other thread.
    let shared = unsafe { engine::share(e) };
    // WIN-W4 §1.1 (F9, F12): acquire cross-session `host.lock` and open learning AFTER `WerAddExcludedApplication`
    // and `warmed_with_settings`, BEFORE `install_with_learning`. Any lock contention or open failure keeps
    // the host running in memory-only mode with `learning_unavailable = true`.
    let (_host_lock, learning_dir) = match learn_lock::acquire_default() {
        LockOutcome::Acquired { lock, learning_dir } => {
            // SAFETY: `e` is warmed and not yet exposed to any client thread.
            let opened = unsafe { engine::open_learning_raw(e, &learning_dir) };
            (Some(lock), opened)
        }
        LockOutcome::AlreadyHeld | LockOutcome::Failed => (None, None),
    };
    engine::install_with_learning(e, &initial.settings, learning_dir);
    timing::record(timing::EV_LOAD, t0, t1);
    crate::update_sched::spawn(dir.clone());
    settings_reg::spawn_watcher(dir, shared, initial.settings);
    loop {
        std::thread::park();
    }
}

struct ServerCtx {
    me: Facts,
    /// Full Win32 UTF-16 path (no NUL) of `<install_dir>\shanjie-settings.exe` authorized for `T_GET_DIAG`.
    settings_exe: Vec<u16>,
}

/// Starts `n` pipe instances using `<this_exe_dir>\shanjie-settings.exe` as the authorized diag client path.
#[cfg_attr(not(test), allow(dead_code))]
pub fn start(name: &str, n: u32, me: Facts) -> bool {
    let settings_exe = exe_path()
        .and_then(|p| p.parent().map(|d| d.join("shanjie-settings.exe").as_os_str().encode_wide().collect()))
        .unwrap_or_default();
    start_with_settings_exe(name, n, me, settings_exe)
}

/// Starts `n` pipe instances with an explicit expected `shanjie-settings.exe` UTF-16 path.
pub fn start_with_settings_exe(name: &str, n: u32, me: Facts, settings_exe: Vec<u16>) -> bool {
    let ctx: &'static ServerCtx = Box::leak(Box::new(ServerCtx { me, settings_exe }));
    let Some(sid) = token::sid_string(&ctx.me.user) else { return false };
    let sddl: Vec<u16> = sddl(&sid).encode_utf16().chain([0]).collect();
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: NUL-terminated; the descriptor is LocalAlloc memory, freed below.
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None) }.is_err() {
        return false;
    }
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    let mut pipes = Vec::with_capacity(n as usize);
    for i in 0..n {
        let first = if i == 0 { FILE_FLAG_FIRST_PIPE_INSTANCE.0 } else { 0 };
        let open = FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_OVERLAPPED.0 | first);
        // SAFETY: NUL-terminated name, live security attributes.
        let h = unsafe { CreateNamedPipeW(PCWSTR(name.as_ptr()), open, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, n, BUFFER, BUFFER, 0, Some(&sa)) };
        match (h != INVALID_HANDLE_VALUE).then(|| Pipe::new(h)).flatten() {
            Some(p) => pipes.push(p),
            None => break,
        }
    }
    // SAFETY: allocated by the conversion above, freed once.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    if pipes.len() != n as usize {
        return false;
    }
    pipes.into_iter().all(|p| std::thread::Builder::new().spawn(move || instance(p, ctx)).is_ok())
}

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);
static LIVE: AtomicU32 = AtomicU32::new(0);
static PEAK: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
pub fn live() -> u32 {
    LIVE.load(Ordering::Acquire)
}

fn instance(p: Pipe, ctx: &'static ServerCtx) {
    loop {
        if accept(&p) {
            let conn = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
            let live = LIVE.fetch_add(1, Ordering::AcqRel) + 1;
            if live > PEAK.fetch_max(live, Ordering::AcqRel) {
                timing::record(timing::EV_HOST_PEAK, u64::from(live), u64::from(live));
            }
            guard::run((), || serve(&p, conn, ctx));
            engine::drop_connection(conn);
            LIVE.fetch_sub(1, Ordering::AcqRel);
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
        // SAFETY: the instance's own handle.
        unsafe {
            let _ = DisconnectNamedPipe(p.handle());
        }
    }
}

fn accept(p: &Pipe) -> bool {
    let mut ov = OVERLAPPED { hEvent: p.event(), ..Default::default() };
    // SAFETY: `ov` stays alive until the connect completes.
    unsafe {
        let _ = ResetEvent(p.event());
        match ConnectNamedPipe(p.handle(), Some(&mut ov)) {
            Ok(()) => true,
            Err(e) => match pipeio::win32(&e) {
                c if c == ERROR_PIPE_CONNECTED.0 => true,
                c if c == ERROR_IO_PENDING.0 => {
                    let _ = WaitForSingleObject(p.event(), INFINITE);
                    let mut n = 0u32;
                    GetOverlappedResult(p.handle(), &ov, &mut n, false).is_ok()
                }
                _ => false,
            },
        }
    }
}

fn send(p: &Pipe, seq: u64, m: &ServerMsg) -> bool {
    proto::encode_server(seq, m).is_some_and(|f| p.write_all(&f, soon(WRITE)).is_ok())
}

fn last_word(p: &Pipe, seq: u64, m: &ServerMsg) {
    if send(p, seq, m) {
        let mut b = [0u8; 1];
        let _ = p.read_exact(&mut b, soon(LINGER));
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    AppContainer(Vec<u8>),
    Pid(u32),
}

static PER: Mutex<BTreeMap<Who, u32>> = Mutex::new(BTreeMap::new());

struct Slot(Who);

impl Slot {
    fn take(who: Who) -> Option<Slot> {
        let mut m = PER.lock().unwrap_or_else(PoisonError::into_inner);
        let n = m.entry(who.clone()).or_insert(0);
        if *n >= PER_CLIENT {
            return None;
        }
        *n += 1;
        Some(Slot(who))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut m = PER.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = m.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

/// Verified client token facts and OS-verified PID, kept on the connection (WIN-W1 §1.3, W1-02).
struct Client {
    who: Who,
    app_container: bool,
    restricted: bool,
    integrity: u32,
    elevated: bool,
    /// Non-zero PID from `GetNamedPipeClientProcessId`; `None` on failure or 0 (never falls back to 0).
    pid: Option<u32>,
}

fn check_client(p: &Pipe, me: &Facts) -> Option<Client> {
    let mut t = HANDLE::default();
    // SAFETY: impersonation lasts only for the token query; token is closed below; failed revert exits process.
    let facts = unsafe {
        let f = if ImpersonateNamedPipeClient(p.handle()).is_ok() && OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut t).is_ok() {
            let f = token::facts(t);
            let _ = CloseHandle(t);
            f
        } else {
            None
        };
        if RevertToSelf().is_err() {
            exit(EXIT_REVERT);
        }
        f
    }?;
    if facts.user != me.user || facts.session != me.session {
        return None;
    }
    let mut raw_pid = 0u32;
    // SAFETY: valid out pointer; failure or 0 yields `None`.
    let pid = unsafe { GetNamedPipeClientProcessId(p.handle(), &mut raw_pid) }.ok().and_then(|()| (raw_pid != 0).then_some(raw_pid));
    let who = match &facts.app_container {
        Some(sid) => Who::AppContainer(sid.clone()),
        None => Who::Pid(pid.unwrap_or(0)),
    };
    Some(Client {
        who,
        app_container: facts.app_container.is_some(),
        restricted: facts.restricted,
        integrity: facts.integrity,
        elevated: facts.elevated,
        pid,
    })
}

fn serve(p: &Pipe, conn: u64, sctx: &ServerCtx) {
    let Ok(first) = p.read_frame(soon(HELLO)) else { return };
    let mut session = HostSession::default();
    let (seq, app_id) = match session.accept(&first) {
        Accept::Msg(seq, ClientMsg::Hello { app_id, .. }) => (seq, app_id),
        Accept::VersionMismatch(seq) => return last_word(p, seq, &ServerMsg::Refuse { reason: proto::REFUSE_PROTO }),
        _ => return,
    };
    // F8: hash `Hello.app_id` immediately using per-boot random key and discard plaintext before storing connection state.
    let identity = AppIdentity::from_hello_app_id(&app_id);
    drop(app_id);
    let Some(client) = check_client(p, &sctx.me) else { return last_word(p, seq, &ServerMsg::Refuse { reason: proto::REFUSE_CLIENT }) };
    if !engine::ready() {
        return last_word(p, seq, &ServerMsg::NotReady);
    }
    let Some(_slot) = Slot::take(client.who.clone()) else { return last_word(p, seq, &ServerMsg::Refuse { reason: proto::REFUSE_LIMIT }) };
    if client.app_container {
        timing::record(timing::EV_HOST_APPCONTAINER, 1, 1);
    }
    let policy = ClientPolicy {
        allow_left_context: profile::token_allows_left_context(client.elevated, client.integrity, client.app_container, client.restricted),
        is_app_container: client.app_container,
        identity,
    };
    // W1-02: host derives sanitized process basename strictly from verified `client.pid`, never `Hello.app_id`.
    // Skip recording `shanjie-settings.exe` itself so opening/focusing/polling settings never fabricates diag entries.
    if !pid_image_matches(client.pid, &sctx.settings_exe) {
        diag::record_app_switch(&diag::process_basename(client.pid));
    }
    if !send(p, seq, &ServerMsg::Welcome { build_hash: proto::BUILD_HASH, config: engine::client_config() }) {
        return;
    }
    // F2/F3/F6/F7: derive per-connection base learning read/write authority strictly from verified client token;
    // `ClientMsg::Key.allow_learning` (and `g.ctx_allow_learning` for `Pick`/`Page`) may only narrow write authority, never widen it.
    let may_learn_write = startup::may_learn_write(client.app_container, client.restricted, client.elevated, client.integrity);
    let may_learn_read = startup::may_learn_read(client.app_container, client.restricted, client.integrity);
    loop {
        let Ok(f) = p.read_frame(None) else { return };
        let t0 = timing::now_us();
        match session.accept(&f) {
            Accept::Msg(seq, ClientMsg::Key { ctx, key, allow_learning, mut left_context }) => {
                let auth = LearnAuth { write: may_learn_write && allow_learning, read: may_learn_read };
                let sanitized = proto::Key { modifiers: startup::sanitize_modifiers(key.modifiers), ..key };
                let m = match engine::key_with_context_and_auth(Owner { conn, ctx }, sanitized, policy, &left_context, auth) {
                    Answer::Out(o) => ServerMsg::Out(o),
                    Answer::Busy => ServerMsg::Busy,
                    Answer::NotReady => ServerMsg::NotReady,
                };
                left_context.fill(0);
                std::hint::black_box(&left_context);
                drop(left_context);
                if !send(p, seq, &m) {
                    return;
                }
                timing::record(timing::EV_KEY, t0, timing::now_us());
            }
            Accept::Msg(seq, ClientMsg::Poll { ctx, snap }) => {
                if !send(p, seq, &ServerMsg::Polled(engine::poll(Owner { conn, ctx }, snap))) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::GetConfig) => {
                if !send(p, seq, &ServerMsg::Config(engine::client_config())) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::Pick { ctx, index }) => {
                let auth = LearnAuth { write: may_learn_write, read: may_learn_read };
                let m = match engine::pick_with_auth(Owner { conn, ctx }, index, auth) {
                    Answer::Out(o) => ServerMsg::Out(o),
                    Answer::Busy => ServerMsg::Busy,
                    Answer::NotReady => ServerMsg::NotReady,
                };
                if !send(p, seq, &m) {
                    return;
                }
                timing::record(timing::EV_KEY, t0, timing::now_us());
            }
            Accept::Msg(seq, ClientMsg::Page { ctx, delta }) => {
                let auth = LearnAuth { write: may_learn_write, read: may_learn_read };
                let m = match engine::page_with_auth(Owner { conn, ctx }, delta, auth) {
                    Answer::Out(o) => ServerMsg::Out(o),
                    Answer::Busy => ServerMsg::Busy,
                    Answer::NotReady => ServerMsg::NotReady,
                };
                if !send(p, seq, &m) {
                    return;
                }
                timing::record(timing::EV_KEY, t0, timing::now_us());
            }
            Accept::Msg(seq, ClientMsg::SetAscii { ctx, on }) => {
                let auth = LearnAuth { write: may_learn_write, read: may_learn_read };
                let m = match engine::set_ascii_with_auth(Owner { conn, ctx }, on, auth) {
                    Answer::Out(o) => {
                        if !o.core_error && !o.took_over {
                            diag::record_shift(if on { "ascii_on" } else { "ascii_off" });
                        }
                        ServerMsg::Out(o)
                    }
                    Answer::Busy => ServerMsg::Busy,
                    Answer::NotReady => ServerMsg::NotReady,
                };
                if !send(p, seq, &m) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::GetDiag) => {
                // W1-02: strictly medium, non-AC, non-restricted, non-elevated, verified PID == `<install_dir>\shanjie-settings.exe`.
                let image_ok = pid_image_matches(client.pid, &sctx.settings_exe);
                if !startup::may_get_diag(client.app_container, client.restricted, client.elevated, client.integrity, image_ok) {
                    return;
                }
                let (clear_gen, empty, text) = diag::export();
                if !send(p, seq, &ServerMsg::Diag { clear_gen, empty, text }) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::ClearLearning) => {
                // Self-contained authorization gate (WIN-W1 §1.2, WIN-W4 §1.2, F3):
                // only !app_container && !restricted && integrity >= MEDIUM_RID.
                if !startup::may_clear_learning(client.app_container, client.restricted, client.integrity) {
                    return;
                }
                let ok = engine::clear_learning();
                if !send(p, seq, &ServerMsg::Cleared { ok }) {
                    return;
                }
            }
            Accept::Msg(_, ClientMsg::Release { ctx }) => engine::release(Owner { conn, ctx }),
            Accept::Msg(_, ClientMsg::Reset { .. }) => engine::drop_connection(conn),
            _ => return,
        }
    }
}
