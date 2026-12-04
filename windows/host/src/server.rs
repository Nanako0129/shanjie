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
use shanjie_win_proto::settings;
use shanjie_win_proto::{self as proto, Accept, ClientMsg, HostSession, MenuAction, ServerMsg};
use std::collections::BTreeMap;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, LocalFree, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{RevertToSelf, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    GetFileType, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_TYPE_DISK, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::ErrorReporting::WerAddExcludedApplication;
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, PrefetchVirtualMemory, UnmapViewOfFile, FILE_MAP_READ, PAGE_READONLY, WIN32_MEMORY_RANGE_ENTRY,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, GetCurrentThread, GetPriorityClass, GetProcessInformation, OpenProcess, OpenProcessToken, OpenThreadToken, ProcessMemoryPriority,
    ProcessPowerThrottling, QueryFullProcessImageNameW, ResetEvent, SetPriorityClass, SetProcessInformation, WaitForSingleObject, INFINITE, MEMORY_PRIORITY_INFORMATION,
    MEMORY_PRIORITY_NORMAL, NORMAL_PRIORITY_CLASS, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::TextServices::{CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfiles};

const MENU_LAUNCH_MIN_GAP: Duration = Duration::from_secs(2);
const MENU_WRITE_MIN_GAP: Duration = Duration::from_millis(150);
static MENU_LAUNCH_LAST: Mutex<Option<Instant>> = Mutex::new(None);
static MENU_WRITE_LAST: Mutex<Option<Instant>> = Mutex::new(None);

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

/// Queries the OS Win32 image path for `pid` (strictly non-zero) and extracts a sanitized lowercase ASCII
/// executable basename via `startup::extract_exe_basename` (WIN-W12 S3; NEVER falls back to `Hello.app_id`).
fn query_pid_exe_basename(pid: Option<u32>) -> Option<String> {
    let pid = pid.filter(|&p| p != 0)?;
    // SAFETY: query-only process handle, closed below.
    let proc_h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` UTF-16 code units.
    let ok = unsafe { QueryFullProcessImageNameW(proc_h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(proc_h);
    }
    if !ok || len == 0 || (len as usize) > buf.len() {
        return None;
    }
    startup::extract_exe_basename(&buf[..len as usize])
}

/// Spawns `<host_dir>\shanjie-settings.exe` with zero inherited handles, clean user environment block,
/// `CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB` (single fallback without breakaway on
/// `ERROR_ACCESS_DENIED`), and compile-time literal argument only (WIN-W12 S1, S4, S5).
fn spawn_settings_child(host_dir: &Path, literal_arg: Option<&'static str>) -> bool {
    let exe = host_dir.join("shanjie-settings.exe");
    let app_w: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let dir_w: Vec<u16> = host_dir.as_os_str().encode_wide().chain([0]).collect();
    let mut cmd_w: Option<Vec<u16>> = literal_arg.map(|arg| {
        let q = u16::from(b'"');
        std::iter::once(q)
            .chain(exe.as_os_str().encode_wide())
            .chain([q, u16::from(b' ')])
            .chain(arg.encode_utf16())
            .chain([0])
            .collect()
    });

    let mut htok = HANDLE::default();
    // SAFETY: pseudo handle of current process; closed immediately after `CreateEnvironmentBlock`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut htok) }.is_err() {
        return false;
    }
    let mut env_block: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `htok` has TOKEN_QUERY | TOKEN_DUPLICATE; `bInherit = false`; freed below.
    let env_ok = unsafe { CreateEnvironmentBlock(&mut env_block, Some(htok), false) };
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(htok);
    }
    if env_ok.is_err() || env_block.is_null() {
        return false;
    }

    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    let primary = PROCESS_CREATION_FLAGS(startup::host_settings_launch_flags());
    // SAFETY: pinned app path, NUL-terminated optional writable command line, clean user env block, bInheritHandles = false.
    let started = unsafe {
        let cmd_ptr = cmd_w.as_mut().map(|v| PWSTR(v.as_mut_ptr()));
        if CreateProcessW(PCWSTR(app_w.as_ptr()), cmd_ptr, None, None, false, primary, Some(env_block), PCWSTR(dir_w.as_ptr()), &si, &mut pi).is_ok() {
            true
        } else {
            let last_err = GetLastError().0;
            if let Some(fb) = startup::host_settings_launch_fallback_flags(last_err) {
                pi = PROCESS_INFORMATION::default();
                let cmd_ptr_fb = cmd_w.as_mut().map(|v| PWSTR(v.as_mut_ptr()));
                CreateProcessW(PCWSTR(app_w.as_ptr()), cmd_ptr_fb, None, None, false, PROCESS_CREATION_FLAGS(fb), Some(env_block), PCWSTR(dir_w.as_ptr()), &si, &mut pi).is_ok()
            } else {
                false
            }
        }
    };
    // SAFETY: allocated by `CreateEnvironmentBlock` above.
    unsafe {
        let _ = DestroyEnvironmentBlock(env_block);
    }
    if started {
        // SAFETY: handles returned by `CreateProcessW`.
        unsafe {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
    }
    started
}

struct HostPrioReadback {
    prio_class: u32,
    mem_prio: u32,
    mem_ok: bool,
    eco_ctrl: u32,
    eco_state: u32,
    eco_err: u32,
}

fn normalize_process_priority() -> HostPrioReadback {
    // SAFETY: pseudo handle of current process and POD local structs with explicit byte sizes.
    unsafe {
        let h = GetCurrentProcess();
        let _ = SetPriorityClass(h, NORMAL_PRIORITY_CLASS);
        let power = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&power as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        let mem_in = MEMORY_PRIORITY_INFORMATION {
            MemoryPriority: MEMORY_PRIORITY_NORMAL,
        };
        let _ = SetProcessInformation(
            h,
            ProcessMemoryPriority,
            (&mem_in as *const MEMORY_PRIORITY_INFORMATION).cast(),
            std::mem::size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
        );

        let prio_class = GetPriorityClass(h);
        let mut mem_out = MEMORY_PRIORITY_INFORMATION::default();
        let mem_ok = GetProcessInformation(
            h,
            ProcessMemoryPriority,
            (&mut mem_out as *mut MEMORY_PRIORITY_INFORMATION).cast(),
            std::mem::size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
        )
        .is_ok();
        let mem_prio = if mem_ok { mem_out.MemoryPriority.0 } else { 0 };

        let mut power_out = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: 0,
            StateMask: 0,
        };
        let (eco_ctrl, eco_state, eco_err) = if GetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&mut power_out as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok()
        {
            (power_out.ControlMask, power_out.StateMask, 0)
        } else {
            (0, 0, GetLastError().0)
        };
        HostPrioReadback { prio_class, mem_prio, mem_ok, eco_ctrl, eco_state, eco_err }
    }
}

const PREFETCH_MAX_BYTES: u64 = 256 * 1024 * 1024;
const PREFETCH_FILES: [&str; 8] = [
    r"lexicon\lexicon-core.sjlx",
    r"lm\bigram.sjlm",
    r"lm\classes.sjc",
    r"lm\kn.sjkn",
    r"lm\trigram.sjt3",
    r"lm\trigram-chat.sjt3",
    r"lm\tinylm.sjtl",
    r"lm\colloquial.sjlm",
];

fn prefetch_models(dir: &Path) {
    let data = dir.join("data");
    for rel in PREFETCH_FILES {
        let path = data.join(rel);
        let Ok(f) = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&path) else {
            continue;
        };
        let Ok(meta) = f.metadata() else {
            continue;
        };
        let len64 = meta.len();
        if !meta.is_file() || len64 == 0 || len64 > PREFETCH_MAX_BYTES {
            continue;
        }
        let Ok(len) = usize::try_from(len64) else {
            continue;
        };
        let h = HANDLE(f.as_raw_handle());
        // SAFETY: `h` is a live read-only handle owned by `f` for the duration of this block;
        // `view` is unmapped before leaving the block and `map` is closed once.
        unsafe {
            if GetFileType(h) != FILE_TYPE_DISK {
                continue;
            }
            let Ok(map) = CreateFileMappingW(h, None, PAGE_READONLY, (len64 >> 32) as u32, len64 as u32, PCWSTR::null()) else {
                continue;
            };
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, len);
            let _ = CloseHandle(map);
            if view.Value.is_null() {
                continue;
            }
            let entries = [WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: view.Value, NumberOfBytes: len }];
            let _ = PrefetchVirtualMemory(GetCurrentProcess(), &entries, 0);
            let _ = UnmapViewOfFile(view);
        }
    }
}

fn spawn_prefetch_models(dir: PathBuf) {
    let _ = std::thread::Builder::new().name("prefetch".into()).spawn(move || {
        guard::run((), || prefetch_models(&dir));
    });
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
    let prio = normalize_process_priority();
    let (c1, c2) = timing::pack_host_prio(prio.prio_class, prio.mem_prio, prio.mem_ok, prio.eco_ctrl, prio.eco_state, prio.eco_err);
    timing::record(timing::EV_HOST_PRIO, c1, c2);
    let sid = token::sid_string(&me.user).unwrap_or_else(|| exit(EXIT_SETUP));
    let name = proto::pipe_name(&sid, me.session);
    let dir = exe.parent().map(PathBuf::from).unwrap_or_else(|| exit(EXIT_SETUP));
    let settings_exe: Vec<u16> = dir.join("shanjie-settings.exe").as_os_str().encode_wide().collect();
    if !start_with_settings_exe(&name, INSTANCES, me, settings_exe) {
        exit(EXIT_PIPE);
    }
    // Anti-symlink HKCU read of all settings and validated Update subkey (W1-03, W12 S5).
    let initial = settings_reg::read_initial_settings();
    let initial_update_avail = settings_reg::read_update_avail();
    timing::record(timing::EV_KEY_SCHEME, u64::from(initial.settings.key_scheme), initial.key_scheme_source);
    timing::record(timing::EV_RERANK_SETTING, u64::from(initial.settings.rerank), initial.rerank_source);
    diag::init(initial.settings.diag_log);
    diag::set_startup_priority(prio.prio_class, prio.mem_prio, prio.mem_ok, prio.eco_ctrl, prio.eco_state, prio.eco_err);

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
    let _ = engine::set_update_avail(initial_update_avail);
    timing::record(timing::EV_LOAD, t0, t1);
    spawn_prefetch_models(dir.clone());
    crate::update_sched::spawn(dir.clone());
    settings_reg::spawn_watcher(dir, shared, initial.settings, initial_update_avail);
    loop {
        std::thread::park();
    }
}

struct ServerCtx {
    me: Facts,
    /// Host install directory (`<host_dir>`), used strictly to locate sibling `shanjie-settings.exe` (WIN-W12 S1).
    host_dir: PathBuf,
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
    let host_dir = PathBuf::from(std::ffi::OsString::from_wide(&settings_exe))
        .parent()
        .map(PathBuf::from)
        .or_else(|| exe_path().and_then(|p| p.parent().map(PathBuf::from)))
        .unwrap_or_default();
    let ctx: &'static ServerCtx = Box::leak(Box::new(ServerCtx { me, host_dir, settings_exe }));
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

/// Verified client token facts and OS-verified PID, kept on the connection (WIN-W1 §1.3, W1-02; WIN-W12 S3).
struct Client {
    who: Who,
    app_container: bool,
    restricted: bool,
    integrity: u32,
    elevated: bool,
    /// Non-zero PID from `GetNamedPipeClientProcessId`; `None` on failure or 0 (never falls back to 0).
    pid: Option<u32>,
    /// Per-boot hashed OS-verified exe identity ONLY when `may_toggle_app_chat` passed and exe is non-blocked (WIN-W12 S3 / W5 F8).
    /// `None` for AppContainer, Low, Restricted, Elevated, password managers, `shanjie-settings.exe`, `shanjie-host.exe`, or unresolved PID.
    verified_app_chat: Option<AppIdentity>,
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
    let app_container = facts.app_container.is_some();
    let verified_app_chat = if startup::may_toggle_app_chat(app_container, facts.restricted, facts.elevated, facts.integrity) {
        query_pid_exe_basename(pid)
            .as_deref()
            .filter(|exe| !startup::is_app_chat_blocked(exe))
            .map(AppIdentity::from_name)
    } else {
        None
    };
    Some(Client {
        who,
        app_container,
        restricted: facts.restricted,
        integrity: facts.integrity,
        elevated: facts.elevated,
        pid,
        verified_app_chat,
    })
}

/// Returns global `ClientConfig` with this connection's OS-verified `app_chat_state` overlaid from `CONFIG_CACHE` (never locks `SHARED`; WIN-W12 §1.3, S3).
fn client_config_for(client: &Client) -> proto::ClientConfig {
    engine::client_config_for(client.verified_app_chat)
}

/// Handles an authorized `ClientMsg::MenuAction` (WIN-W12 S1, S3, S4, S5, S7, S8).
/// Connection threads NEVER touch `SharedHandle`; all HKCU writes are serialized and rate-limited (`>= 150 ms`),
/// and UI launches are globally rate-limited (`>= 2 s`).
fn handle_menu_action(client: &Client, sctx: &ServerCtx, action: MenuAction) {
    let live_cfg = engine::client_config();
    let may_toggle_chat = startup::may_toggle_app_chat(client.app_container, client.restricted, client.elevated, client.integrity);
    if !startup::menu_action_precondition_ok(
        action,
        &live_cfg,
        may_toggle_chat,
        cfg!(feature = "release-ids"),
        cfg!(feature = "timing"),
        proto::APP_VERSION.tuple(),
    ) {
        return;
    }

    match action {
        MenuAction::OpenSettings | MenuAction::OpenClearLearning | MenuAction::OpenUpdatePage => {
            {
                let mut last = MENU_LAUNCH_LAST.lock().unwrap_or_else(PoisonError::into_inner);
                if !startup::rate_limit_allow(&mut last, Instant::now(), MENU_LAUNCH_MIN_GAP) {
                    return;
                }
            }
            let arg = match action {
                MenuAction::OpenSettings => None,
                MenuAction::OpenClearLearning => Some("--clear-learning"),
                MenuAction::OpenUpdatePage => Some("--open-update"),
                _ => return,
            };
            let _ = spawn_settings_child(&sctx.host_dir, arg);
        }
        MenuAction::SetLayoutStandard
        | MenuAction::SetLayoutEten
        | MenuAction::ToggleDemoteSensitive
        | MenuAction::TogglePrediction
        | MenuAction::ToggleAbbreviation
        | MenuAction::ToggleEnglish
        | MenuAction::ToggleRerank
        | MenuAction::ToggleThisAppChat => {
            // Single mutex serializes ALL HKCU toggle writes and enforces >= 150 ms global monotonic rate limit (S7).
            let mut last = MENU_WRITE_LAST.lock().unwrap_or_else(PoisonError::into_inner);
            if !startup::rate_limit_allow(&mut last, Instant::now(), MENU_WRITE_MIN_GAP) {
                return;
            }
            // Re-read authoritative `live_cfg` inside the write mutex so back-to-back toggles never race.
            let cfg = engine::client_config();
            if !startup::menu_action_precondition_ok(
                action,
                &cfg,
                may_toggle_chat,
                cfg!(feature = "release-ids"),
                cfg!(feature = "timing"),
                proto::APP_VERSION.tuple(),
            ) {
                return;
            }
            match action {
                MenuAction::SetLayoutStandard => {
                    // Layout rebuild is performed exclusively by the single `settings_reg` watcher thread (S7).
                    let _ = settings_reg::write_dword(settings::VAL_LAYOUT, 0);
                }
                MenuAction::SetLayoutEten => {
                    let _ = settings_reg::write_dword(settings::VAL_LAYOUT, 1);
                }
                MenuAction::ToggleDemoteSensitive => {
                    let next = !cfg.demote_sensitive;
                    if settings_reg::write_dword(settings::VAL_DEMOTE_SENSITIVE, u32::from(next)).is_ok() {
                        engine::update_in_place_field(|s| s.demote_sensitive = next);
                    }
                }
                MenuAction::TogglePrediction => {
                    let next = !cfg.prediction;
                    if settings_reg::write_dword(settings::VAL_PREDICTION, u32::from(next)).is_ok() {
                        engine::update_in_place_field(|s| s.prediction = next);
                    }
                }
                MenuAction::ToggleAbbreviation => {
                    let next = !cfg.abbreviation;
                    if settings_reg::write_dword(settings::VAL_ABBREVIATION, u32::from(next)).is_ok() {
                        engine::update_in_place_field(|s| s.abbreviation = next);
                    }
                }
                MenuAction::ToggleEnglish => {
                    let next = !cfg.english;
                    if settings_reg::write_dword(settings::VAL_ENGLISH, u32::from(next)).is_ok() {
                        engine::update_in_place_field(|s| s.english = next);
                    }
                }
                MenuAction::ToggleRerank => {
                    let next = !cfg.rerank;
                    if settings_reg::write_dword(settings::VAL_RERANK, u32::from(next)).is_ok() {
                        engine::update_in_place_field(|s| s.rerank = next);
                    }
                }
                MenuAction::ToggleThisAppChat => {
                    // S3: OS-verified client PID image basename ONLY; NEVER fall back to `Hello.app_id`.
                    let Some(exe) = query_pid_exe_basename(client.pid) else {
                        return;
                    };
                    if startup::is_app_chat_blocked(&exe) {
                        return;
                    }
                    if let Ok(Some(updated_map)) = settings_reg::toggle_app_profile(&exe) {
                        engine::update_app_profiles(updated_map);
                    }
                }
                _ => {}
            }
        }
    }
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
    if !send(p, seq, &ServerMsg::Welcome { build_hash: proto::BUILD_HASH, config: client_config_for(&client) }) {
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
                timing::record(timing::EV_KEY, t0, timing::now_us());
                if !send(p, seq, &m) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::Poll { ctx, snap }) => {
                if !send(p, seq, &ServerMsg::Polled(engine::poll(Owner { conn, ctx }, snap))) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::GetConfig) => {
                if !send(p, seq, &ServerMsg::Config(client_config_for(&client))) {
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
                timing::record(timing::EV_KEY, t0, timing::now_us());
                if !send(p, seq, &m) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::Page { ctx, delta }) => {
                let auth = LearnAuth { write: may_learn_write, read: may_learn_read };
                let m = match engine::page_with_auth(Owner { conn, ctx }, delta, auth) {
                    Answer::Out(o) => ServerMsg::Out(o),
                    Answer::Busy => ServerMsg::Busy,
                    Answer::NotReady => ServerMsg::NotReady,
                };
                timing::record(timing::EV_KEY, t0, timing::now_us());
                if !send(p, seq, &m) {
                    return;
                }
            }
            Accept::Msg(seq, ClientMsg::SetAscii { ctx, on }) => {
                let auth = LearnAuth { write: may_learn_write, read: may_learn_read };
                let m = match engine::set_ascii_with_auth(Owner { conn, ctx }, on, auth) {
                    Answer::Out(o) => {
                        if !o.core_error && !o.took_over {
                            diag::record_ascii(if on { "ascii_on" } else { "ascii_off" });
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
            Accept::Msg(seq, ClientMsg::MenuAction { action }) => {
                // WIN-W12 S2: unauthorized clients silently disconnect with zero reply and zero side effect.
                if !startup::may_menu_action(client.app_container, client.restricted, client.integrity) {
                    return;
                }
                let Some(act) = MenuAction::from_u8(action) else {
                    return;
                };
                handle_menu_action(&client, sctx, act);
                if !send(p, seq, &ServerMsg::Config(client_config_for(&client))) {
                    return;
                }
            }
            Accept::Msg(_, ClientMsg::Release { ctx }) => engine::release(Owner { conn, ctx }),
            Accept::Msg(_, ClientMsg::Reset { .. }) => engine::drop_connection(conn),
            _ => return,
        }
    }
}
