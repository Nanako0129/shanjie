//! The thin client (docs/spec/windows-tip.md §5.2, §5.4, §5.5 item 1 and §5.6): the text service no longer holds an
//! engine; each key goes to the resident host over a named pipe and back, synchronously, inside the key's edit session.
//!
//! - One connection per UI thread (one TIP instance per thread), opened by the first key, never in `ActivateEx`. A thread timer closes
//!   it after 60 s idle with no composition; it is also closed on `Deactivate`, after any failure, and after any answer other than `Out`
//!   (except transient `Busy`, which retries on the same live pipe within the single 200 ms `REPLY` deadline).
//! - Before anything is sent the host is checked (§5.5 item 1): the pipe's owner SID and session (handle only), then, outside an
//!   AppContainer, the server process's token and image path. A failure passes the key through.
//! - Every exchange has a 200 ms deadline; a wait that runs out is cancelled and its cancellation awaited (`pipeio`). Two timeouts in
//!   a row open the circuit breaker for 10 s. `Refuse { 1 }` passes every key through for the life of the process, `Refuse { 3 }`
//!   for 60 s.
//! - `ERROR_FILE_NOT_FOUND` starts the host without waiting for it, only from a process that meets every condition of §5.2.
//! - The semantic rerank is pulled (`poll`, from the timer of `tip.rs`, inside an asynchronous edit session): one `Poll`, one `Polled`, a 40 ms deadline of
//!   its own. A poll whose answer has not begun to arrive in time keeps the connection and is not counted by the circuit breaker; its late answer is dropped
//!   by its seq when it turns up (`poll::Late`, kept in the connection). An answer cut off part-way closes the connection like any other read failure.
//!
//! The host is the only holder of composition state: nothing typed is kept or replayed here. R2: no key or text reaches a log, a file
//! or an error; the timing file gets numbers only.
#[cfg(windows)]
use crate::appinfo;
#[cfg(windows)]
use crate::guard;
#[cfg(windows)]
use crate::leftctx;
#[cfg(windows)]
use crate::pipeio::{self, Pipe, ERR_BAD_DATA, ERR_TIMEOUT};
#[cfg(windows)]
use crate::poll::{Asked, Late, Seq, POLL_MS};
#[cfg(windows)]
use crate::timing::{self, pass};
#[cfg(windows)]
use crate::token::{self, Facts};
#[cfg(windows)]
use shanjie_win_proto::{self as proto, ClientMsg, Key, PollResult, ServerMsg};
use shanjie_win_proto::{ClientConfig, Out};
#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};
#[cfg(windows)]
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::core::{PCSTR, PCWSTR, PWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SUCCESS, HANDLE, HLOCAL, HWND, WAIT_OBJECT_0};
#[cfg(windows)]
use windows::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
#[cfg(windows)]
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
#[cfg(windows)]
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, FILE_FLAGS_AND_ATTRIBUTES,
};
#[cfg(windows)]
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringA;
#[cfg(windows)]
use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, PeekNamedPipe};
#[cfg(windows)]
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcessId, GetCurrentThreadId, InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

/// Clamps UI feature flags to safe single-column defaults when `Welcome.build_hash != proto::BUILD_HASH`,
/// preserving `key_scheme`, `layout`, and `config_gen` so basic composition continues cleanly.
pub(crate) fn sanitize_mismatched_config(mut cfg: ClientConfig) -> ClientConfig {
    cfg.candidate_vertical = true;
    cfg.prediction = false;
    cfg.english = false;
    cfg.shift_toggle = false;
    cfg.browser_first_syllable = false;
    cfg.abbreviation = false;
    cfg.cjk_spacing = false;
    // PROTO 6 fields degraded safely on build_hash mismatch (WIN-W12).
    cfg.loaded_packs_mask = 0;
    cfg.app_chat_state = shanjie_win_proto::APP_CHAT_HIDDEN;
    cfg.update_avail = (0, 0, 0);
    cfg
}

/// Pure token eligibility predicate matching host `startup::may_menu_action` (WIN-W12 S2):
/// `!app_container && !restricted && integrity >= MEDIUM_RID (0x2000)`.
pub(crate) const fn token_may_menu_action(app_container: bool, restricted: bool, integrity: u32) -> bool {
    !app_container && !restricted && integrity >= 0x2000
}

/// Degrades an `Out` from a mismatched host build into safe single-column vertical form
/// satisfying `proto::out_ok`: clears closed/empty/passive-prediction candidate states
/// uniformly, caps open candidate windows at `MAX_VISIBLE_ROWS` (9) single-column
/// vertical rows (`candidate_vertical = 1`, `candidate_columns = 0`), clamps
/// `candidate_selected` into `0..(candidates.len() as i32)`, keeps `candidate_first` /
/// `candidate_total` consistent with `proto::out_ok`, and clears newer UI metadata
/// (`pred_pending`, `english_run_utf16_*`, `active_span_utf16_*`).
pub(crate) fn sanitize_mismatched_out(out: &mut Out) {
    out.pred_pending = false;
    out.english_run_utf16_start = 0;
    out.english_run_utf16_len = 0;
    out.active_span_utf16_start = 0;
    out.active_span_utf16_len = 0;
    if out.candidate_selected < 0 || out.candidates.is_empty() || out.preedit.is_empty() {
        out.candidates.clear();
        out.candidate_selected = -1;
        out.candidate_first = 0;
        out.candidate_total = 0;
        out.candidate_vertical = 0;
        out.candidate_columns = 0;
    } else {
        out.candidate_vertical = 1;
        out.candidate_columns = 0;
        out.candidates.truncate(crate::cand::MAX_VISIBLE_ROWS);
        let max_sel = (out.candidates.len() - 1) as i32;
        out.candidate_selected = out.candidate_selected.clamp(0, max_sel);
        let len = out.candidates.len() as u32;
        out.candidate_first = out.candidate_first.min(u32::MAX - len);
        out.candidate_total = out.candidate_total.max(out.candidate_first + len);
    }
}

/// Evaluates `Welcome.build_hash` against `proto::BUILD_HASH`, returning `(sanitized_or_raw_config, version_mismatch)`.
pub(crate) fn apply_welcome(build_hash: u64, config: ClientConfig) -> (ClientConfig, bool) {
    let mismatch = build_hash != shanjie_win_proto::BUILD_HASH;
    let cfg = if mismatch { sanitize_mismatched_config(config) } else { config };
    (cfg, mismatch)
}

#[cfg(windows)]
const MISMATCH_DIAG: &[u8] = b"shanjie_tip: build_hash mismatch; degrading candidate UI\0";

#[cfg(windows)]
fn emit_build_mismatch_diag() {
    timing::diag(timing::EV_BUILD_MISMATCH);
    // SAFETY: static NUL-terminated ASCII literal with zero paths, user text, or build hashes (R2).
    unsafe {
        OutputDebugStringA(PCSTR(MISMATCH_DIAG.as_ptr()));
    }
}

/// §5.4's 200 ms deadline. The in-DLL engine measured a per-key p95 of 5.5 ms and a maximum of 12.5 ms (§3.13); 200 ms is far above both.
#[cfg(windows)]
const REPLY: Duration = Duration::from_millis(200);
#[cfg(windows)]
const IDLE: Duration = Duration::from_secs(60);
/// How often the idle check runs (the connection closes between 60 and 75 s idle).
#[cfg(windows)]
const IDLE_TICK_MS: u32 = 15_000;
#[cfg(windows)]
const BREAKER: Duration = Duration::from_secs(10);
#[cfg(windows)]
const COOLDOWN: Duration = Duration::from_secs(60);
#[cfg(windows)]
const BACKOFF: Duration = Duration::from_secs(10);
#[cfg(windows)]
const STILL_MISSING: Duration = Duration::from_secs(15);
/// `FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE | READ_CONTROL` (§5.5 item 2): exactly what the pipe's DACL grants an
/// AppContainer. `GENERIC_READ`/`GENERIC_WRITE` would ask for more and make every AppContainer look shut out.
#[cfg(windows)]
pub const PIPE_ACCESS: u32 = 0x0000_0001 | 0x0000_0002 | 0x0010_0000 | 0x0002_0000;
/// §5.5 item 3: the host can identify the client, never act as it.
#[cfg(windows)]
pub const PIPE_FLAGS: FILE_FLAGS_AND_ATTRIBUTES = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
#[cfg(windows)]
const HOST_EXE: &str = "shanjie-host.exe";
/// The one fixed argument of the host's command line (§5.2).
#[cfg(windows)]
const HOST_FLAG: &str = "--resident";

#[cfg(windows)]
pub enum Reply {
    /// The host's answer (checked: seq, caret, the candidate window's fields, no control characters; `proto::out_ok`).
    Out(Out),
    /// No answer to use: pass the key through (or, with a composition open, end it; §5.6). The connection is closed.
    Pass,
}

// ---- this process ----

#[cfg(windows)]
struct Me {
    facts: Facts,
    /// The pipe name, NUL-terminated.
    pipe: Vec<u16>,
    dir: PathBuf,
    host: PathBuf,
    may_connect: bool,
    may_launch: bool,
    allows_left_context: bool,
    /// Cached once at `Me` init (WIN-W4 §1.3, F8): `false` for the 10 password managers or unavailable image path.
    allow_learning_process: bool,
}

#[cfg(windows)]
fn me() -> Option<&'static Me> {
    static ME: OnceLock<Option<Me>> = OnceLock::new();
    ME.get_or_init(|| {
        let facts = token::process_facts()?;
        // The host sits beside this DLL (§5.1); a path that is not complete gives no client at all (dll::module_path).
        let dir = crate::dll::module_path()?.parent()?.to_path_buf();
        let sid = token::sid_string(&facts.user)?;
        let pipe = proto::pipe_name(&sid, facts.session).encode_utf16().chain([0]).collect();
        let may_connect = !token::is_service_account(&facts.user) && facts.integrity < token::SYSTEM_RID;
        let may_launch = may_connect
            && facts.integrity == token::MEDIUM_RID
            && facts.app_container.is_none()
            && !facts.elevated
            && !facts.restricted
            && facts.session != 0
            && !token::has_package();
        let allows_left_context = leftctx::token_allows_left_context(
            facts.elevated,
            facts.integrity,
            facts.app_container.is_some(),
            facts.restricted,
        );
        let allow_learning_process = crate::privacy_gate::query_current_process_allows_learning();
        Some(Me { host: dir.join(HOST_EXE), dir, pipe, facts, may_connect, may_launch, allows_left_context, allow_learning_process })
    })
    .as_ref()
}

/// Whether this process's token permits reading and sending left context (WIN-W5 §1.1, F1, F2).
#[cfg(windows)]
pub fn allows_left_context() -> bool {
    me().is_some_and(|m| m.allows_left_context)
}

/// Whether this process is eligible to connect to the resident host (WIN-W12 S6).
#[cfg(windows)]
pub fn may_connect() -> bool {
    me().is_some_and(|m| m.may_connect)
}

/// Whether this process's token satisfies `S2` (`!app_container && !restricted && integrity >= MEDIUM_RID`).
#[cfg(windows)]
pub fn may_menu_action() -> bool {
    me().is_some_and(|m| token_may_menu_action(m.facts.app_container.is_some(), m.facts.restricted, m.facts.integrity))
}

/// Whether this process is NOT on the 10-entry password manager list (cached once in `Me`, WIN-W4 F8 / WIN-W12 §1.2).
#[cfg(windows)]
pub fn allow_learning_process() -> bool {
    me().is_some_and(|m| m.allow_learning_process)
}

/// Milliseconds since this process first asked (for the process-wide deadlines below, kept in atomics, and for the poll timer of `tip.rs`).
#[cfg(windows)]
pub fn now_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(windows)]
fn later(d: Duration) -> u64 {
    now_ms() + d.as_millis() as u64
}

/// `Refuse { 1 }`: a host of another protocol version; only restarting the app helps (§5.6).
#[cfg(windows)]
static PERMANENT: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static BREAKER_UNTIL: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static COOLDOWN_UNTIL: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static TIMEOUTS: AtomicU32 = AtomicU32::new(0);
/// A connection (with its thread timer and thread-local destructor) has existed in this process.
#[cfg(windows)]
static ATTEMPTED: AtomicBool = AtomicBool::new(false);

/// Every key passes through: the circuit breaker, the permanent pass-through or the `Refuse { 3 }` cool-down (§5.4). The only
/// connection state `OnTestKeyDown` looks at.
#[cfg(windows)]
pub fn blocked() -> bool {
    let now = now_ms();
    PERMANENT.load(Ordering::Acquire) || now < BREAKER_UNTIL.load(Ordering::Acquire) || now < COOLDOWN_UNTIL.load(Ordering::Acquire)
}

/// The DLL must stay loaded: a thread timer or a thread-local destructor of this DLL may exist.
#[cfg(windows)]
pub fn attempted() -> bool {
    ATTEMPTED.load(Ordering::Acquire)
}

#[cfg(windows)]
fn failed(code: u32) {
    timing::diag_value(timing::EV_IO_FAILED, u64::from(code));
    if code == ERR_TIMEOUT {
        if TIMEOUTS.fetch_add(1, Ordering::AcqRel) + 1 >= 2 {
            BREAKER_UNTIL.store(later(BREAKER), Ordering::Release);
            TIMEOUTS.store(0, Ordering::Release);
        }
    } else {
        TIMEOUTS.store(0, Ordering::Release);
    }
}

#[cfg(windows)]
fn passed(reason: u64) {
    timing::diag_value(timing::EV_PASS, reason);
}

/// Any answer but the one wanted (§5.6): the reason is noted and its rule applied.
#[cfg(windows)]
fn refused(m: &ServerMsg) {
    TIMEOUTS.store(0, Ordering::Release);
    passed(match m {
        ServerMsg::Refuse { reason: proto::REFUSE_PROTO } => {
            PERMANENT.store(true, Ordering::Release);
            pass::REFUSE_PROTO
        }
        ServerMsg::Refuse { reason: proto::REFUSE_CLIENT } => {
            COOLDOWN_UNTIL.store(later(COOLDOWN), Ordering::Release);
            pass::REFUSE_CLIENT
        }
        // Rate-limited, or a code this build does not know: this key passes, the next one connects again.
        ServerMsg::Refuse { .. } => pass::REFUSE_LIMIT,
        ServerMsg::NotReady => pass::NOT_READY,
        ServerMsg::Busy => pass::BUSY,
        _ => pass::UNEXPECTED,
    });
}

// ---- the connection of this thread ----

#[cfg(windows)]
struct Link {
    pipe: Pipe,
    seq: u64,
    last: Instant,
    /// The last answer had a composition (non-empty preedit): no idle close then.
    composing: bool,
    /// The thread timer of the idle check (0: none).
    timer: usize,
    /// The host's latest `ClientConfig` snapshot (from `Welcome` or `T_CONFIG`; WIN-W1 §1.2, W1-05).
    config: ClientConfig,
    /// The polls and config refreshes of this connection whose answers are still to come after a timeout; gone with the connection.
    late: Late,
    /// True when `Welcome.build_hash != proto::BUILD_HASH` (old DLL talking to upgraded host, or vice versa).
    version_mismatch: bool,
}

#[cfg(windows)]
impl Drop for Link {
    fn drop(&mut self) {
        if self.timer != 0 {
            // SAFETY: a timer this thread set; failure is ignored.
            unsafe {
                let _ = KillTimer(None, self.timer);
            }
        }
    }
}

#[cfg(windows)]
thread_local! {
    static LINK: RefCell<Option<Link>> = const { RefCell::new(None) };
    static LAST_CONFIG: RefCell<Option<ClientConfig>> = const { RefCell::new(None) };
}

#[cfg(windows)]
fn cache_last_config(cfg: ClientConfig) {
    let _ = LAST_CONFIG.try_with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            *g = Some(cfg);
        }
    });
}

#[cfg(windows)]
impl Link {
    fn send(&mut self, m: &ClientMsg, deadline: Instant) -> Result<u64, u32> {
        self.seq += 1;
        let mut f = proto::encode_client(self.seq, m).ok_or(ERR_BAD_DATA)?;
        let res = self.pipe.write_all(&f, Some(deadline));
        f.fill(0);
        std::hint::black_box(&f);
        res?;
        Ok(self.seq)
    }

    /// The answer to the message `seq`.
    fn answer(&mut self, seq: u64, deadline: Instant) -> Result<ServerMsg, u32> {
        self.answer_counted(seq, deadline).map_err(|(code, _)| code)
    }

    /// The answer to the message `seq`. The late answer of a poll that timed out is dropped in front of it (`Late`); any other seq, a type this direction does
    /// not have (`T_PUSHED` among them) and an `Out` that fails the client's checks are malformed. A failure also says how many bytes of the message it
    /// stopped in had been read: 0 means the stream still stands at a message boundary.
    fn answer_counted(&mut self, seq: u64, deadline: Instant) -> Result<ServerMsg, (u32, usize)> {
        loop {
            let f = self.pipe.read_frame_counted(Some(deadline))?;
            let bad = (ERR_BAD_DATA, f.len());
            let (s, m) = proto::decode_server(&f).ok_or(bad)?;
            match self.late.judge(s, seq) {
                Seq::Mine => {}
                Seq::Late => continue,
                Seq::Bad => return Err(bad),
            }
            if let ServerMsg::Out(o) = &m {
                if !o.ran || !proto::out_ok(o) {
                    return Err(bad);
                }
            }
            return Ok(m);
        }
    }
}

/// How a key exchange ended without an `Out`.
#[cfg(windows)]
enum Step {
    /// The host did not get the key (§5.4: reconnect once, send once more).
    Write(u32),
    /// Sent; the answer failed or was malformed: never sent again (the host may have acted on it).
    Read(u32),
    Answer(ServerMsg),
}

/// Sends `T_GET_CONFIG` on `link` with a 40 ms deadline (`POLL_MS`). Never trips the key circuit breaker.
/// Returns `true` if the connection remains usable (updated or timed out cleanly before any byte arrived),
/// or `false` if the stream was cut / malformed / broken and the connection must close.
#[cfg(windows)]
fn get_config_on(link: &mut Link) -> bool {
    let deadline = Instant::now() + Duration::from_millis(POLL_MS);
    let note = |code: u32| timing::diag_value(timing::EV_IO_FAILED, u64::from(code));
    let seq = match link.send(&ClientMsg::GetConfig, deadline) {
        Ok(seq) => seq,
        Err(e) => {
            note(e);
            return false;
        }
    };
    match link.answer_counted(seq, deadline) {
        Ok(ServerMsg::Config(cfg)) => {
            let sanitized = if link.version_mismatch { sanitize_mismatched_config(cfg) } else { cfg };
            link.config = sanitized;
            cache_last_config(sanitized);
            link.last = Instant::now();
            true
        }
        Ok(m) => {
            refused(&m);
            false
        }
        Err((code, read)) => {
            note(code);
            code == ERR_TIMEOUT && link.late.timed_out(seq, read)
        }
    }
}

/// Sends `T_MENU_ACTION` on `link` with a 40 ms deadline (`POLL_MS`), following `get_config_on` semantics:
/// 0-byte timeout keeps the connection and never trips the key circuit breaker; partial-frame timeout or
/// malformed answer closes the connection; `ServerMsg::Config` updates `link.config` and `LAST_CONFIG` (WIN-W12 §1.3).
#[cfg(windows)]
fn menu_action_on(link: &mut Link, action: proto::MenuAction) -> (Option<ClientConfig>, bool) {
    let deadline = Instant::now() + Duration::from_millis(POLL_MS);
    let note = |code: u32| timing::diag_value(timing::EV_IO_FAILED, u64::from(code));
    let seq = match link.send(&ClientMsg::MenuAction { action: action as u8 }, deadline) {
        Ok(seq) => seq,
        Err(e) => {
            note(e);
            return (None, false);
        }
    };
    match link.answer_counted(seq, deadline) {
        Ok(ServerMsg::Config(cfg)) => {
            let effective = if link.version_mismatch { sanitize_mismatched_config(cfg) } else { cfg };
            link.config = effective;
            cache_last_config(effective);
            link.last = Instant::now();
            (Some(effective), true)
        }
        Ok(m) => {
            refused(&m);
            (None, false)
        }
        Err((code, read)) => {
            note(code);
            let keep = code == ERR_TIMEOUT && link.late.timed_out(seq, read);
            (None, keep)
        }
    }
}

/// Sends a closed-enum taskbar menu action (`T_MENU_ACTION`) to the host and returns the refreshed `ClientConfig`.
/// Caller MUST hold zero `TextService` / `LangBarButton` `RefCell` borrows (WIN-W12 §1.3, S2, S8).
#[cfg(windows)]
pub fn menu_action(action: proto::MenuAction) -> Option<ClientConfig> {
    if blocked() || !may_menu_action() {
        return None;
    }
    if !ready() {
        return None;
    }
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return None };
        let link = slot.as_mut()?;
        let (cfg, keep) = menu_action_on(link, action);
        if !keep {
            *slot = None;
        }
        cfg
    })
    .ok()
    .flatten()
}

/// Zeroes a temporary UTF-16 left-context buffer on every exit path (R2 / F5 defense-in-depth).
#[cfg(windows)]
struct ZeroU16(Vec<u16>);

#[cfg(windows)]
impl Drop for ZeroU16 {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

/// Short bounded backoff steps (ms) when the host replies `ServerMsg::Busy` due to a transient `SHARED.try_lock()` hold
/// (e.g. concurrent `Poll`, `GetConfig`, or settings hot-reload). Retries stay on the SAME live pipe and strictly inside
/// the single 200 ms `REPLY` deadline so transient contention never aborts an open composition or drops a keystroke.
const BUSY_BACKOFF_MS: [u64; 5] = [5, 10, 15, 20, 25];
/// Minimum remaining budget (ms) inside `REPLY` required AFTER waking from backoff sleep to safely send and read one
/// retry round-trip without turning `Busy` into `ERR_TIMEOUT` (well above the 5.5 ms p95 key decode time).
const BUSY_MIN_REMAIN_MS: u64 = 25;
/// Extra pre-sleep margin (ms) accounting for Windows' default 15.625 ms system timer quantization on `thread::sleep`.
const BUSY_TIMER_SLACK_MS: u64 = 16;

/// Computes how long to sleep before retrying on the same live pipe after `ServerMsg::Busy`,
/// given zero-based `attempt` and the time remaining until the overall `REPLY` deadline.
/// Returns `None` unless `remaining` covers the backoff step plus Windows timer slack and a full retry round-trip.
fn busy_retry_delay(attempt: u32, remaining: std::time::Duration) -> Option<std::time::Duration> {
    let idx = (attempt as usize).min(BUSY_BACKOFF_MS.len() - 1);
    let step = std::time::Duration::from_millis(BUSY_BACKOFF_MS[idx]);
    let required = step + std::time::Duration::from_millis(BUSY_MIN_REMAIN_MS + BUSY_TIMER_SLACK_MS);
    if remaining < required {
        return None;
    }
    Some(step)
}

/// Post-sleep guard: returns `true` iff enough time remains before `deadline` to send and read another retry
/// without risking `wait_ms == 0` -> `ERR_TIMEOUT` -> `TIMEOUTS` circuit-breaker corruption.
fn has_retry_roundtrip_budget(remaining: std::time::Duration) -> bool {
    remaining >= std::time::Duration::from_millis(BUSY_MIN_REMAIN_MS)
}

/// Zeroes a temporary UTF-16 left-context buffer inside `ClientMsg::Key` on every exit path (R2 / F5 defense-in-depth).
#[cfg(windows)]
struct ZeroClientMsg(ClientMsg);

#[cfg(windows)]
impl Drop for ZeroClientMsg {
    fn drop(&mut self) {
        if let ClientMsg::Key { ref mut left_context, .. } = self.0 {
            left_context.fill(0);
            std::hint::black_box(left_context);
        }
    }
}

#[cfg(windows)]
fn call_msg(link: &mut Link, m: ClientMsg) -> Result<(Out, bool), Step> {
    let m = ZeroClientMsg(m);
    let deadline = Instant::now() + REPLY;
    let t0 = timing::now_us();
    let mut attempt: u32 = 0;
    loop {
        let seq = link.send(&m.0, deadline).map_err(Step::Write)?;
        match link.answer(seq, deadline) {
            Ok(ServerMsg::Out(mut o)) => {
                timing::record(timing::EV_WAIT, t0, timing::now_us());
                TIMEOUTS.store(0, Ordering::Release);
                link.last = Instant::now();
                if link.version_mismatch {
                    sanitize_mismatched_out(&mut o);
                }
                link.composing = !o.preedit.is_empty();
                let keep = if o.config_gen != link.config.config_gen { get_config_on(link) } else { true };
                return Ok((o, keep));
            }
            Ok(ServerMsg::Busy) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if let Some(wait) = busy_retry_delay(attempt, remaining) {
                    std::thread::sleep(wait);
                    let after_sleep = deadline.saturating_duration_since(Instant::now());
                    if has_retry_roundtrip_budget(after_sleep) {
                        attempt = attempt.saturating_add(1);
                        continue;
                    }
                }
                return Err(Step::Answer(ServerMsg::Busy));
            }
            Ok(other) => return Err(Step::Answer(other)),
            Err(e) => return Err(Step::Read(e)),
        }
    }
}

#[cfg(windows)]
fn call(link: &mut Link, ctx: u64, k: Key, allow_learning: bool, left_context: &[u16]) -> Result<(Out, bool), Step> {
    call_msg(link, ClientMsg::Key { ctx, key: k, allow_learning, left_context: left_context.to_vec() })
}

/// Mouse pick of candidate/prediction index `index` for `ctx` (WIN-W2 §1.3, WIN-W8 §1.3).
/// Never reconnects on pipe failure (an open composition's host state cannot survive a dropped pipe);
/// transient `ServerMsg::Busy` retries on the same live pipe inside the 200 ms `REPLY` deadline.
#[cfg(windows)]
pub fn pick(ctx: u64, index: u32) -> Reply {
    if blocked() {
        return Reply::Pass;
    }
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return Reply::Pass };
        let Some(link) = slot.as_mut() else { return Reply::Pass };
        match call_msg(link, ClientMsg::Pick { ctx, index }) {
            Ok((o, keep)) => {
                if !keep {
                    *slot = None;
                }
                Reply::Out(o)
            }
            Err(step) => {
                *slot = None;
                match step {
                    Step::Write(e) | Step::Read(e) => failed(e),
                    Step::Answer(m) => refused(&m),
                }
                Reply::Pass
            }
        }
    })
    .unwrap_or(Reply::Pass)
}

/// Candidate page turn (`delta` ∈ {-1, +1}) for `ctx` (WIN-W8 §1.2, §1.3, W8-05).
/// Never reconnects on pipe failure; transient `ServerMsg::Busy` retries on the same live pipe within `REPLY`;
/// rejects any `delta` outside `{-1, 1}` locally before encoding.
#[cfg(windows)]
pub fn page(ctx: u64, delta: i8) -> Reply {
    if blocked() || (delta != -1 && delta != 1) {
        return Reply::Pass;
    }
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return Reply::Pass };
        let Some(link) = slot.as_mut() else { return Reply::Pass };
        match call_msg(link, ClientMsg::Page { ctx, delta }) {
            Ok((o, keep)) => {
                if !keep {
                    *slot = None;
                }
                Reply::Out(o)
            }
            Err(step) => {
                *slot = None;
                match step {
                    Step::Write(e) | Step::Read(e) => failed(e),
                    Step::Answer(m) => refused(&m),
                }
                Reply::Pass
            }
        }
    })
    .unwrap_or(Reply::Pass)
}

/// One key for `ctx` (this thread's context; its meaning stays inside this connection). `composing`: this instance has a composition
/// open; then a failed write is not sent again, because the host's state for that composition is gone (§5.6, first row).
/// `allow_learning`: per-key InputScope verdict, further narrowed by the cached password-manager process gate (`me.allow_learning_process`).
/// `left_context` is never cached and is zeroed on return.
#[cfg(windows)]
pub fn key(ctx: u64, k: Key, composing: bool, allow_learning: bool, left_context: Vec<u16>) -> Reply {
    let left_context = ZeroU16(left_context);
    if blocked() {
        return Reply::Pass;
    }
    let Some(me) = me() else { return Reply::Pass };
    let effective_allow = me.allow_learning_process && allow_learning;
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return Reply::Pass };
        for again in [false, true] {
            if slot.is_none() {
                *slot = connect(me);
            }
            let Some(link) = slot.as_mut() else { return Reply::Pass };
            match call(link, ctx, k, effective_allow, &left_context.0) {
                Ok((o, keep)) => {
                    if !keep {
                        *slot = None;
                    }
                    return Reply::Out(o);
                }
                Err(step) => {
                    *slot = None;
                    match step {
                        Step::Write(e) => {
                            failed(e);
                            if composing || again {
                                return Reply::Pass;
                            }
                        }
                        Step::Read(e) => {
                            failed(e);
                            return Reply::Pass;
                        }
                        Step::Answer(m) => {
                            refused(&m);
                            return Reply::Pass;
                        }
                    }
                }
            }
        }
        Reply::Pass
    })
    .unwrap_or(Reply::Pass)
}

/// Switches engine ASCII mode (`T_SET_ASCII`) for an open composition in `ctx` (WIN-W3 §1.2).
/// Routes through `call_msg` so `version_mismatch` output sanitization and `EV_WAIT` apply.
/// Never reconnects/retries on write failure because the host's composition state is gone if the pipe dropped.
#[cfg(windows)]
pub fn set_ascii(ctx: u64, on: bool) -> Reply {
    if blocked() {
        return Reply::Pass;
    }
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return Reply::Pass };
        let Some(link) = slot.as_mut() else { return Reply::Pass };
        match call_msg(link, ClientMsg::SetAscii { ctx, on }) {
            Ok((o, keep)) => {
                if !keep {
                    *slot = None;
                }
                Reply::Out(o)
            }
            Err(step) => {
                *slot = None;
                match step {
                    Step::Write(e) | Step::Read(e) => failed(e),
                    Step::Answer(m) => refused(&m),
                }
                Reply::Pass
            }
        }
    })
    .unwrap_or(Reply::Pass)
}

/// Refreshes this thread's cached `ClientConfig` from the host if already connected (WIN-W1 §1.2, W1-05).
/// Called from `OnSetThreadFocus` and `OnSetFocus` when no composition is open. 40 ms timeout; never opens
/// a new connection, never starts the host, and never trips the key circuit breaker.
#[cfg(windows)]
pub fn get_config() {
    if blocked() {
        return;
    }
    let _ = LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(link) = slot.as_mut() else { return };
        if !get_config_on(link) {
            *slot = None;
        }
    });
}

/// One poll for the rerank of the composition in `ctx` (docs/spec/windows-tip.md §5.4), from an asynchronous edit session: `acked` is the number of the last snapshot written.
/// Never connects and never starts the host: with no connection (or the client blocked) there is nothing to ask, and the next key deals with that (§5.6).
/// - No byte of the answer within `POLL_MS`: `TimedOut`. The connection stays, the circuit breaker does not count it, the late answer is dropped later.
/// - The answer cut off part-way, a failed write, a malformed message, a broken pipe, an answer of another type: `Failed`, the connection is closed.
/// The snapshot's own checks (`proto::snapshot_ok`) are the caller's (`poll::Poller::session`).
#[cfg(windows)]
pub fn poll(ctx: u64, acked: u64) -> Asked {
    const NOTHING: Asked = Asked::Idle { pending: false, pred_pending: false };
    if blocked() {
        return NOTHING;
    }
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return NOTHING };
        let Some(link) = slot.as_mut() else { return NOTHING };
        let asked = poll_on(link, ctx, acked);
        if matches!(asked, Asked::Failed) {
            *slot = None;
        }
        asked
    })
    .unwrap_or(NOTHING)
}

#[cfg(windows)]
fn poll_on(link: &mut Link, ctx: u64, acked: u64) -> Asked {
    let deadline = Instant::now() + Duration::from_millis(POLL_MS);
    // A poll's failures are noted (event 62) but never counted by the circuit breaker: that is for keys.
    let note = |code: u32| timing::diag_value(timing::EV_IO_FAILED, u64::from(code));
    let seq = match link.send(&ClientMsg::Poll { ctx, snap: acked }, deadline) {
        Ok(seq) => seq,
        Err(e) => {
            note(e);
            return Asked::Failed;
        }
    };
    match link.answer_counted(seq, deadline) {
        Ok(ServerMsg::Polled(p)) => {
            if p.config_gen != link.config.config_gen && !get_config_on(link) {
                return Asked::Failed;
            }
            let pred_pending = !link.version_mismatch && p.pred_pending;
            match p.what {
                PollResult::Snapshot { snap, mut out } => {
                    if !proto::snapshot_ok(&out) {
                        return Asked::Failed;
                    }
                    if link.version_mismatch {
                        sanitize_mismatched_out(&mut out);
                    }
                    Asked::Snapshot { snap, out, pending: p.pending, pred_pending }
                }
                PollResult::Idle => Asked::Idle { pending: p.pending, pred_pending },
                PollResult::Running => {
                    if link.version_mismatch && !p.pending {
                        Asked::Idle { pending: false, pred_pending: false }
                    } else {
                        Asked::Running
                    }
                }
            }
        }
        Ok(m) => {
            refused(&m);
            Asked::Failed
        }
        Err((code, read)) => {
            note(code);
            if code == ERR_TIMEOUT && link.late.timed_out(seq, read) {
                Asked::TimedOut
            } else {
                Asked::Failed
            }
        }
    }
}

/// Called from `OnTestKeyDown` with an empty composition (§5.4): makes sure this thread has a working connection, connecting (and
/// starting the host when the pipe is missing and this process may) as `key` would. `false` means the key must pass through, and
/// `OnTestKeyDown` must say so itself: in an IMM32 (CUAS) host such as the Run dialog, a key `OnTestKeyDown` claimed reaches the app
/// as `VK_PROCESSKEY` and is lost when `OnKeyDown` then lets it go (seen in the VM: the passed-through `s` never appeared).
#[cfg(windows)]
pub fn ready() -> bool {
    if blocked() {
        return false;
    }
    let Some(me) = me() else { return false };
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return false };
        // A connection kept from an earlier key may point at a host that has since ended: a broken pipe fails a zero-byte peek at
        // once (no wait), so it is dropped and a new one made here, before the key is claimed.
        // SAFETY: a pipe handle this connection owns; no buffers.
        if slot.as_ref().is_some_and(|l| unsafe { PeekNamedPipe(l.pipe.handle(), None, 0, None, None, None) }.is_err()) {
            *slot = None;
        }
        if slot.is_none() {
            *slot = connect(me);
        }
        slot.is_some()
    })
    .unwrap_or(false)
}

/// The key scheme of this thread's live connection (from its `Welcome` or latest `T_CONFIG`), or `None` when not connected.
#[cfg(windows)]
#[allow(dead_code)]
pub fn scheme() -> Option<u8> {
    LINK.try_with(|cell| cell.try_borrow().ok().and_then(|slot| slot.as_ref().map(|l| l.config.key_scheme))).ok().flatten()
}

/// The latest `ClientConfig` cached on this thread's live connection (for W2–W8 consumers).
#[cfg(windows)]
pub fn config() -> Option<ClientConfig> {
    LINK.try_with(|cell| cell.try_borrow().ok().and_then(|slot| slot.as_ref().map(|l| l.config))).ok().flatten()
}

/// The live connection's `ClientConfig` if connected, else the most recent sanitized `ClientConfig` observed on this thread
/// (preserves `cjk_spacing` / `shift_toggle` across 60 s idle pipe closes without waking the host).
#[cfg(windows)]
pub fn last_config() -> Option<ClientConfig> {
    config().or_else(|| LAST_CONFIG.try_with(|c| c.try_borrow().ok().and_then(|g| *g)).ok().flatten())
}

/// A message without an answer (`Release`, `Reset`); a failed write closes the connection.
#[cfg(windows)]
fn tell(m: ClientMsg) {
    let _ = LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let ok = match slot.as_mut() {
            Some(link) => {
                let sent = link.send(&m, Instant::now() + REPLY).is_ok();
                link.composing = false;
                link.last = Instant::now();
                sent
            }
            None => true,
        };
        if !ok {
            *slot = None;
        }
    });
}

/// This instance's composition in `ctx` ended (focus moved, `Deactivate`, the app ended it, a failed edit): the host drops it if this
/// connection and `ctx` still own its engine.
#[cfg(windows)]
pub fn release(ctx: u64) {
    tell(ClientMsg::Release { ctx });
}

/// After a caught panic: the host resets whatever this connection owns, and the connection is closed (an exchange may have been cut
/// in the middle).
#[cfg(windows)]
pub fn reset_after_panic() {
    tell(ClientMsg::Reset { ctx: 0 });
    close();
}

/// `Deactivate`: this thread's connection closes.
#[cfg(windows)]
pub fn close() {
    let _ = LINK.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = None;
        }
    });
}

/// The idle check (a thread timer: it runs on this UI thread, from its message loop). It never waits and never runs inside a key's
/// exchange (the link is borrowed then).
#[cfg(windows)]
unsafe extern "system" fn idle_tick(_hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    guard::run(
        (),
        || {
            let _ = LINK.try_with(|cell| {
                let Ok(mut slot) = cell.try_borrow_mut() else { return };
                match slot.as_ref() {
                    Some(l) if l.timer == id => {
                        if !l.composing && l.last.elapsed() >= IDLE {
                            *slot = None;
                        }
                    }
                    // A timer whose connection is gone.
                    _ => {
                        // SAFETY: a timer of this thread.
                        unsafe {
                            let _ = KillTimer(None, id);
                        }
                    }
                }
            });
        },
        || {},
    );
}

// ---- connecting ----

/// Opens the pipe exactly as §5.5 items 2 and 3 say (access and impersonation level). The Win32 code on failure.
#[cfg(windows)]
pub fn open(name: &[u16]) -> Result<Pipe, u32> {
    // SAFETY: `name` is NUL-terminated.
    let h = unsafe { CreateFileW(PCWSTR(name.as_ptr()), PIPE_ACCESS, FILE_SHARE_MODE(0), None, OPEN_EXISTING, PIPE_FLAGS, None) }.map_err(|e| pipeio::win32(&e))?;
    Pipe::new(h).ok_or(ERR_BAD_DATA)
}

#[cfg(windows)]
fn handshake(link: &mut Link, pid: u32, tid: u32) -> bool {
    let deadline = Instant::now() + REPLY;
    let hello = ClientMsg::Hello { build_hash: proto::BUILD_HASH, pid, tid, app_id: appinfo::hello_app_id() };
    match link.send(&hello, deadline).and_then(|seq| link.answer(seq, deadline)) {
        Ok(ServerMsg::Welcome { build_hash, config }) => {
            let (cfg, mismatch) = apply_welcome(build_hash, config);
            link.version_mismatch = mismatch;
            link.config = cfg;
            cache_last_config(cfg);
            if mismatch {
                emit_build_mismatch_diag();
            }
            true
        }
        Ok(m) => {
            refused(&m);
            false
        }
        Err(e) => {
            failed(e);
            false
        }
    }
}

#[cfg(windows)]
fn connect(me: &Me) -> Option<Link> {
    if !me.may_connect {
        passed(pass::NO_CONNECT);
        return None;
    }
    let pipe = match open(&me.pipe) {
        Ok(p) => p,
        Err(e) if e == ERROR_FILE_NOT_FOUND.0 => {
            launch(me);
            return None;
        }
        Err(e) if e == ERROR_PIPE_BUSY.0 => {
            passed(pass::PIPE_BUSY);
            return None;
        }
        // ERROR_ACCESS_DENIED for a sandbox the DACL does not let in, among others.
        Err(e) => {
            failed(e);
            return None;
        }
    };
    if !server_ok(me, pipe.handle()) {
        passed(pass::SERVER_CHECK);
        return None;
    }
    let mut link = Link { pipe, seq: 0, last: Instant::now(), composing: false, timer: 0, config: ClientConfig::default(), late: Late::default(), version_mismatch: false };
    // SAFETY: plain queries.
    let (pid, tid) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    if !handshake(&mut link, pid, tid) {
        return None;
    }
    TIMEOUTS.store(0, Ordering::Release);
    ATTEMPTED.store(true, Ordering::Release);
    // SAFETY: a thread timer; its procedure is guarded and this DLL never unloads once `attempted`.
    link.timer = unsafe { SetTimer(None, 0, IDLE_TICK_MS, Some(idle_tick)) };
    Some(link)
}

/// The pipe's owner SID, from the handle alone.
#[cfg(windows)]
fn pipe_owner(h: HANDLE) -> Option<Vec<u8>> {
    let mut owner = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid out pointers; the descriptor is LocalAlloc memory, freed after the SID is copied out of it.
    unsafe {
        if GetSecurityInfo(h, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut sd)) != ERROR_SUCCESS {
            return None;
        }
        let b = token::sid_bytes(owner);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        b
    }
}

/// §5.5 item 1: (a) the pipe's owner is this user and the server is in this session (every client, AppContainer included);
/// (b) outside an AppContainer, the server process's token is this user at exactly Medium, not an AppContainer, not restricted; (c)
/// its image is the `shanjie-host.exe` beside this DLL, as a supplement. An AppContainer cannot open the server process, so it gets
/// (a) only: the residual risk §5.5 item 1 accepts.
#[cfg(windows)]
fn server_ok(me: &Me, h: HANDLE) -> bool {
    let mut session = u32::MAX;
    // SAFETY: valid out pointer.
    let same_session = unsafe { GetNamedPipeServerSessionId(h, &mut session) }.is_ok() && session == me.facts.session;
    if !same_session || pipe_owner(h).as_deref() != Some(me.facts.user.as_slice()) {
        return false;
    }
    if me.facts.app_container.is_some() {
        return true;
    }
    let mut pid = 0u32;
    // SAFETY: valid out pointer.
    if unsafe { GetNamedPipeServerProcessId(h, &mut pid) }.is_err() {
        return false;
    }
    // SAFETY: a query-only handle, closed below.
    let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return false };
    let ok = server_token_ok(me, p) && image_ok(me, p);
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(p);
    }
    ok
}

#[cfg(windows)]
fn server_token_ok(me: &Me, p: HANDLE) -> bool {
    let mut t = HANDLE::default();
    // SAFETY: valid out pointer; the token is closed below.
    if unsafe { OpenProcessToken(p, TOKEN_QUERY, &mut t) }.is_err() {
        return false;
    }
    let f = token::facts(t);
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(t);
    }
    f.is_some_and(|f| f.user == me.facts.user && f.integrity == token::MEDIUM_RID && f.app_container.is_none() && !f.restricted)
}

/// Win32 path, compared ordinally without case; a path that cannot be read fails.
#[cfg(windows)]
fn image_ok(me: &Me, p: HANDLE) -> bool {
    let mut buf = vec![0u16; 32_768];
    let mut n = buf.len() as u32;
    // SAFETY: `buf` holds `n` units.
    if unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n) }.is_err() {
        return false;
    }
    let want: Vec<u16> = me.host.as_os_str().encode_wide().collect();
    // SAFETY: two live slices.
    unsafe { CompareStringOrdinal(&buf[..n as usize], &want, true) == CSTR_EQUAL }
}

// ---- starting the host (§5.2) ----

#[cfg(windows)]
struct Launched {
    at: Instant,
    /// The process handle (as a number, so the state can sit in a static) of a start that succeeded.
    process: Option<isize>,
    noted_missing: bool,
}

#[cfg(windows)]
static LAUNCH: Mutex<Option<Launched>> = Mutex::new(None);

/// The pipe is not there. Starts the host when this process may, without waiting: this key passes through either way. One start at a
/// time per process (`try_lock`), at most one per 10 s.
#[cfg(windows)]
fn launch(me: &Me) {
    if !me.may_launch {
        passed(pass::NOT_ELIGIBLE);
        return;
    }
    let Ok(mut g) = LAUNCH.try_lock() else {
        passed(pass::BACKOFF);
        return;
    };
    if let Some(l) = g.as_mut() {
        if let Some(h) = l.process {
            // SAFETY: a process handle this process owns; a zero wait.
            let exited = unsafe { WaitForSingleObject(HANDLE(h as *mut _), 0) } == WAIT_OBJECT_0;
            if !l.noted_missing && (exited || l.at.elapsed() >= STILL_MISSING) {
                l.noted_missing = true;
                passed(pass::STILL_MISSING);
            }
        }
        if l.at.elapsed() < BACKOFF {
            passed(pass::BACKOFF);
            return;
        }
    }
    let process = spawn(me);
    match process {
        Some(_) => timing::diag(timing::EV_LAUNCHED),
        None => passed(pass::LAUNCH_FAILED),
    }
    if let Some(old) = g.take().and_then(|l| l.process) {
        // SAFETY: the handle of the previous start, closed once.
        unsafe {
            let _ = CloseHandle(HANDLE(old as *mut _));
        }
    }
    *g = Some(Launched { at: Instant::now(), process, noted_missing: false });
}

#[cfg(windows)]
fn wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// `SystemRoot=<Windows folder>` and nothing else: no `PATH`, `__COMPAT_LAYER` or `RUST_*` of the host app reaches the host.
#[cfg(windows)]
fn minimal_environment() -> Option<Vec<u16>> {
    let mut dir = vec![0u16; 512];
    // SAFETY: `dir` is a live buffer.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut dir)) } as usize;
    if n == 0 || n >= dir.len() {
        return None;
    }
    let mut env: Vec<u16> = "SystemRoot=".encode_utf16().collect();
    env.extend_from_slice(&dir[..n]);
    env.extend_from_slice(&[0, 0]);
    Some(env)
}

/// `CreateProcessW` of §5.2: the absolute path beside this DLL, a quoted command line with one fixed flag, the install folder
/// as the working directory, the minimal environment, only an inheritable NUL handle as the three standard handles (the handle list
/// lets nothing else through), no window, detached, out of the app's job: a job that refuses breakaway makes this fail, and then the
/// host is not started at all. The process handle on success.
#[cfg(windows)]
fn spawn(me: &Me) -> Option<isize> {
    let app = wide_nul(me.host.as_os_str());
    let quote = u16::from(b'"');
    let mut cmd: Vec<u16> = std::iter::once(quote).chain(me.host.as_os_str().encode_wide()).chain([quote]).chain(format!(" {HOST_FLAG}").encode_utf16()).chain([0]).collect();
    let dir = wide_nul(me.dir.as_os_str());
    let env = minimal_environment()?;
    let nul_name: Vec<u16> = "NUL".encode_utf16().chain([0]).collect();
    let inherit = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: true.into() };
    // SAFETY: plain calls with live, NUL-terminated buffers; every handle and the attribute list are released before returning.
    unsafe {
        let nul = CreateFileW(PCWSTR(nul_name.as_ptr()), (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, Some(&inherit), OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()?;
        let mut size = 0usize;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        // usize elements: the list is pointer-aligned.
        let mut list_buf = vec![0usize; size.div_ceil(std::mem::size_of::<usize>()).max(1)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(list_buf.as_mut_ptr().cast());
        let mut pi = PROCESS_INFORMATION::default();
        let handles = [nul];
        let started = InitializeProcThreadAttributeList(Some(list), 1, None, &mut size).is_ok() && {
            let ok = UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(handles.as_ptr().cast()), std::mem::size_of_val(&handles), None, None).is_ok()
                && {
                    let si = STARTUPINFOEXW {
                        StartupInfo: STARTUPINFOW {
                            cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                            dwFlags: STARTF_USESTDHANDLES,
                            hStdInput: nul,
                            hStdOutput: nul,
                            hStdError: nul,
                            ..Default::default()
                        },
                        lpAttributeList: list,
                    };
                    let flags = CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
                    CreateProcessW(PCWSTR(app.as_ptr()), Some(PWSTR(cmd.as_mut_ptr())), None, None, true, flags, Some(env.as_ptr().cast()), PCWSTR(dir.as_ptr()), &si.StartupInfo, &mut pi)
                        .is_ok()
                };
            DeleteProcThreadAttributeList(list);
            ok
        };
        let _ = CloseHandle(nul);
        if !started {
            return None;
        }
        let _ = CloseHandle(pi.hThread);
        Some(pi.hProcess.0 as isize)
    }
}

#[cfg(all(windows, test))]
mod tests {
    //! §5.5 item 3 (§5.11 item 10): a test server impersonates a client opened with the production `open`, and the
    //! impersonation level it gets is `SecurityIdentification`.
    use super::open;
    use crate::pipeio::{self, Pipe};
    use std::time::{Duration, Instant};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows::Win32::Security::{GetTokenInformation, RevertToSelf, SecurityIdentification, TokenImpersonationLevel, SECURITY_IMPERSONATION_LEVEL, TOKEN_QUERY};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
    use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

    #[test]
    fn the_host_can_only_identify_the_client() {
        let name: Vec<u16> = format!(r"\\.\pipe\shanjie-test-sqos-{}", std::process::id()).encode_utf16().chain([0]).collect();
        // SAFETY: plain calls; the handles are owned by `Pipe`.
        let server = unsafe {
            let h = CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 4096, 4096, 0, None);
            assert!(h != INVALID_HANDLE_VALUE, "test pipe created");
            Pipe::new(h).expect("event")
        };
        let client_name = name.clone();
        let client = std::thread::spawn(move || {
            let c = open(&client_name).expect("the production open reaches the test pipe");
            c.write_all(&[7], Some(Instant::now() + Duration::from_secs(5))).expect("one byte written");
            let mut done = [0u8; 1];
            let _ = c.read_exact(&mut done, Some(Instant::now() + Duration::from_secs(5)));
        });
        // SAFETY: `ov` stays alive until the connect has completed (a pending one is waited for with bWait = TRUE).
        unsafe {
            let mut ov = OVERLAPPED { hEvent: server.event(), ..Default::default() };
            if let Err(e) = ConnectNamedPipe(server.handle(), Some(&mut ov)) {
                if pipeio::win32(&e) == ERROR_IO_PENDING.0 {
                    let mut n = 0u32;
                    GetOverlappedResult(server.handle(), &ov, &mut n, true).expect("client connected");
                } else {
                    assert!(pipeio::win32(&e) == ERROR_PIPE_CONNECTED.0, "client connected");
                }
            }
        }
        // A pipe server can impersonate only after it has read from the client.
        let mut b = [0u8; 1];
        server.read_exact(&mut b, Some(Instant::now() + Duration::from_secs(5))).expect("byte read");
        let mut level = SECURITY_IMPERSONATION_LEVEL(-1);
        // SAFETY: impersonation is reverted before anything else runs on this thread.
        unsafe {
            ImpersonateNamedPipeClient(server.handle()).expect("impersonate");
            let mut t = HANDLE::default();
            let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut t);
            let mut len = 0u32;
            let read = opened.is_ok() && GetTokenInformation(t, TokenImpersonationLevel, Some((&mut level as *mut SECURITY_IMPERSONATION_LEVEL).cast()), 4, &mut len).is_ok();
            if opened.is_ok() {
                let _ = CloseHandle(t);
            }
            RevertToSelf().expect("revert");
            assert!(read, "the impersonation token can be read with OpenAsSelf");
        }
        assert!(level == SecurityIdentification, "the client allows identification only");
        server.write_all(&[1], Some(Instant::now() + Duration::from_secs(5))).expect("release the client");
        client.join().expect("client thread");
    }

    /// A one-instance test pipe and the server's end of it, connected to a client opened with the production `open`.
    fn pair(tag: &str) -> (Pipe, Pipe) {
        let name: Vec<u16> = format!(r"\\.\pipe\shanjie-test-{tag}-{}", std::process::id()).encode_utf16().chain([0]).collect();
        // SAFETY: plain calls; the handles are owned by `Pipe`; `ov` stays alive until the connect has completed.
        unsafe {
            let h = CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 4096, 4096, 0, None);
            assert!(h != INVALID_HANDLE_VALUE, "test pipe created");
            let server = Pipe::new(h).expect("event");
            let mut ov = OVERLAPPED { hEvent: server.event(), ..Default::default() };
            let pending = ConnectNamedPipe(server.handle(), Some(&mut ov));
            let client = open(&name).expect("the production open reaches the test pipe");
            if let Err(e) = pending {
                if pipeio::win32(&e) == ERROR_IO_PENDING.0 {
                    let mut n = 0u32;
                    GetOverlappedResult(server.handle(), &ov, &mut n, true).expect("client connected");
                } else {
                    assert!(pipeio::win32(&e) == ERROR_PIPE_CONNECTED.0, "client connected");
                }
            }
            (server, client)
        }
    }

    fn soon() -> Option<Instant> {
        Some(Instant::now() + Duration::from_secs(5))
    }

    fn composition(text: &str, pending: bool) -> super::Out {
        let preedit: Vec<u16> = text.encode_utf16().collect();
        super::Out {
            config_gen: 0,
            ran: true,
            core_error: false,
            took_over: false,
            handled: true,
            pending,
            pred_pending: false,
            commit: vec![],
            cursor_utf16: preedit.len() as u32,
            preedit,
            candidate_selected: -1,
            candidate_first: 0,
            candidate_total: 0,
            candidate_vertical: 0,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates: vec![],
        }
    }

    fn link(pipe: Pipe) -> super::Link {
        super::Link { pipe, seq: 0, last: Instant::now(), composing: true, timer: 0, config: super::ClientConfig::default(), late: super::Late::default(), version_mismatch: false }
    }

    /// docs/spec/windows-tip.md §5.6: a poll whose answer has not begun to arrive in 40 ms keeps the connection and is not counted by the circuit breaker; its late answer is
    /// dropped in front of the next key's answer, whose composition is then the right one.
    #[test]
    fn a_poll_that_times_out_with_nothing_read_keeps_the_connection_and_its_late_answer_is_dropped() {
        use super::{proto, Asked, ClientMsg, Key, PollResult, ServerMsg};
        let (server, client) = pair("late");
        let mut l = link(client);
        let before = super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire);
        let t0 = Instant::now();
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::TimedOut), "no answer in time: a timeout, not a failure");
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(35) && took < Duration::from_millis(1000), "the poll has its own short deadline (40 ms)");
        assert!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire) == before, "the circuit breaker does not count a poll");
        let late = proto::encode_server(1, &ServerMsg::Polled(proto::Polled { config_gen: 0, pending: true, pred_pending: false, what: PollResult::Snapshot { snap: 1, out: composition("我再", true) } })).unwrap();
        server.write_all(&late, soon()).expect("late answer written");
        server.write_all(&proto::encode_server(2, &ServerMsg::Out(composition("我再ㄋ", true))).unwrap(), soon()).expect("key answer written");
        match super::call(&mut l, 7, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, true, &[]) {
            Ok((o, true)) => assert!(o.preedit == "我再ㄋ".encode_utf16().collect::<Vec<u16>>(), "the key's own answer is taken, the late one dropped"),
            _ => panic!("the key after a timed-out poll failed"),
        }
        let seq = l.send(&ClientMsg::Release { ctx: 7 }, Instant::now() + Duration::from_secs(1)).expect("write");
        assert!(seq == 3);
        server.write_all(&late, soon()).expect("written");
        assert!(l.answer(seq, Instant::now() + Duration::from_secs(1)).is_err(), "an old seq with nothing owed is malformed");
        let (_server2, client2) = pair("late2");
        assert!(matches!(link(client2).late.judge(1, 2), super::Seq::Bad), "the record of late answers does not outlive its connection");
    }

    #[test]
    fn a_poll_whose_answer_is_cut_off_part_way_fails_and_the_connection_is_closed() {
        use super::{proto, Asked, PollResult, ServerMsg, LINK};
        for cut in [1usize, 4, 26] {
            let (server, client) = pair(&format!("cut{cut}"));
            let f = proto::encode_server(1, &ServerMsg::Polled(proto::Polled { config_gen: 0, pending: true, pred_pending: false, what: PollResult::Running })).unwrap();
            assert!(f.len() == 27);
            server.write_all(&f[..cut], soon()).expect("part of an answer written");
            LINK.with(|cell| *cell.borrow_mut() = Some(link(client)));
            assert!(matches!(super::poll(7, 0), Asked::Failed), "{cut} bytes read, then the deadline: a failure");
            assert!(LINK.with(|cell| cell.borrow().is_none()), "the connection is closed");
            assert!(matches!(super::poll(7, 0), Asked::Idle { pending: false, pred_pending: false }), "with no connection a poll asks nothing");
        }
    }

    #[test]
    fn a_poll_reads_polled_and_nothing_else() {
        use super::{proto, Asked, PollResult, ServerMsg};
        let (server, client) = pair("types");
        let mut l = link(client);
        for (seq, what) in [(1, PollResult::Running), (2, PollResult::Idle), (3, PollResult::Snapshot { snap: 3, out: composition("我再", true) })] {
            server.write_all(&proto::encode_server(seq, &ServerMsg::Polled(proto::Polled { config_gen: 0, pending: true, pred_pending: false, what })).unwrap(), soon()).expect("written");
        }
        let mut f = proto::encode_server(4, &ServerMsg::Busy).unwrap();
        f[6..8].copy_from_slice(&proto::T_PUSHED.to_le_bytes());
        server.write_all(&f, soon()).expect("written");
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::Running));
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::Idle { pending: true, pred_pending: false }));
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::Snapshot { snap: 3, pending: true, pred_pending: false, .. }));
        assert!(matches!(super::poll_on(&mut l, 7, 3), Asked::Failed), "T_PUSHED is malformed");
        assert!(matches!(super::poll(7, 0), Asked::Idle { pending: false, pred_pending: false }));
    }

    /// WIN-W1 §1.2 (W1-05): `config_gen` mismatch on `Out` triggers `T_GET_CONFIG` refresh,
    /// and a 40 ms timeout on `T_GET_CONFIG` keeps the connection without tripping the key breaker.
    #[test]
    fn config_gen_mismatch_refreshes_config_and_timeout_does_not_trip_breaker() {
        use super::{proto, ClientConfig, Key, ServerMsg};
        let (server, client) = pair("cfg");
        let mut l = link(client);
        assert!(l.config.config_gen == 0 && l.config.key_scheme == 1);
        // 1. Key answer (seq 1) announces config_gen=2, followed by Config (seq 2) switching key_scheme to 0.
        let mut out_v2 = composition("你", false);
        out_v2.config_gen = 2;
        let cfg_v2 = ClientConfig { config_gen: 2, key_scheme: 0, ..ClientConfig::default() };
        server.write_all(&proto::encode_server(1, &ServerMsg::Out(out_v2)).unwrap(), soon()).expect("out written");
        server.write_all(&proto::encode_server(2, &ServerMsg::Config(cfg_v2)).unwrap(), soon()).expect("cfg written");
        let Ok((o, keep)) = super::call(&mut l, 7, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, true, &[]) else { panic!("key call") };
        assert!(keep && o.config_gen == 2);
        assert!(l.config == cfg_v2 && l.config.key_scheme == 0, "ClientConfig updated on config_gen mismatch");

        // 2. Explicit get_config timeout with 0 bytes read keeps connection and leaves TIMEOUTS untouched.
        let before = super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire);
        assert!(super::get_config_on(&mut l), "0-byte timeout keeps link alive");
        assert!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire) == before, "circuit breaker not tripped by get_config");
    }

    #[test]
    fn handshake_with_mismatched_build_hash_marks_mismatch_and_sanitizes() {
        use super::{proto, Asked, ClientConfig, Key, PollResult, ServerMsg};
        let (server, client) = pair("mismatch");
        let mut l = link(client);
        let mismatched_hash = proto::BUILD_HASH ^ 0xDEAD_BEEF_CAFE_BABEu64;
        let raw_cfg = ClientConfig {
            config_gen: 7,
            key_scheme: 0,
            layout: 1,
            candidate_vertical: false,
            prediction: true,
            english: true,
            ..ClientConfig::default()
        };
        server.write_all(&proto::encode_server(1, &ServerMsg::Welcome { build_hash: mismatched_hash, config: raw_cfg }).unwrap(), soon()).expect("welcome written");
        assert!(super::handshake(&mut l, 100, 200));
        assert!(l.version_mismatch, "mismatched build_hash must mark version_mismatch");
        assert!(l.config.candidate_vertical && !l.config.prediction && !l.config.english);
        assert!(l.config.key_scheme == 0 && l.config.layout == 1 && l.config.config_gen == 7);

        let mut expanded = composition("你", false);
        expanded.config_gen = 7;
        expanded.pred_pending = true;
        expanded.candidate_vertical = 1;
        expanded.candidate_columns = 3;
        expanded.candidate_selected = 15;
        expanded.candidate_total = 27;
        expanded.candidates = (0..27).map(|i| vec![0x4E00 + i as u16]).collect();
        expanded.english_run_utf16_len = 1;
        expanded.active_span_utf16_len = 1;
        assert!(proto::out_ok(&expanded));
        server.write_all(&proto::encode_server(2, &ServerMsg::Out(expanded)).unwrap(), soon()).expect("out written");
        let Ok((o, keep)) = super::call(&mut l, 7, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, true, &[]) else { panic!("key call") };
        assert!(keep);
        assert!(proto::out_ok(&o));
        assert!(o.candidate_vertical == 1 && o.candidate_columns == 0);
        assert!(o.candidates.len() == 9 && o.candidate_selected == 8);
        assert!(!o.pred_pending && o.english_run_utf16_start == 0 && o.english_run_utf16_len == 0);
        assert!(o.active_span_utf16_start == 0 && o.active_span_utf16_len == 0);

        // T_CONFIG refresh also sanitizes under version_mismatch == true.
        let raw_cfg_v2 = ClientConfig {
            config_gen: 8,
            key_scheme: 0,
            layout: 1,
            candidate_vertical: false,
            prediction: true,
            english: true,
            shift_toggle: true,
            browser_first_syllable: true,
            abbreviation: true,
            cjk_spacing: true,
            ..ClientConfig::default()
        };
        server.write_all(&proto::encode_server(3, &ServerMsg::Config(raw_cfg_v2)).unwrap(), soon()).expect("config written");
        assert!(super::get_config_on(&mut l));
        assert!(l.config.candidate_vertical && !l.config.prediction && !l.config.english);
        assert!(!l.config.shift_toggle && !l.config.browser_first_syllable && !l.config.abbreviation && !l.config.cjk_spacing);
        assert!(l.config.key_scheme == 0 && l.config.layout == 1 && l.config.config_gen == 8);

        // PollResult::Snapshot with passive prediction row sanitizes and remains snapshot_ok.
        let mut snap_out = composition("你", true);
        snap_out.config_gen = 8;
        snap_out.pred_pending = true;
        snap_out.candidate_selected = -1;
        snap_out.candidate_vertical = 2;
        snap_out.candidate_columns = 0;
        snap_out.candidate_first = 0;
        snap_out.candidate_total = 3;
        snap_out.candidates = (0..3).map(|i| vec![0x4E00 + i as u16]).collect();
        snap_out.english_run_utf16_len = 1;
        snap_out.active_span_utf16_len = 1;
        assert!(proto::snapshot_ok(&snap_out));
        server
            .write_all(
                &proto::encode_server(
                    4,
                    &ServerMsg::Polled(proto::Polled {
                        config_gen: 8,
                        pending: true,
                        pred_pending: true,
                        what: PollResult::Snapshot { snap: 1, out: snap_out },
                    }),
                )
                .unwrap(),
                soon(),
            )
            .expect("snapshot written");
        match super::poll_on(&mut l, 7, 0) {
            Asked::Snapshot { snap: 1, out, pending: true, pred_pending: false } => {
                assert!(proto::snapshot_ok(&out));
                assert!(out.candidates.is_empty() && out.candidate_selected == -1);
                assert!(out.candidate_first == 0 && out.candidate_total == 0);
                assert!(out.candidate_vertical == 0 && out.candidate_columns == 0);
                assert!(!out.pred_pending && out.english_run_utf16_start == 0 && out.english_run_utf16_len == 0);
                assert!(out.active_span_utf16_start == 0 && out.active_span_utf16_len == 0);
            }
            _ => panic!("expected sanitized Snapshot"),
        }

        // Under version_mismatch, poll_on clamps pred_pending to false on Idle and collapses
        // prediction-only Running (pending == false) to Idle, while keeping key Running alive.
        for (seq, pending, what) in [
            (5, false, PollResult::Idle),
            (6, false, PollResult::Running),
            (7, true, PollResult::Running),
        ] {
            server
                .write_all(
                    &proto::encode_server(
                        seq,
                        &ServerMsg::Polled(proto::Polled {
                            config_gen: 8,
                            pending,
                            pred_pending: true,
                            what,
                        }),
                    )
                    .unwrap(),
                    soon(),
                )
                .expect("polled written");
        }
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::Idle { pending: false, pred_pending: false }));
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::Idle { pending: false, pred_pending: false }));
        assert!(matches!(super::poll_on(&mut l, 7, 0), Asked::Running));
    }

    /// WIN-W2 §3.1: `client::pick` sends `T_PICK` over the live pipe without reconnecting/retrying on failure.
    #[test]
    fn pick_sends_t_pick_and_does_not_retry_on_failure() {
        use super::{proto, ClientMsg, Reply, ServerMsg};
        struct ClearLink;
        impl Drop for ClearLink {
            fn drop(&mut self) {
                super::LINK.with(|cell| *cell.borrow_mut() = None);
            }
        }
        let _clear = ClearLink;

        let (server, client) = pair("pick");
        let l = link(client);
        super::LINK.with(|cell| *cell.borrow_mut() = Some(l));

        let reply_out = composition("你", false);
        server.write_all(&proto::encode_server(1, &ServerMsg::Out(reply_out)).unwrap(), soon()).expect("out written");
        match super::pick(7, 2) {
            Reply::Out(o) => assert!(o.ran && o.preedit == "你".encode_utf16().collect::<Vec<u16>>()),
            _ => panic!("pick did not return Out"),
        }
        let req_frame = server.read_frame(soon()).expect("server reads T_PICK request");
        assert!(matches!(proto::decode_client(&req_frame), Some((1, ClientMsg::Pick { ctx: 7, index: 2 }))));

        // Broken pipe: `client::pick` returns `Pass`, drops the dead link, and NEVER retries/reconnects.
        drop(server);
        assert!(matches!(super::pick(7, 0), Reply::Pass));
        assert!(super::LINK.with(|cell| cell.borrow().is_none()), "failed pick clears LINK without retrying");
    }

    #[test]
    fn menu_action_updates_config_and_zero_byte_timeout_preserves_link() {
        use shanjie_win_proto::{self as proto, ClientConfig, ClientMsg, MenuAction, ServerMsg};
        let (server, client) = pair("menu-action");
        let soon = || Some(Instant::now() + Duration::from_secs(5));
        let mut l = link(client);

        // 1. Normal reply updates `l.config` and keeps the link.
        let updated = ClientConfig {
            config_gen: 12,
            prediction: false,
            rerank: false,
            app_chat_state: proto::APP_CHAT_CHAT,
            ..ClientConfig::default()
        };
        server
            .write_all(&proto::encode_server(1, &ServerMsg::Config(updated)).unwrap(), soon())
            .expect("config reply written");
        let (ok, keep) = super::menu_action_on(&mut l, MenuAction::TogglePrediction);
        assert!(ok.is_some() && keep, "normal Config reply succeeds and keeps link");
        assert_eq!(l.config.config_gen, 12);
        assert!(!l.config.prediction && !l.config.rerank);
        assert_eq!(l.config.app_chat_state, proto::APP_CHAT_CHAT);

        let req_frame = server.read_frame(soon()).expect("server reads T_MENU_ACTION request");
        assert!(matches!(
            proto::decode_client(&req_frame),
            Some((1, ClientMsg::MenuAction { action })) if action == MenuAction::TogglePrediction as u8
        ));

        // 2. 0-byte timeout (server does not answer within 40 ms): returns (None, true) and does NOT trip TIMEOUTS breaker.
        let before_timeouts = super::TIMEOUTS.load(std::sync::atomic::Ordering::Relaxed);
        let (ok2, keep2) = super::menu_action_on(&mut l, MenuAction::OpenSettings);
        assert!(ok2.is_none() && keep2, "0-byte 40ms timeout must preserve link");
        assert_eq!(
            super::TIMEOUTS.load(std::sync::atomic::Ordering::Relaxed),
            before_timeouts,
            "menu_action timeout must never increment key-path TIMEOUTS breaker"
        );
    }

    #[test]
    fn busy_retries_on_same_live_pipe_and_preserves_composition() {
        use super::{proto, ClientMsg, Key, ServerMsg};
        let (server, client) = pair("busyok");
        let mut l = link(client);
        let left_ctx: Vec<u16> = "前文".encode_utf16().collect();
        // Simulate two transient `ServerMsg::Busy` replies (e.g. concurrent Poll/GetConfig holding SHARED),
        // followed by the real `Out` on seq 3 over the exact same live pipe.
        server.write_all(&proto::encode_server(1, &ServerMsg::Busy).unwrap(), soon()).expect("busy1");
        server.write_all(&proto::encode_server(2, &ServerMsg::Busy).unwrap(), soon()).expect("busy2");
        server.write_all(&proto::encode_server(3, &ServerMsg::Out(composition("ㄊㄚ", true))).unwrap(), soon()).expect("out3");
        match super::call(&mut l, 7, Key { kind: 1, ch: '8' as u32, modifiers: 0 }, true, &left_ctx) {
            Ok((o, true)) => {
                assert_eq!(o.preedit, "ㄊㄚ".encode_utf16().collect::<Vec<u16>>());
                assert_eq!(l.seq, 3, "retried on the same live pipe without tearing it down");
            }
            _ => panic!("expected retry after transient Busy to succeed"),
        }
        // Verify all three client attempts carried identical Key + left_context payloads.
        for expected_seq in 1..=3u64 {
            let frame = server.read_frame(soon()).expect("server reads retried Key frame");
            match proto::decode_client(&frame) {
                Some((seq, ClientMsg::Key { ctx, key, allow_learning, left_context })) => {
                    assert_eq!(seq, expected_seq);
                    assert_eq!(ctx, 7);
                    assert_eq!(key.kind, 1);
                    assert_eq!(key.ch, '8' as u32);
                    assert!(allow_learning);
                    assert_eq!(left_context, left_ctx);
                }
                _ => panic!("unexpected decoded client frame on retry seq {expected_seq}"),
            }
        }
    }

    #[test]
    fn persistent_busy_exhausts_within_reply_deadline() {
        use super::{proto, Key, ServerMsg, Step};
        let (server, client) = pair("busyfail");
        let mut l = link(client);
        let before_timeouts = super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire);
        let responder = std::thread::spawn(move || {
            for seq in 1..=64u64 {
                if server.read_frame(soon()).is_err() {
                    break;
                }
                if server.write_all(&proto::encode_server(seq, &ServerMsg::Busy).unwrap(), soon()).is_err() {
                    break;
                }
            }
        });
        let t0 = Instant::now();
        let res = super::call(&mut l, 7, Key { kind: 1, ch: '8' as u32, modifiers: 0 }, true, &[]);
        let took = t0.elapsed();
        drop(l);
        let _ = responder.join();
        assert!(matches!(res, Err(Step::Answer(ServerMsg::Busy))), "persistent Busy must return Step::Answer(Busy)");
        assert!(took < Duration::from_millis(1000), "persistent Busy must stay bounded by REPLY deadline, took {took:?}");
        assert_eq!(
            super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire),
            before_timeouts,
            "persistent Busy must never increment TIMEOUTS circuit breaker"
        );
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use shanjie_win_proto as proto;

    fn sample_out() -> Out {
        Out {
            config_gen: 3,
            ran: true,
            core_error: false,
            took_over: false,
            handled: true,
            pending: false,
            pred_pending: true,
            commit: vec![],
            preedit: vec![0x4F60, 0x597D],
            cursor_utf16: 2,
            candidate_selected: 15,
            candidate_first: 0,
            candidate_total: 27,
            candidate_vertical: 0,
            candidate_columns: 3,
            english_run_utf16_start: 0,
            english_run_utf16_len: 2,
            active_span_utf16_start: 1,
            active_span_utf16_len: 1,
            candidates: (0..27).map(|i| vec![0x4E00 + i as u16]).collect(),
        }
    }

    #[test]
    fn sanitize_mismatched_out_clamps_grid_and_clears_new_fields() {
        // Horizontal 5x9 (vertical=0, columns=9) and vertical 3x9 (vertical=1, columns=3) across selections.
        for (vertical, columns) in [(0u8, 9u8), (1u8, 3u8), (2u8, 3u8)] {
            for sel in [0i32, 8, 9, 26] {
                let mut out = sample_out();
                out.candidate_vertical = vertical;
                out.candidate_columns = columns;
                out.candidate_selected = sel;
                sanitize_mismatched_out(&mut out);
                assert!(proto::out_ok(&out));
                assert_eq!(out.candidate_vertical, 1);
                assert_eq!(out.candidate_columns, 0);
                assert_eq!(out.candidates.len(), 9);
                assert_eq!(out.candidate_selected, sel.min(8));
                assert!(!out.pred_pending);
                assert_eq!(out.english_run_utf16_start, 0);
                assert_eq!(out.english_run_utf16_len, 0);
                assert_eq!(out.active_span_utf16_start, 0);
                assert_eq!(out.active_span_utf16_len, 0);
            }
        }

        // Empty candidates with selected = -1 and selected = 0 (malformed) both clear uniformly.
        for sel in [-1i32, 0] {
            let mut empty = sample_out();
            empty.candidates.clear();
            empty.candidate_selected = sel;
            empty.candidate_first = 3;
            empty.candidate_total = 10;
            empty.candidate_vertical = 1;
            empty.candidate_columns = 9;
            sanitize_mismatched_out(&mut empty);
            assert!(proto::out_ok(&empty));
            assert!(empty.candidates.is_empty());
            assert_eq!(empty.candidate_selected, -1);
            assert_eq!(empty.candidate_first, 0);
            assert_eq!(empty.candidate_total, 0);
            assert_eq!(empty.candidate_vertical, 0);
            assert_eq!(empty.candidate_columns, 0);
            assert!(!empty.pred_pending);
            assert_eq!(empty.english_run_utf16_start, 0);
            assert_eq!(empty.english_run_utf16_len, 0);
            assert_eq!(empty.active_span_utf16_start, 0);
            assert_eq!(empty.active_span_utf16_len, 0);
        }

        // Passive prediction row (candidate_vertical = 2, candidate_selected = -1, candidates.len() = 5)
        // clears all candidate fields uniformly and satisfies both out_ok and snapshot_ok.
        let mut pred = sample_out();
        pred.candidate_vertical = 2;
        pred.candidate_columns = 0;
        pred.candidate_selected = -1;
        pred.candidate_first = 0;
        pred.candidate_total = 5;
        pred.candidates = (0..5).map(|i| vec![0x4E00 + i as u16]).collect();
        assert!(proto::out_ok(&pred));
        assert!(proto::snapshot_ok(&pred));
        sanitize_mismatched_out(&mut pred);
        assert!(proto::out_ok(&pred));
        assert!(proto::snapshot_ok(&pred));
        assert!(pred.candidates.is_empty());
        assert_eq!(pred.candidate_selected, -1);
        assert_eq!(pred.candidate_first, 0);
        assert_eq!(pred.candidate_total, 0);
        assert_eq!(pred.candidate_vertical, 0);
        assert_eq!(pred.candidate_columns, 0);
        assert!(!pred.pred_pending);
        assert_eq!(pred.english_run_utf16_start, 0);
        assert_eq!(pred.english_run_utf16_len, 0);
        assert_eq!(pred.active_span_utf16_start, 0);
        assert_eq!(pred.active_span_utf16_len, 0);

        // Snapshot with empty candidates also remains snapshot_ok.
        let mut snap_empty = sample_out();
        snap_empty.candidates.clear();
        snap_empty.candidate_selected = -1;
        snap_empty.candidate_first = 0;
        snap_empty.candidate_total = 0;
        snap_empty.candidate_vertical = 0;
        snap_empty.candidate_columns = 0;
        assert!(proto::snapshot_ok(&snap_empty));
        sanitize_mismatched_out(&mut snap_empty);
        assert!(proto::snapshot_ok(&snap_empty));

        // Malformed/new-format edge cases: negative < -1, candidate_total < candidate_first + len,
        // candidate_first near u32::MAX, empty preedit with open candidates, nonzero span starts.
        let mut neg = sample_out();
        neg.candidate_selected = -2;
        sanitize_mismatched_out(&mut neg);
        assert!(proto::out_ok(&neg));
        assert!(neg.candidates.is_empty() && neg.candidate_selected == -1);

        let mut short_total = sample_out();
        short_total.candidates = (0..5).map(|i| vec![0x4E00 + i as u16]).collect();
        short_total.candidate_selected = 9;
        short_total.candidate_first = 10;
        short_total.candidate_total = 4;
        sanitize_mismatched_out(&mut short_total);
        assert!(proto::out_ok(&short_total));
        assert_eq!(short_total.candidate_selected, 4);
        assert_eq!(short_total.candidate_first, 10);
        assert_eq!(short_total.candidate_total, 15);

        let mut max_first = sample_out();
        max_first.candidate_first = u32::MAX;
        max_first.candidate_total = u32::MAX;
        sanitize_mismatched_out(&mut max_first);
        assert!(proto::out_ok(&max_first));
        assert_eq!(max_first.candidate_first, u32::MAX - 9);
        assert_eq!(max_first.candidate_total, u32::MAX);

        let mut empty_preedit = sample_out();
        empty_preedit.preedit.clear();
        empty_preedit.cursor_utf16 = 0;
        sanitize_mismatched_out(&mut empty_preedit);
        assert!(proto::out_ok(&empty_preedit));
        assert!(empty_preedit.candidates.is_empty() && empty_preedit.candidate_selected == -1);
    }

    #[test]
    fn sanitize_mismatched_config_clamps_ui_flags_and_preserves_composition_fields() {
        let cfg = ClientConfig {
            config_gen: 42,
            key_scheme: 0,
            layout: 1,
            candidate_vertical: false,
            prediction: true,
            english: true,
            shift_toggle: true,
            browser_first_syllable: true,
            abbreviation: true,
            cjk_spacing: true,
            loaded_packs_mask: 0x1F,
            app_chat_state: 2,
            update_avail: (1, 2, 3),
            ..ClientConfig::default()
        };
        let sanitized = sanitize_mismatched_config(cfg);
        assert!(sanitized.candidate_vertical);
        assert!(!sanitized.prediction);
        assert!(!sanitized.english);
        assert!(!sanitized.shift_toggle);
        assert!(!sanitized.browser_first_syllable);
        assert!(!sanitized.abbreviation);
        assert!(!sanitized.cjk_spacing);
        assert_eq!(sanitized.loaded_packs_mask, 0);
        assert_eq!(sanitized.app_chat_state, 0);
        assert_eq!(sanitized.update_avail, (0, 0, 0));
        assert_eq!(sanitized.key_scheme, 0);
        assert_eq!(sanitized.layout, 1);
        assert_eq!(sanitized.config_gen, 42);
    }

    #[test]
    fn token_may_menu_action_matches_s2_policy() {
        assert!(token_may_menu_action(false, false, 0x2000));
        assert!(token_may_menu_action(false, false, 0x3000));
        assert!(!token_may_menu_action(true, false, 0x2000));
        assert!(!token_may_menu_action(false, true, 0x2000));
        assert!(!token_may_menu_action(false, false, 0x1000));
    }

    #[test]
    fn apply_welcome_detects_mismatch_and_sanitizes_config() {
        let cfg = ClientConfig {
            config_gen: 9,
            key_scheme: 0,
            layout: 1,
            candidate_vertical: false,
            prediction: true,
            ..ClientConfig::default()
        };
        let (matched_cfg, matched_flag) = apply_welcome(proto::BUILD_HASH, cfg);
        assert!(!matched_flag);
        assert!(matched_cfg == cfg);

        let (mismatched_cfg, mismatch_flag) = apply_welcome(proto::BUILD_HASH ^ 1, cfg);
        assert!(mismatch_flag);
        assert!(mismatched_cfg.candidate_vertical);
        assert!(!mismatched_cfg.prediction);
        assert_eq!(mismatched_cfg.key_scheme, 0);
        assert_eq!(mismatched_cfg.layout, 1);
        assert_eq!(mismatched_cfg.config_gen, 9);
    }

    #[test]
    fn busy_retry_delay_backs_off_and_stops_within_budget() {
        use std::time::Duration;
        assert_eq!(busy_retry_delay(0, Duration::from_millis(200)), Some(Duration::from_millis(5)));
        assert_eq!(busy_retry_delay(1, Duration::from_millis(190)), Some(Duration::from_millis(10)));
        assert_eq!(busy_retry_delay(2, Duration::from_millis(175)), Some(Duration::from_millis(15)));
        assert_eq!(busy_retry_delay(3, Duration::from_millis(155)), Some(Duration::from_millis(20)));
        assert_eq!(busy_retry_delay(4, Duration::from_millis(130)), Some(Duration::from_millis(25)));
        assert_eq!(busy_retry_delay(99, Duration::from_millis(100)), Some(Duration::from_millis(25)));
        // Exact threshold: step + BUSY_MIN_REMAIN_MS (25) + BUSY_TIMER_SLACK_MS (16) = step + 41 ms.
        assert_eq!(busy_retry_delay(0, Duration::from_millis(46)), Some(Duration::from_millis(5)));
        assert_eq!(busy_retry_delay(0, Duration::from_millis(45)), None);
        assert_eq!(busy_retry_delay(4, Duration::from_millis(66)), Some(Duration::from_millis(25)));
        assert_eq!(busy_retry_delay(4, Duration::from_millis(65)), None);
        assert_eq!(busy_retry_delay(0, Duration::from_millis(0)), None);
        // Post-sleep round-trip budget guard rejects overslept wakes below BUSY_MIN_REMAIN_MS (25 ms).
        assert!(has_retry_roundtrip_budget(Duration::from_millis(25)));
        assert!(!has_retry_roundtrip_budget(Duration::from_millis(24)));
        assert!(!has_retry_roundtrip_budget(Duration::from_millis(0)));
    }
}
