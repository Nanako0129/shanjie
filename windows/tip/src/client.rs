//! The thin client (docs/spec/windows-tip.md §5.2, §5.4, §5.5 item 1 and §5.6): the text service no longer holds an
//! engine; each key goes to the resident host over a named pipe and back, synchronously, inside the key's edit session.
//!
//! - One connection per UI thread (one TIP instance per thread), opened by the first key, never in `ActivateEx`. A thread timer closes
//!   it after 60 s idle with no composition; it is also closed on `Deactivate`, after any failure, and after any answer other than `Out`
//!   (except transient `Busy`, which retries on the same live pipe within the single 500 ms `REPLY` deadline).
//! - Before anything is sent the host is checked (§5.5 item 1): the pipe's owner SID and session (handle only), then, outside an
//!   AppContainer, the server process's token and image path. A failure passes the key through.
//! - Every exchange has a 500 ms deadline; a wait that runs out is cancelled and its cancellation awaited (`pipeio`). Two timeouts in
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
use crate::poll::Asked;
use crate::poll::{Late, Seq, PENDING_KEY_WINDOW_MS, POLL_MS};
use crate::timing::{self, pending_key_ev};
#[cfg(windows)]
use crate::timing::pass;
#[cfg(windows)]
use crate::token::{self, Facts};
use shanjie_win_proto::{self as proto, ClientConfig, ClientMsg, Key, Out, ServerMsg};
#[cfg(windows)]
use shanjie_win_proto::PollResult;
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
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;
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
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, NORMAL_PRIORITY_CLASS, PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

/// Clamps UI feature flags to safe single-column defaults when `Welcome.build_hash != proto::BUILD_HASH`,
/// preserving `key_scheme`, `layout`, and `config_gen` so basic composition continues cleanly.
pub(crate) fn sanitize_mismatched_config(mut cfg: ClientConfig) -> ClientConfig {
    cfg.candidate_vertical = true;
    cfg.prediction = false;
    cfg.english = false;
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

/// §5.4's 500 ms deadline. The in-DLL engine measured a per-key p95 of 5.5 ms and a maximum of 12.5 ms (§3.13); 500 ms is far above both.
pub const REPLY_MS: u64 = 500;
/// 5,000 ms maximum recovery window for an in-flight key (composing or idle first key) whose first 500 ms wait timed out with 0 bytes read.
pub const PENDING_KEY_TIMEOUT_MS: u64 = PENDING_KEY_WINDOW_MS;
pub const ERR_TIMEOUT_CODE: u32 = 1460;
pub const ERR_BAD_DATA_CODE: u32 = 13;
#[allow(dead_code)]
pub const ERR_BROKEN_PIPE_CODE: u32 = 109;

#[cfg(windows)]
const _: () = {
    assert!(ERR_TIMEOUT_CODE == ERR_TIMEOUT);
    assert!(ERR_BAD_DATA_CODE == ERR_BAD_DATA);
    assert!(ERR_BROKEN_PIPE_CODE == windows::Win32::Foundation::ERROR_BROKEN_PIPE.0);
};

#[cfg(windows)]
pub(crate) const REPLY: Duration = Duration::from_millis(REPLY_MS);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingKey {
    pub seq: u64,
    pub deadline_ms: u64,
    pub started_us: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeekPending {
    None,
    Waiting,
    Ready,
    Expired,
    Broken,
}

#[derive(Clone, PartialEq)]
pub enum ReapResult {
    NoPending,
    StillPending,
    Out(Out),
    Failed {
        #[cfg_attr(not(test), allow(dead_code))]
        timed_out_5s: bool,
    },
}

#[derive(Clone, PartialEq)]
pub enum Reply {
    /// The host's answer (checked: seq, caret, the candidate window's fields, no control characters; `proto::out_ok`).
    Out(Out),
    /// Key timed out with 0 bytes read; connection stays open in `PendingKey` recovery mode.
    Pending,
    /// No answer to use: pass the key through (or, with a composition open, end it; §5.6). The connection is closed.
    Pass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeekFrameStatus {
    Waiting,
    Ready(#[cfg_attr(not(test), allow(dead_code))] usize),
    Broken,
}

/// Classifies a non-blocking 4-byte `PeekNamedPipe` read against `proto::frame_len` so half-frames never block the UI thread.
pub fn classify_peek_bytes(bytes_read: usize, total_avail: usize, hdr4: [u8; 4]) -> PeekFrameStatus {
    if bytes_read < 4 {
        return PeekFrameStatus::Waiting;
    }
    match proto::frame_len(hdr4) {
        None => PeekFrameStatus::Broken,
        Some(want) => {
            if total_avail < want {
                PeekFrameStatus::Waiting
            } else {
                PeekFrameStatus::Ready(want)
            }
        }
    }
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

/// Portable per-connection protocol state shared between the Win32 `Link` and cross-platform state-machine tests.
pub(crate) struct ConnState {
    pub(crate) seq: u64,
    /// The last answer had a composition (non-empty preedit); idle close also waits for `PendingKey` to finish.
    pub(crate) composing: bool,
    /// The host's latest `ClientConfig` snapshot (from `Welcome` or `T_CONFIG`; WIN-W1 §1.2, W1-05).
    pub(crate) config: ClientConfig,
    /// The polls, config refreshes, and focus-abandoned `PendingKey` answers of this connection whose answers are still to come; gone with the connection.
    pub(crate) late: Late,
    /// True when `Welcome.build_hash != proto::BUILD_HASH` (old DLL talking to upgraded host, or vice versa).
    pub(crate) version_mismatch: bool,
    /// In-flight key awaiting late `Out(seq)` after a 0-byte `ERR_TIMEOUT`.
    pub(crate) pending_key: Option<PendingKey>,
}

impl ConnState {
    pub(crate) fn new() -> Self {
        Self {
            seq: 0,
            composing: false,
            config: ClientConfig::default(),
            late: Late::default(),
            version_mismatch: false,
            pending_key: None,
        }
    }

    /// True iff no composition is open AND no `PendingKey` is in flight, so the 60 s idle timer may close the pipe.
    pub(crate) fn may_idle_close(&self) -> bool {
        !self.composing && self.pending_key.is_none()
    }
}

pub(crate) trait ClientPort {
    fn now_ms(&self) -> u64;
    fn now_us(&self) -> u64;
    fn write_frame(&mut self, frame: &[u8], deadline_ms: u64) -> Result<(), u32>;
    fn read_frame_counted(&mut self, deadline_ms: u64) -> Result<Vec<u8>, (u32, usize)>;
    fn peek_pipe(&mut self) -> Result<PeekFrameStatus, u32>;
    fn sleep_ms(&mut self, ms: u64);
    fn mark_active(&mut self);
    fn record_timing(&mut self, event: u32, a: u64, b: u64);
    fn diag_value(&mut self, event: u32, value: u64);
    fn on_timeouts_reset(&mut self);
    fn on_failed(&mut self, code: u32);
    fn on_refused(&mut self, m: &ServerMsg);
    fn on_config_updated(&mut self, cfg: ClientConfig);
}

#[cfg(windows)]
struct Link {
    pipe: Pipe,
    core: ConnState,
    last: Instant,
    /// The thread timer of the idle check (0: none).
    timer: usize,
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
struct WinPort<'a> {
    pipe: &'a Pipe,
    last: &'a mut Instant,
}

#[cfg(windows)]
impl WinPort<'_> {
    fn deadline_from_ms(&self, deadline_ms: u64) -> Instant {
        let rem = deadline_ms.saturating_sub(now_ms());
        Instant::now() + Duration::from_millis(rem)
    }
}

#[cfg(windows)]
impl ClientPort for WinPort<'_> {
    fn now_ms(&self) -> u64 {
        now_ms()
    }
    fn now_us(&self) -> u64 {
        timing::now_us()
    }
    fn write_frame(&mut self, frame: &[u8], deadline_ms: u64) -> Result<(), u32> {
        self.pipe.write_all(frame, Some(self.deadline_from_ms(deadline_ms)))
    }
    fn read_frame_counted(&mut self, deadline_ms: u64) -> Result<Vec<u8>, (u32, usize)> {
        self.pipe.read_frame_counted(Some(self.deadline_from_ms(deadline_ms)))
    }
    fn peek_pipe(&mut self) -> Result<PeekFrameStatus, u32> {
        let mut hdr4 = [0u8; 4];
        let mut bytes_read = 0u32;
        let mut total_avail = 0u32;
        // SAFETY: `self.pipe.handle()` is owned by `Link`; pointers and 4-byte buffer are valid for this call.
        unsafe {
            PeekNamedPipe(
                self.pipe.handle(),
                Some(hdr4.as_mut_ptr().cast()),
                4,
                Some(&mut bytes_read),
                Some(&mut total_avail),
                None,
            )
        }
        .map_err(|e| pipeio::win32(&e))?;
        Ok(classify_peek_bytes(bytes_read as usize, total_avail as usize, hdr4))
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn mark_active(&mut self) {
        *self.last = Instant::now();
    }
    fn record_timing(&mut self, event: u32, a: u64, b: u64) {
        timing::record(event, a, b);
    }
    fn diag_value(&mut self, event: u32, value: u64) {
        timing::diag_value(event, value);
    }
    fn on_timeouts_reset(&mut self) {
        TIMEOUTS.store(0, Ordering::Release);
    }
    fn on_failed(&mut self, code: u32) {
        failed(code);
    }
    fn on_refused(&mut self, m: &ServerMsg) {
        refused(m);
    }
    fn on_config_updated(&mut self, cfg: ClientConfig) {
        cache_last_config(cfg);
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

impl ConnState {
    fn send(&mut self, port: &mut impl ClientPort, m: &ClientMsg, deadline_ms: u64) -> Result<u64, u32> {
        self.seq += 1;
        let mut f = proto::encode_client(self.seq, m).ok_or(ERR_BAD_DATA_CODE)?;
        let res = port.write_frame(&f, deadline_ms);
        f.fill(0);
        std::hint::black_box(&f);
        res?;
        Ok(self.seq)
    }

    /// The answer to the message `seq`. The late answer of a poll that timed out is dropped in front of it (`Late`); any other seq, a type this direction does
    /// not have (`T_PUSHED` among them) and an `Out` that fails the client's checks are malformed. A failure also says how many bytes of the message it
    /// stopped in had been read: 0 means the stream still stands at a message boundary.
    fn answer_counted(&mut self, port: &mut impl ClientPort, seq: u64, deadline_ms: u64) -> Result<ServerMsg, (u32, usize)> {
        loop {
            let f = port.read_frame_counted(deadline_ms)?;
            let bad = (ERR_BAD_DATA_CODE, f.len());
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

    fn get_config_on(&mut self, port: &mut impl ClientPort) -> bool {
        let deadline_ms = port.now_ms().saturating_add(POLL_MS);
        let seq = match self.send(port, &ClientMsg::GetConfig, deadline_ms) {
            Ok(seq) => seq,
            Err(e) => {
                port.diag_value(timing::EV_IO_FAILED, u64::from(e));
                return false;
            }
        };
        match self.answer_counted(port, seq, deadline_ms) {
            Ok(ServerMsg::Config(cfg)) => {
                let sanitized = if self.version_mismatch { sanitize_mismatched_config(cfg) } else { cfg };
                self.config = sanitized;
                port.on_config_updated(sanitized);
                port.mark_active();
                true
            }
            Ok(m) => {
                port.on_refused(&m);
                false
            }
            Err((code, read)) => {
                port.diag_value(timing::EV_IO_FAILED, u64::from(code));
                code == ERR_TIMEOUT_CODE && self.late.timed_out(seq, read)
            }
        }
    }

    fn finish_out(&mut self, port: &mut impl ClientPort, mut o: Out, t0: u64, pending_ev: Option<u64>) -> (Out, bool) {
        let now_us = port.now_us();
        port.record_timing(timing::EV_WAIT, t0, now_us);
        if let Some(ev) = pending_ev {
            let elapsed_ms = now_us.saturating_sub(t0) / 1000;
            port.record_timing(timing::EV_PENDING_KEY, ev, elapsed_ms);
        }
        port.on_timeouts_reset();
        port.mark_active();
        if self.version_mismatch {
            sanitize_mismatched_out(&mut o);
        }
        self.composing = !o.preedit.is_empty();
        let keep = if o.config_gen != self.config.config_gen { self.get_config_on(port) } else { true };
        (o, keep)
    }

    fn call_msg(&mut self, port: &mut impl ClientPort, m: ClientMsg) -> Result<(Out, bool), Step> {
        let m = ZeroClientMsg(m);
        let deadline_ms = port.now_ms().saturating_add(REPLY_MS);
        let t0 = port.now_us();
        let mut attempt: u32 = 0;
        loop {
            let seq = self.send(port, &m.0, deadline_ms).map_err(Step::Write)?;
            match self.answer_counted(port, seq, deadline_ms) {
                Ok(ServerMsg::Out(o)) => return Ok(self.finish_out(port, o, t0, None)),
                Ok(ServerMsg::Busy) => {
                    let remaining = Duration::from_millis(deadline_ms.saturating_sub(port.now_ms()));
                    if let Some(wait) = busy_retry_delay(attempt, remaining) {
                        port.sleep_ms(wait.as_millis() as u64);
                        let after_sleep = Duration::from_millis(deadline_ms.saturating_sub(port.now_ms()));
                        if has_retry_roundtrip_budget(after_sleep) {
                            attempt = attempt.saturating_add(1);
                            continue;
                        }
                    }
                    return Err(Step::Answer(ServerMsg::Busy));
                }
                Ok(other) => return Err(Step::Answer(other)),
                Err((code, read)) => return Err(Step::Read { code, read, seq, started_us: t0 }),
            }
        }
    }
}

/// How a key exchange ended without an `Out`.
pub(crate) enum Step {
    /// The host did not get the key (§5.4: reconnect once, send once more).
    Write(u32),
    /// Sent; the answer failed or was malformed: never sent again (the host may have acted on it).
    Read { code: u32, read: usize, seq: u64, started_us: u64 },
    Answer(ServerMsg),
}

#[cfg(windows)]
impl Link {
    fn send(&mut self, m: &ClientMsg, deadline: Instant) -> Result<u64, u32> {
        let deadline_ms = now_ms().saturating_add(deadline.saturating_duration_since(Instant::now()).as_millis() as u64);
        let mut port = WinPort { pipe: &self.pipe, last: &mut self.last };
        self.core.send(&mut port, m, deadline_ms)
    }

    fn answer(&mut self, seq: u64, deadline: Instant) -> Result<ServerMsg, u32> {
        let deadline_ms = now_ms().saturating_add(deadline.saturating_duration_since(Instant::now()).as_millis() as u64);
        let mut port = WinPort { pipe: &self.pipe, last: &mut self.last };
        self.core.answer_counted(&mut port, seq, deadline_ms).map_err(|(code, _)| code)
    }
}

/// Sends `T_GET_CONFIG` on `link` with a 40 ms deadline (`POLL_MS`). Never trips the key circuit breaker.
/// Returns `true` if the connection remains usable (updated or timed out cleanly before any byte arrived),
/// or `false` if the stream was cut / malformed / broken and the connection must close.
#[cfg(windows)]
fn get_config_on(link: &mut Link) -> bool {
    let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
    link.core.get_config_on(&mut port)
}

/// Sends `T_MENU_ACTION` on `link` with a 40 ms deadline (`POLL_MS`), following `get_config_on` semantics:
/// 0-byte timeout keeps the connection and never trips the key circuit breaker; partial-frame timeout or
/// malformed answer closes the connection; `ServerMsg::Config` updates `link.config` and `LAST_CONFIG` (WIN-W12 §1.3).
#[cfg(windows)]
fn menu_action_on(link: &mut Link, action: proto::MenuAction) -> (Option<ClientConfig>, bool) {
    let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
    menu_action_conn(&mut link.core, &mut port, action)
}

pub(crate) fn menu_action_conn(core: &mut ConnState, port: &mut impl ClientPort, action: proto::MenuAction) -> (Option<ClientConfig>, bool) {
    if core.pending_key.is_some() {
        return (None, true);
    }
    let deadline_ms = port.now_ms().saturating_add(POLL_MS);
    let seq = match core.send(port, &ClientMsg::MenuAction { action: action as u8 }, deadline_ms) {
        Ok(seq) => seq,
        Err(e) => {
            port.diag_value(timing::EV_IO_FAILED, u64::from(e));
            return (None, false);
        }
    };
    match core.answer_counted(port, seq, deadline_ms) {
        Ok(ServerMsg::Config(cfg)) => {
            let effective = if core.version_mismatch { sanitize_mismatched_config(cfg) } else { cfg };
            core.config = effective;
            port.on_config_updated(effective);
            port.mark_active();
            (Some(effective), true)
        }
        Ok(m) => {
            port.on_refused(&m);
            (None, false)
        }
        Err((code, read)) => {
            port.diag_value(timing::EV_IO_FAILED, u64::from(code));
            let keep = code == ERR_TIMEOUT_CODE && core.late.timed_out(seq, read);
            (None, keep)
        }
    }
}

/// Sends a closed-enum taskbar menu action (`T_MENU_ACTION`) to the host and returns the refreshed `ClientConfig`.
/// Caller MUST hold zero `TextService` / `LangBarButton` `RefCell` borrows (WIN-W12 §1.3, S2, S8).
#[cfg(windows)]
pub fn menu_action(action: proto::MenuAction) -> Option<ClientConfig> {
    if blocked() || !may_menu_action() || has_pending_key() {
        return None;
    }
    if !ready() {
        return None;
    }
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return None };
        let link = slot.as_mut()?;
        if link.core.pending_key.is_some() {
            return None;
        }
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
/// the single 500 ms `REPLY` deadline so transient contention never aborts an open composition or drops a keystroke.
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
struct ZeroClientMsg(ClientMsg);

impl Drop for ZeroClientMsg {
    fn drop(&mut self) {
        if let ClientMsg::Key { ref mut left_context, .. } = self.0 {
            left_context.fill(0);
            std::hint::black_box(left_context);
        }
    }
}

pub(crate) fn peek_pending_key_conn(core: &ConnState, port: &mut impl ClientPort) -> PeekPending {
    let Some(pk) = core.pending_key else {
        return PeekPending::None;
    };
    match port.peek_pipe() {
        Err(_) | Ok(PeekFrameStatus::Broken) => PeekPending::Broken,
        Ok(PeekFrameStatus::Ready(_)) => PeekPending::Ready,
        Ok(PeekFrameStatus::Waiting) => {
            if port.now_ms() >= pk.deadline_ms {
                PeekPending::Expired
            } else {
                PeekPending::Waiting
            }
        }
    }
}

pub(crate) fn reap_pending_key_conn(core: &mut ConnState, port: &mut impl ClientPort, wait_up_to_ms: Option<u64>) -> (ReapResult, bool) {
    let Some(pk) = core.pending_key else {
        return (ReapResult::NoPending, false);
    };
    let now_ms = port.now_ms();
    let elapsed_ms = port.now_us().saturating_sub(pk.started_us) / 1000;

    let Some(max_wait_ms) = wait_up_to_ms else {
        // Non-blocking timer / click reap: inspect with 4-byte PeekNamedPipe first.
        match port.peek_pipe() {
            Err(code) => {
                core.pending_key = None;
                port.on_failed(code);
                port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::BROKEN_OR_BAD, u64::from(code));
                return (ReapResult::Failed { timed_out_5s: false }, true);
            }
            Ok(PeekFrameStatus::Broken) => {
                core.pending_key = None;
                port.on_failed(ERR_BAD_DATA_CODE);
                port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::BROKEN_OR_BAD, u64::from(ERR_BAD_DATA_CODE));
                return (ReapResult::Failed { timed_out_5s: false }, true);
            }
            Ok(PeekFrameStatus::Waiting) => {
                if now_ms >= pk.deadline_ms {
                    core.pending_key = None;
                    port.on_failed(ERR_TIMEOUT_CODE);
                    port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::TIMEOUT_5S, elapsed_ms);
                    return (ReapResult::Failed { timed_out_5s: true }, true);
                }
                return (ReapResult::StillPending, false);
            }
            Ok(PeekFrameStatus::Ready(_)) => {
                // Full frame ready (could be a prior `Seq::Late` ahead of `Out(N)`).
                let read_deadline = now_ms.saturating_add(50);
                return match core.answer_counted(port, pk.seq, read_deadline) {
                    Ok(ServerMsg::Out(o)) => {
                        core.pending_key = None;
                        let (out, keep) = core.finish_out(port, o, pk.started_us, Some(pending_key_ev::REAP_TIMER));
                        (ReapResult::Out(out), !keep)
                    }
                    Err((ERR_TIMEOUT_CODE, 0)) => {
                        let now2 = port.now_ms();
                        let elapsed2 = port.now_us().saturating_sub(pk.started_us) / 1000;
                        if now2 < pk.deadline_ms {
                            (ReapResult::StillPending, false)
                        } else {
                            core.pending_key = None;
                            port.on_failed(ERR_TIMEOUT_CODE);
                            port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::TIMEOUT_5S, elapsed2);
                            (ReapResult::Failed { timed_out_5s: true }, true)
                        }
                    }
                    Ok(other) => {
                        core.pending_key = None;
                        port.on_refused(&other);
                        port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::BROKEN_OR_BAD, u64::from(ERR_BAD_DATA_CODE));
                        (ReapResult::Failed { timed_out_5s: false }, true)
                    }
                    Err((code, _read)) => {
                        core.pending_key = None;
                        port.on_failed(code);
                        port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::BROKEN_OR_BAD, u64::from(code));
                        (ReapResult::Failed { timed_out_5s: false }, true)
                    }
                };
            }
        }
    };

    // Blocking next-key K+1 reap (bounded by `min(max_wait_ms, remaining_until_5s)`).
    if now_ms >= pk.deadline_ms {
        core.pending_key = None;
        port.on_failed(ERR_TIMEOUT_CODE);
        port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::TIMEOUT_5S, elapsed_ms);
        return (ReapResult::Failed { timed_out_5s: true }, true);
    }
    let remaining_ms = pk.deadline_ms.saturating_sub(now_ms);
    let budget_ms = max_wait_ms.min(remaining_ms);
    match core.answer_counted(port, pk.seq, now_ms.saturating_add(budget_ms)) {
        Ok(ServerMsg::Out(o)) => {
            core.pending_key = None;
            let (out, keep) = core.finish_out(port, o, pk.started_us, Some(pending_key_ev::REAP_NEXT_KEY));
            (ReapResult::Out(out), !keep)
        }
        Err((ERR_TIMEOUT_CODE, 0)) => {
            let now2 = port.now_ms();
            let elapsed2 = port.now_us().saturating_sub(pk.started_us) / 1000;
            if now2 >= pk.deadline_ms {
                core.pending_key = None;
                port.on_failed(ERR_TIMEOUT_CODE);
                port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::TIMEOUT_5S, elapsed2);
                (ReapResult::Failed { timed_out_5s: true }, true)
            } else {
                port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::STILL_PENDING_EAT, elapsed2);
                (ReapResult::StillPending, false)
            }
        }
        Ok(other) => {
            core.pending_key = None;
            port.on_refused(&other);
            port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::BROKEN_OR_BAD, u64::from(ERR_BAD_DATA_CODE));
            (ReapResult::Failed { timed_out_5s: false }, true)
        }
        Err((code, _read)) => {
            core.pending_key = None;
            port.on_failed(code);
            port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::BROKEN_OR_BAD, u64::from(code));
            (ReapResult::Failed { timed_out_5s: false }, true)
        }
    }
}

pub(crate) fn escape_pending_key_conn(core: &mut ConnState, port: &mut impl ClientPort) -> bool {
    if let Some(pk) = core.pending_key.take() {
        let elapsed_ms = port.now_us().saturating_sub(pk.started_us) / 1000;
        port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::ESC_ESCAPE, elapsed_ms);
        true
    } else {
        false
    }
}

pub(crate) fn transfer_pending_to_late_conn(core: &mut ConnState, port: &mut impl ClientPort) -> bool {
    if let Some(pk) = core.pending_key.take() {
        let ok = core.late.timed_out(pk.seq, 0);
        let elapsed_ms = port.now_us().saturating_sub(pk.started_us) / 1000;
        port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::FOCUS_LATE, elapsed_ms);
        !ok
    } else {
        false
    }
}

pub(crate) enum KeyAttempt {
    Done(Reply),
    RetryReconnect,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn key_attempt_conn(
    core: &mut ConnState,
    port: &mut impl ClientPort,
    ctx: u64,
    k: Key,
    composing: bool,
    allow_learning: bool,
    left_context: &[u16],
    again: bool,
) -> (KeyAttempt, bool) {
    let msg = ClientMsg::Key { ctx, key: k, allow_learning, left_context: left_context.to_vec() };
    match core.call_msg(port, msg) {
        Ok((o, keep)) => (KeyAttempt::Done(Reply::Out(o)), !keep),
        Err(Step::Write(e)) => {
            port.on_failed(e);
            let done = composing || again;
            (if done { KeyAttempt::Done(Reply::Pass) } else { KeyAttempt::RetryReconnect }, true)
        }
        Err(Step::Read { code, read, seq, started_us }) => {
            if code == ERR_TIMEOUT_CODE && read == 0 {
                core.composing = composing;
                core.pending_key = Some(PendingKey {
                    seq,
                    deadline_ms: port.now_ms().saturating_add(PENDING_KEY_TIMEOUT_MS),
                    started_us,
                });
                port.diag_value(timing::EV_IO_FAILED, u64::from(ERR_TIMEOUT_CODE));
                port.record_timing(timing::EV_PENDING_KEY, pending_key_ev::ENTER, if composing { 0 } else { 1 });
                (KeyAttempt::Done(Reply::Pending), false)
            } else {
                port.on_failed(code);
                (KeyAttempt::Done(Reply::Pass), true)
            }
        }
        Err(Step::Answer(m)) => {
            port.on_refused(&m);
            (KeyAttempt::Done(Reply::Pass), true)
        }
    }
}

#[cfg(windows)]
fn call_msg(link: &mut Link, m: ClientMsg) -> Result<(Out, bool), Step> {
    let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
    link.core.call_msg(&mut port, m)
}

#[cfg(windows)]
#[cfg_attr(not(test), allow(dead_code))]
fn call(link: &mut Link, ctx: u64, k: Key, allow_learning: bool, left_context: &[u16]) -> Result<(Out, bool), Step> {
    call_msg(link, ClientMsg::Key { ctx, key: k, allow_learning, left_context: left_context.to_vec() })
}

/// Mouse pick of candidate/prediction index `index` for `ctx` (WIN-W2 §1.3, WIN-W8 §1.3).
/// Never reconnects on pipe failure (an open composition's host state cannot survive a dropped pipe);
/// transient `ServerMsg::Busy` retries on the same live pipe inside the 500 ms `REPLY` deadline.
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
                    Step::Write(e) | Step::Read { code: e, .. } => failed(e),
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
                    Step::Write(e) | Step::Read { code: e, .. } => failed(e),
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
            let (attempt, close) = {
                let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
                key_attempt_conn(&mut link.core, &mut port, ctx, k, composing, effective_allow, &left_context.0, again)
            };
            if close {
                *slot = None;
            }
            match attempt {
                KeyAttempt::Done(reply) => return reply,
                KeyAttempt::RetryReconnect => continue,
            }
        }
        Reply::Pass
    })
    .unwrap_or(Reply::Pass)
}

/// Non-blocking check of an in-flight `PendingKey` via 4-byte `PeekNamedPipe`.
#[cfg(windows)]
pub fn peek_pending_key() -> PeekPending {
    LINK.try_with(|cell| {
        let Ok(slot) = cell.try_borrow() else { return PeekPending::None };
        let Some(link) = slot.as_ref() else { return PeekPending::None };
        let mut last_scratch = link.last;
        let mut port = WinPort { pipe: &link.pipe, last: &mut last_scratch };
        peek_pending_key_conn(&link.core, &mut port)
    })
    .unwrap_or(PeekPending::None)
}

/// Reaps an in-flight `PendingKey`: `wait_up_to = None` for non-blocking timer/click reap,
/// `Some(REPLY)` for synchronous next-key `K+1` reap.
#[cfg(windows)]
pub fn reap_pending_key(wait_up_to: Option<Duration>) -> ReapResult {
    let wait_ms = wait_up_to.map(|d| d.as_millis() as u64);
    LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return ReapResult::NoPending };
        let Some(link) = slot.as_mut() else { return ReapResult::NoPending };
        let (res, close) = {
            let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
            reap_pending_key_conn(&mut link.core, &mut port, wait_ms)
        };
        if close {
            *slot = None;
        }
        res
    })
    .unwrap_or(ReapResult::NoPending)
}

/// Zero-I/O local `Esc` escape while `PendingKey` is active: drops the pipe immediately without incrementing `TIMEOUTS`.
#[cfg(windows)]
pub fn escape_pending_key() {
    let _ = LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(link) = slot.as_mut() else { return };
        let close = {
            let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
            escape_pending_key_conn(&mut link.core, &mut port)
        };
        if close {
            *slot = None;
        }
    });
}

/// True iff this thread's live connection currently holds an active `PendingKey`.
#[cfg(windows)]
pub fn has_pending_key() -> bool {
    LINK.try_with(|cell| {
        cell.try_borrow().ok().is_some_and(|slot| slot.as_ref().is_some_and(|l| l.core.pending_key.is_some()))
    })
    .unwrap_or(false)
}

/// Transfers any active `PendingKey` sequence into `link.late` on focus change or release so `GetConfig` skips late `Out(N)`.
#[cfg(windows)]
pub fn transfer_pending_to_late() {
    let _ = LINK.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(link) = slot.as_mut() else { return };
        let close = {
            let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
            transfer_pending_to_late_conn(&mut link.core, &mut port)
        };
        if close {
            *slot = None;
        }
    });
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
                    Step::Write(e) | Step::Read { code: e, .. } => failed(e),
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
    let mut port = WinPort { pipe: &link.pipe, last: &mut link.last };
    let deadline_ms = port.now_ms().saturating_add(POLL_MS);
    // A poll's failures are noted (event 62) but never counted by the circuit breaker: that is for keys.
    let seq = match link.core.send(&mut port, &ClientMsg::Poll { ctx, snap: acked }, deadline_ms) {
        Ok(seq) => seq,
        Err(e) => {
            port.diag_value(timing::EV_IO_FAILED, u64::from(e));
            return Asked::Failed;
        }
    };
    match link.core.answer_counted(&mut port, seq, deadline_ms) {
        Ok(ServerMsg::Polled(p)) => {
            if p.config_gen != link.core.config.config_gen && !link.core.get_config_on(&mut port) {
                return Asked::Failed;
            }
            let pred_pending = !link.core.version_mismatch && p.pred_pending;
            match p.what {
                PollResult::Snapshot { snap, mut out } => {
                    if !proto::snapshot_ok(&out) {
                        return Asked::Failed;
                    }
                    if link.core.version_mismatch {
                        sanitize_mismatched_out(&mut out);
                    }
                    Asked::Snapshot { snap, out, pending: p.pending, pred_pending }
                }
                PollResult::Idle => Asked::Idle { pending: p.pending, pred_pending },
                PollResult::Running => {
                    if link.core.version_mismatch && !p.pending {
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
            port.diag_value(timing::EV_IO_FAILED, u64::from(code));
            if code == ERR_TIMEOUT && link.core.late.timed_out(seq, read) {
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
    LINK.try_with(|cell| cell.try_borrow().ok().and_then(|slot| slot.as_ref().map(|l| l.core.config.key_scheme))).ok().flatten()
}

/// The latest `ClientConfig` cached on this thread's live connection (for W2–W8 consumers).
#[cfg(windows)]
pub fn config() -> Option<ClientConfig> {
    LINK.try_with(|cell| cell.try_borrow().ok().and_then(|slot| slot.as_ref().map(|l| l.core.config))).ok().flatten()
}

/// The live connection's `ClientConfig` if connected, else the most recent sanitized `ClientConfig` observed on this thread
/// (preserves `cjk_spacing` across 60 s idle pipe closes without waking the host).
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
                link.core.composing = false;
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
/// connection and `ctx` still own its engine. Any active `PendingKey` seq is transferred to `Late` first so subsequent `GetConfig` skips it.
#[cfg(windows)]
pub fn release(ctx: u64) {
    transfer_pending_to_late();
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
                        if l.core.may_idle_close() && l.last.elapsed() >= IDLE {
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
            link.core.version_mismatch = mismatch;
            link.core.config = cfg;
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
    let mut link = Link { pipe, core: ConnState::new(), last: Instant::now(), timer: 0 };
    // SAFETY: plain queries.
    let (pid, tid) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    if !handshake(&mut link, pid, tid) {
        return None;
    }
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
                    let flags = CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | NORMAL_PRIORITY_CLASS;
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

    static TIMEOUTS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct ResetBreakerGuard;
    impl Drop for ResetBreakerGuard {
        fn drop(&mut self) {
            super::TIMEOUTS.store(0, std::sync::atomic::Ordering::Release);
            super::BREAKER_UNTIL.store(0, std::sync::atomic::Ordering::Release);
        }
    }

    fn link(pipe: Pipe) -> super::Link {
        let mut core = super::ConnState::new();
        core.composing = true;
        super::Link { pipe, core, last: Instant::now(), timer: 0 }
    }

    /// docs/spec/windows-tip.md §5.6: a poll whose answer has not begun to arrive in 40 ms keeps the connection and is not counted by the circuit breaker; its late answer is
    /// dropped in front of the next key's answer, whose composition is then the right one.
    #[test]
    fn a_poll_that_times_out_with_nothing_read_keeps_the_connection_and_its_late_answer_is_dropped() {
        use super::{proto, Asked, ClientMsg, Key, PollResult, ServerMsg};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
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
        assert!(matches!(link(client2).core.late.judge(1, 2), super::Seq::Bad), "the record of late answers does not outlive its connection");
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
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let (server, client) = pair("cfg");
        let mut l = link(client);
        assert!(l.core.config.config_gen == 0 && l.core.config.key_scheme == 1);
        // 1. Key answer (seq 1) announces config_gen=2, followed by Config (seq 2) switching key_scheme to 0.
        let mut out_v2 = composition("你", false);
        out_v2.config_gen = 2;
        let cfg_v2 = ClientConfig { config_gen: 2, key_scheme: 0, ..ClientConfig::default() };
        server.write_all(&proto::encode_server(1, &ServerMsg::Out(out_v2)).unwrap(), soon()).expect("out written");
        server.write_all(&proto::encode_server(2, &ServerMsg::Config(cfg_v2)).unwrap(), soon()).expect("cfg written");
        let Ok((o, keep)) = super::call(&mut l, 7, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, true, &[]) else { panic!("key call") };
        assert!(keep && o.config_gen == 2);
        assert!(l.core.config == cfg_v2 && l.core.config.key_scheme == 0, "ClientConfig updated on config_gen mismatch");

        // 2. Explicit get_config timeout with 0 bytes read keeps connection and leaves TIMEOUTS untouched.
        let before = super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire);
        assert!(super::get_config_on(&mut l), "0-byte timeout keeps link alive");
        assert!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire) == before, "circuit breaker not tripped by get_config");
    }

    #[test]
    fn handshake_with_mismatched_build_hash_marks_mismatch_and_sanitizes() {
        use super::{proto, Asked, ClientConfig, Key, PollResult, ServerMsg};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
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
        assert!(l.core.version_mismatch, "mismatched build_hash must mark version_mismatch");
        assert!(l.core.config.candidate_vertical && !l.core.config.prediction && !l.core.config.english);
        assert!(l.core.config.key_scheme == 0 && l.core.config.layout == 1 && l.core.config.config_gen == 7);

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
            browser_first_syllable: true,
            abbreviation: true,
            cjk_spacing: true,
            ..ClientConfig::default()
        };
        server.write_all(&proto::encode_server(3, &ServerMsg::Config(raw_cfg_v2)).unwrap(), soon()).expect("config written");
        assert!(super::get_config_on(&mut l));
        assert!(l.core.config.candidate_vertical && !l.core.config.prediction && !l.core.config.english);
        assert!(!l.core.config.browser_first_syllable && !l.core.config.abbreviation && !l.core.config.cjk_spacing);
        assert!(l.core.config.key_scheme == 0 && l.core.config.layout == 1 && l.core.config.config_gen == 8);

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
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let (server, client) = pair("menu-action");
        let soon = || Some(Instant::now() + Duration::from_secs(5));
        let mut l = link(client);

        // 1. Normal reply updates `l.core.config` and keeps the link.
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
        assert_eq!(l.core.config.config_gen, 12);
        assert!(!l.core.config.prediction && !l.core.config.rerank);
        assert_eq!(l.core.config.app_chat_state, proto::APP_CHAT_CHAT);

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
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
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
                assert_eq!(l.core.seq, 3, "retried on the same live pipe without tearing it down");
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
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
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

    struct ClearWinLink;
    impl Drop for ClearWinLink {
        fn drop(&mut self) {
            super::LINK.with(|cell| *cell.borrow_mut() = None);
        }
    }

    fn enter_pending_key_on_link(l: &mut super::Link, seq_ctx: u64, ch: char) -> super::Reply {
        let mut port = super::WinPort { pipe: &l.pipe, last: &mut l.last };
        let (attempt, close) = super::key_attempt_conn(
            &mut l.core,
            &mut port,
            seq_ctx,
            super::Key { kind: 1, ch: ch as u32, modifiers: 0 },
            true,
            true,
            &[],
            false,
        );
        assert!(!close, "composing 0-byte timeout must keep pipe open");
        match attempt {
            super::KeyAttempt::Done(r) => r,
            super::KeyAttempt::RetryReconnect => panic!("composing key never reconnects"),
        }
    }

    #[test]
    fn win_peek_named_pipe_partial_vs_full_frame() {
        use super::{proto, ClientPort, PeekFrameStatus, ServerMsg};
        let (server, client) = pair("win-peek");
        let mut l = link(client);
        let frame = proto::encode_server(1, &ServerMsg::Out(composition("你好", false))).unwrap();
        // 1. 0 bytes -> Waiting.
        {
            let mut port = super::WinPort { pipe: &l.pipe, last: &mut l.last };
            assert_eq!(port.peek_pipe().unwrap(), PeekFrameStatus::Waiting);
        }
        // 2. Partial 2-byte header -> Waiting.
        server.write_all(&frame[..2], soon()).expect("write 2 bytes");
        std::thread::sleep(Duration::from_millis(10));
        {
            let mut port = super::WinPort { pipe: &l.pipe, last: &mut l.last };
            assert_eq!(port.peek_pipe().unwrap(), PeekFrameStatus::Waiting);
        }
        // 3. Half-frame (4-byte length + partial body) -> Waiting.
        server.write_all(&frame[2..10], soon()).expect("write up to 10 bytes");
        std::thread::sleep(Duration::from_millis(10));
        {
            let mut port = super::WinPort { pipe: &l.pipe, last: &mut l.last };
            assert_eq!(port.peek_pipe().unwrap(), PeekFrameStatus::Waiting);
        }
        // 4. Remainder arrives -> Ready(frame.len()).
        server.write_all(&frame[10..], soon()).expect("write remainder");
        std::thread::sleep(Duration::from_millis(10));
        {
            let mut port = super::WinPort { pipe: &l.pipe, last: &mut l.last };
            assert_eq!(port.peek_pipe().unwrap(), PeekFrameStatus::Ready(frame.len()));
        }
        // Drain frame, then send invalid length header -> Broken.
        let _ = l.pipe.read_frame(soon()).expect("drain");
        server.write_all(&[1, 0, 0, 0], soon()).expect("write invalid len");
        std::thread::sleep(Duration::from_millis(10));
        {
            let mut port = super::WinPort { pipe: &l.pipe, last: &mut l.last };
            assert_eq!(port.peek_pipe().unwrap(), PeekFrameStatus::Broken);
        }
    }

    #[test]
    fn win_pending_key_reaps_delayed_796ms_reply_over_pipe() {
        use super::{proto, PeekPending, ReapResult, Reply, ServerMsg, LINK};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let _clear = ClearWinLink;
        let (server, client) = pair("win-reap-796");
        let mut l = link(client);
        let reply = enter_pending_key_on_link(&mut l, 7, 'a');
        assert!(matches!(reply, Reply::Pending));
        assert_eq!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire), 0, "PendingKey entry does not touch TIMEOUTS");
        LINK.with(|cell| *cell.borrow_mut() = Some(l));
        assert!(super::has_pending_key());
        assert_eq!(super::peek_pending_key(), PeekPending::Waiting);
        assert!(matches!(super::reap_pending_key(None), ReapResult::StillPending));

        // Host finishes after ~796ms total (already spent ~500ms waiting on initial call, sleep ~300ms more).
        std::thread::sleep(Duration::from_millis(300));
        let delayed = proto::encode_server(1, &ServerMsg::Out(composition("他ㄗ", true))).unwrap();
        server.write_all(&delayed, soon()).expect("delayed out written");
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(super::peek_pending_key(), PeekPending::Ready);
        match super::reap_pending_key(None) {
            ReapResult::Out(o) => assert_eq!(o.preedit, "他ㄗ".encode_utf16().collect::<Vec<u16>>()),
            _ => panic!("expected ReapResult::Out"),
        }
        assert!(!super::has_pending_key());
        assert_eq!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire), 0);
        assert!(LINK.with(|cell| cell.borrow().is_some()), "pipe remains open after reap");
    }

    #[test]
    fn win_pending_key_escape_closes_pipe_with_zero_io_and_preserves_timeouts() {
        use super::{Reply, LINK};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let _clear = ClearWinLink;
        let (_server, client) = pair("win-esc");
        let mut l = link(client);
        assert!(matches!(enter_pending_key_on_link(&mut l, 7, 'a'), Reply::Pending));
        LINK.with(|cell| *cell.borrow_mut() = Some(l));
        super::TIMEOUTS.store(1, std::sync::atomic::Ordering::Release);
        super::escape_pending_key();
        assert!(!super::has_pending_key());
        assert!(LINK.with(|cell| cell.borrow().is_none()), "Esc closes pipe immediately");
        assert_eq!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire), 1, "Esc does not alter TIMEOUTS");
    }

    #[test]
    fn win_pending_key_5s_expiry_closes_pipe_and_increments_timeouts() {
        use super::{PeekPending, ReapResult, Reply, LINK};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let _clear = ClearWinLink;
        let (_server, client) = pair("win-5s");
        let mut l = link(client);
        assert!(matches!(enter_pending_key_on_link(&mut l, 7, 'a'), Reply::Pending));
        // Force deadline expired right now so the real pipe test runs in ~500ms without sleeping 5s.
        l.core.pending_key.as_mut().unwrap().deadline_ms = super::now_ms();
        LINK.with(|cell| *cell.borrow_mut() = Some(l));
        assert_eq!(super::peek_pending_key(), PeekPending::Expired);
        assert!(matches!(super::reap_pending_key(None), ReapResult::Failed { timed_out_5s: true }));
        assert!(LINK.with(|cell| cell.borrow().is_none()), "5s expiry closes pipe");
        assert_eq!(super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire), 1, "5s expiry increments TIMEOUTS");
    }

    #[test]
    fn win_pending_key_transfer_to_late_allows_get_config_to_skip_late_out() {
        use super::{proto, ClientConfig, Reply, ServerMsg, LINK};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let _clear = ClearWinLink;
        let (server, client) = pair("win-late-xfer");
        let mut l = link(client);
        assert!(matches!(enter_pending_key_on_link(&mut l, 7, 'a'), Reply::Pending));
        LINK.with(|cell| *cell.borrow_mut() = Some(l));
        super::transfer_pending_to_late();
        assert!(!super::has_pending_key());
        assert!(LINK.with(|cell| cell.borrow().is_some()), "pipe stays open after transfer");

        // Host sends late Out(1) followed by Config(2) for GetConfig.
        let cfg_v5 = ClientConfig { config_gen: 5, ..ClientConfig::default() };
        server.write_all(&proto::encode_server(1, &ServerMsg::Out(composition("他", true))).unwrap(), soon()).expect("late out");
        server.write_all(&proto::encode_server(2, &ServerMsg::Config(cfg_v5)).unwrap(), soon()).expect("cfg");
        super::get_config();
        assert_eq!(super::config().unwrap().config_gen, 5, "GetConfig skipped late Out(1) and applied Config(2)");
    }

    #[test]
    fn win_handshake_preserves_timeouts_while_server_out_resets_it() {
        use super::{proto, ClientConfig, Key, ServerMsg};
        let _lock = TIMEOUTS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = ResetBreakerGuard;
        let (server, client) = pair("win-timeouts-handshake");
        let mut l = link(client);
        super::TIMEOUTS.store(1, std::sync::atomic::Ordering::Release);
        server
            .write_all(
                &proto::encode_server(1, &ServerMsg::Welcome { build_hash: proto::BUILD_HASH, config: ClientConfig::default() }).unwrap(),
                soon(),
            )
            .expect("welcome");
        assert!(super::handshake(&mut l, 100, 200));
        assert_eq!(
            super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire),
            1,
            "Welcome handshake must preserve TIMEOUTS"
        );
        server
            .write_all(&proto::encode_server(2, &ServerMsg::Out(composition("你", true))).unwrap(), soon())
            .expect("out");
        assert!(super::call(&mut l, 7, Key { kind: 1, ch: 's' as u32, modifiers: 0 }, true, &[]).is_ok());
        assert_eq!(
            super::TIMEOUTS.load(std::sync::atomic::Ordering::Acquire),
            0,
            "ServerMsg::Out must reset TIMEOUTS to 0"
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
        assert_eq!(busy_retry_delay(0, Duration::from_millis(500)), Some(Duration::from_millis(5)));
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

#[cfg(test)]
mod pending_key_tests {
    use super::*;
    use shanjie_win_proto::{self as proto, ClientConfig, Key, MenuAction, Out, PollResult, ServerMsg};
    use std::collections::VecDeque;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn out_pre(text: &str, pending: bool) -> Out {
        let preedit = w(text);
        Out {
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

    enum MockRead {
        Frame(Vec<u8>),
        Err(u32, usize, u64),
        DelayThenFrame { wait_ms: u64, frame: Vec<u8> },
    }

    struct MockPipe {
        now_ms: u64,
        timeouts: u32,
        breaker_until_ms: u64,
        reads: VecDeque<MockRead>,
        peek_override: Option<Result<PeekFrameStatus, u32>>,
        write_err: Option<u32>,
        written: Vec<Vec<u8>>,
        timings: Vec<(u32, u64, u64)>,
        diags: Vec<(u32, u64)>,
        last_cfg: Option<ClientConfig>,
        connect_count: u32,
    }

    impl MockPipe {
        fn new(now_ms: u64) -> Self {
            Self {
                now_ms,
                timeouts: 0,
                breaker_until_ms: 0,
                reads: VecDeque::new(),
                peek_override: None,
                write_err: None,
                written: Vec::new(),
                timings: Vec::new(),
                diags: Vec::new(),
                last_cfg: None,
                connect_count: 0,
            }
        }

        fn blocked(&self) -> bool {
            self.now_ms < self.breaker_until_ms
        }

        fn connect_preserve_timeouts(&mut self, slot: &mut Option<ConnState>) {
            self.connect_count += 1;
            // Models connect(): Welcome handshake does NOT reset `timeouts`.
            *slot = Some(ConnState::new());
        }

        fn send_key(&mut self, slot: &mut Option<ConnState>, ctx: u64, k: Key, composing: bool) -> Reply {
            if self.blocked() {
                return Reply::Pass;
            }
            for again in [false, true] {
                if slot.is_none() {
                    self.connect_preserve_timeouts(slot);
                }
                let Some(core) = slot.as_mut() else { return Reply::Pass };
                let (attempt, close) = key_attempt_conn(core, self, ctx, k, composing, true, &[], again);
                if close {
                    *slot = None;
                }
                match attempt {
                    KeyAttempt::Done(r) => return r,
                    KeyAttempt::RetryReconnect => continue,
                }
            }
            Reply::Pass
        }

        fn peek(&mut self, slot: &Option<ConnState>) -> PeekPending {
            let Some(core) = slot.as_ref() else { return PeekPending::None };
            peek_pending_key_conn(core, self)
        }

        fn reap(&mut self, slot: &mut Option<ConnState>, wait_up_to_ms: Option<u64>) -> ReapResult {
            let Some(core) = slot.as_mut() else { return ReapResult::NoPending };
            let (res, close) = reap_pending_key_conn(core, self, wait_up_to_ms);
            if close {
                *slot = None;
            }
            res
        }

        fn escape(&mut self, slot: &mut Option<ConnState>) {
            if let Some(core) = slot.as_mut() {
                if escape_pending_key_conn(core, self) {
                    *slot = None;
                }
            }
        }

        fn transfer_to_late(&mut self, slot: &mut Option<ConnState>) {
            if let Some(core) = slot.as_mut() {
                if transfer_pending_to_late_conn(core, self) {
                    *slot = None;
                }
            }
        }

        fn get_config(&mut self, slot: &mut Option<ConnState>) -> bool {
            let Some(core) = slot.as_mut() else { return false };
            let keep = core.get_config_on(self);
            if !keep {
                *slot = None;
            }
            keep
        }

        fn menu_action(&mut self, slot: &mut Option<ConnState>, action: MenuAction) -> Option<ClientConfig> {
            let core = slot.as_mut()?;
            if core.pending_key.is_some() {
                return None;
            }
            let (cfg, keep) = menu_action_conn(core, self, action);
            if !keep {
                *slot = None;
            }
            cfg
        }
    }

    impl ClientPort for MockPipe {
        fn now_ms(&self) -> u64 {
            self.now_ms
        }
        fn now_us(&self) -> u64 {
            self.now_ms * 1000
        }
        fn write_frame(&mut self, frame: &[u8], _deadline_ms: u64) -> Result<(), u32> {
            if let Some(e) = self.write_err.take() {
                return Err(e);
            }
            self.written.push(frame.to_vec());
            Ok(())
        }
        fn read_frame_counted(&mut self, deadline_ms: u64) -> Result<Vec<u8>, (u32, usize)> {
            match self.reads.pop_front() {
                Some(MockRead::Frame(f)) => Ok(f),
                Some(MockRead::Err(code, read, advance_ms)) => {
                    self.now_ms += advance_ms;
                    Err((code, read))
                }
                Some(MockRead::DelayThenFrame { wait_ms, frame }) => {
                    let budget = deadline_ms.saturating_sub(self.now_ms);
                    if wait_ms <= budget {
                        self.now_ms += wait_ms;
                        Ok(frame)
                    } else {
                        self.now_ms = deadline_ms;
                        self.reads.push_front(MockRead::DelayThenFrame { wait_ms: wait_ms - budget, frame });
                        Err((ERR_TIMEOUT_CODE, 0))
                    }
                }
                None => {
                    self.now_ms = deadline_ms.max(self.now_ms);
                    Err((ERR_TIMEOUT_CODE, 0))
                }
            }
        }
        fn peek_pipe(&mut self) -> Result<PeekFrameStatus, u32> {
            if let Some(over) = self.peek_override.take() {
                return over;
            }
            match self.reads.front() {
                Some(MockRead::Frame(f)) => Ok(classify_peek_bytes(4, f.len(), [f[0], f[1], f[2], f[3]])),
                Some(MockRead::DelayThenFrame { wait_ms: 0, frame }) => Ok(classify_peek_bytes(4, frame.len(), [frame[0], frame[1], frame[2], frame[3]])),
                Some(MockRead::Err(code, 0, _)) if *code == ERR_BROKEN_PIPE_CODE => Err(ERR_BROKEN_PIPE_CODE),
                _ => Ok(PeekFrameStatus::Waiting),
            }
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.now_ms += ms;
        }
        fn mark_active(&mut self) {}
        fn record_timing(&mut self, event: u32, a: u64, b: u64) {
            self.timings.push((event, a, b));
        }
        fn diag_value(&mut self, event: u32, value: u64) {
            self.diags.push((event, value));
        }
        fn on_timeouts_reset(&mut self) {
            self.timeouts = 0;
        }
        fn on_failed(&mut self, code: u32) {
            self.diag_value(timing::EV_IO_FAILED, u64::from(code));
            if code == ERR_TIMEOUT_CODE {
                self.timeouts += 1;
                if self.timeouts >= 2 {
                    self.breaker_until_ms = self.now_ms + 10_000;
                    self.timeouts = 0;
                }
            } else {
                self.timeouts = 0;
            }
        }
        fn on_refused(&mut self, _m: &ServerMsg) {
            self.timeouts = 0;
        }
        fn on_config_updated(&mut self, cfg: ClientConfig) {
            self.last_cfg = Some(cfg);
        }
    }

    #[test]
    fn pending_key_classify_peek_bytes_handles_partial_header_invalid_len_and_half_frame() {
        assert_eq!(classify_peek_bytes(0, 0, [0; 4]), PeekFrameStatus::Waiting);
        assert_eq!(classify_peek_bytes(3, 3, [20, 0, 0, 0]), PeekFrameStatus::Waiting);
        // Invalid frame length (< HEADER_LEN = 16 or > MAX_LEN = 65536).
        assert_eq!(classify_peek_bytes(4, 16, 15u32.to_le_bytes()), PeekFrameStatus::Broken);
        assert_eq!(classify_peek_bytes(4, 70_000, ((proto::MAX_LEN as u32) + 1).to_le_bytes()), PeekFrameStatus::Broken);
        // Valid length 32, but only 16 bytes currently in pipe -> Waiting (half-frame guard).
        assert_eq!(classify_peek_bytes(4, 16, 32u32.to_le_bytes()), PeekFrameStatus::Waiting);
        // Full 32 bytes available -> Ready(32).
        assert_eq!(classify_peek_bytes(4, 32, 32u32.to_le_bytes()), PeekFrameStatus::Ready(32));
    }

    #[test]
    fn pending_key_row1_row2_enters_on_composing_0byte_timeout_and_reaps_via_timer() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        // Prior Poll timed out on seq 1 before key on seq 2.
        slot.as_mut().unwrap().late.timed_out(1, 0);
        slot.as_mut().unwrap().seq = 1;

        // Key seq 2 times out at 500ms with 0 bytes read -> enters PendingKey without incrementing timeouts.
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        let r = p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true);
        assert!(matches!(r, Reply::Pending));
        assert!(slot.as_ref().unwrap().composing);
        let pk = slot.as_ref().unwrap().pending_key.expect("pending_key set");
        assert_eq!(pk.seq, 2);
        assert_eq!(pk.deadline_ms, 6_500);
        assert_eq!(p.timeouts, 0);
        assert!(p.diags.contains(&(timing::EV_IO_FAILED, u64::from(ERR_TIMEOUT_CODE))));
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::ENTER, 0)));

        // Half-frame in pipe -> PeekPending::Waiting -> ReapResult::StillPending.
        p.peek_override = Some(Ok(PeekFrameStatus::Waiting));
        assert_eq!(p.peek(&slot), PeekPending::Waiting);
        p.peek_override = Some(Ok(PeekFrameStatus::Waiting));
        assert!(matches!(p.reap(&mut slot, None), ReapResult::StillPending));

        // Prior Seq::Late (seq 1) arrives ahead of Out(seq 2): answer_counted drains Late and hits 0-byte timeout -> StillPending!
        let late_polled = proto::encode_server(1, &ServerMsg::Polled(proto::Polled {
            config_gen: 0,
            pending: false,
            pred_pending: false,
            what: PollResult::Idle,
        }))
        .unwrap();
        p.reads.push_back(MockRead::Frame(late_polled));
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 50));
        assert_eq!(p.peek(&slot), PeekPending::Ready);
        assert!(matches!(p.reap(&mut slot, None), ReapResult::StillPending));
        assert!(slot.as_ref().unwrap().pending_key.is_some(), "PendingKey kept when Late frame preceded Out(N)");

        // At +796ms total (1000 -> 1796ms), Out(seq 2) with config_gen=2 arrives -> reaped via timer + config refreshed!
        p.now_ms = 1_796;
        let mut out_n = out_pre("他ㄗ", true);
        out_n.config_gen = 2;
        let cfg_v2 = ClientConfig { config_gen: 2, ..ClientConfig::default() };
        p.reads.push_back(MockRead::Frame(proto::encode_server(2, &ServerMsg::Out(out_n)).unwrap()));
        p.reads.push_back(MockRead::Frame(proto::encode_server(3, &ServerMsg::Config(cfg_v2)).unwrap()));
        p.timeouts = 1; // verify ServerMsg::Out reap resets timeouts to 0
        assert_eq!(p.peek(&slot), PeekPending::Ready);
        match p.reap(&mut slot, None) {
            ReapResult::Out(o) => assert_eq!(o.preedit, w("他ㄗ")),
            _ => panic!("expected Out(N) from timer reap"),
        }
        assert!(slot.as_ref().unwrap().pending_key.is_none());
        assert_eq!(p.timeouts, 0);
        assert_eq!(slot.as_ref().unwrap().config.config_gen, 2);
        assert!(p.timings.contains(&(timing::EV_WAIT, 1_000_000, 1_796_000)));
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::REAP_TIMER, 796)));
    }

    #[test]
    fn pending_key_read_gt_zero_or_broken_never_enters_pending_key() {
        // 1. Both composing and idle: ERR_TIMEOUT with read > 0 (half-frame cut) -> closes pipe, increments timeouts, returns Pass.
        for composing in [false, true] {
            let mut p = MockPipe::new(100);
            let mut slot = Some(ConnState::new());
            slot.as_mut().unwrap().composing = composing;
            p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 7, 500));
            assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, composing), Reply::Pass));
            assert!(slot.is_none());
            assert_eq!(p.timeouts, 1);
        }

        // 2. Both composing and idle: ERROR_BROKEN_PIPE -> closes pipe without incrementing timeouts, returns Pass.
        for composing in [false, true] {
            let mut p = MockPipe::new(100);
            let mut slot = Some(ConnState::new());
            slot.as_mut().unwrap().composing = composing;
            p.timeouts = 1;
            p.reads.push_back(MockRead::Err(ERR_BROKEN_PIPE_CODE, 0, 1));
            assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, composing), Reply::Pass));
            assert!(slot.is_none());
            assert_eq!(p.timeouts, 0);
            assert!(!p.blocked());
        }

        // 3. composing == true, write error -> closes pipe, returns Pass.
        let mut p = MockPipe::new(100);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        p.write_err = Some(ERR_BROKEN_PIPE_CODE);
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pass));
        assert!(slot.is_none());
    }

    #[test]
    fn pending_key_idle_first_key_0byte_timeout_enters_and_reaps_without_touching_timeouts() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        assert!(!slot.as_ref().unwrap().composing);

        // Idle first key hits 0-byte ERR_TIMEOUT -> enters PendingKey with ENTER(col2=1), core.composing stays false,
        // pipe stays open (and may_idle_close() is false so idle_tick keeps it open), TIMEOUTS stays 0.
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        let r = p.send_key(&mut slot, 7, Key { kind: 1, ch: 'w' as u32, modifiers: 0 }, false);
        assert!(matches!(r, Reply::Pending));
        let core = slot.as_ref().unwrap();
        assert!(!core.composing, "idle first key must NOT force core.composing = true");
        assert!(!core.may_idle_close(), "idle_tick must keep pipe open while PendingKey is active");
        let pk = core.pending_key.expect("pending_key set");
        assert_eq!(pk.seq, 1);
        assert_eq!(pk.deadline_ms, 6_500);
        assert_eq!(p.timeouts, 0);
        assert!(p.diags.contains(&(timing::EV_IO_FAILED, u64::from(ERR_TIMEOUT_CODE))));
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::ENTER, 1)));

        // Timer reap receives Out(preedit="ㄊ") -> updates core.composing = true, resets timeouts to 0.
        p.now_ms = 1_800;
        p.timeouts = 1;
        p.reads.push_back(MockRead::Frame(proto::encode_server(1, &ServerMsg::Out(out_pre("ㄊ", false))).unwrap()));
        assert_eq!(p.peek(&slot), PeekPending::Ready);
        match p.reap(&mut slot, None) {
            ReapResult::Out(o) => assert_eq!(o.preedit, w("ㄊ")),
            _ => panic!("expected ReapResult::Out"),
        }
        let core = slot.as_ref().unwrap();
        assert!(core.pending_key.is_none());
        assert!(core.composing, "finish_out updates core.composing from !out.preedit.is_empty()");
        assert!(!core.may_idle_close());
        assert_eq!(p.timeouts, 0);
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::REAP_TIMER, 800)));

        // Subsequent idle Out(preedit="") clears core.composing and allows idle_tick close again.
        p.reads.push_back(MockRead::Frame(proto::encode_server(2, &ServerMsg::Out(out_pre("", false))).unwrap()));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: ' ' as u32, modifiers: 0 }, true), Reply::Out(_)));
        assert!(!slot.as_ref().unwrap().composing);
        assert!(slot.as_ref().unwrap().may_idle_close());
    }

    #[test]
    fn idle_pending_key_esc_5s_single_vs_double_timeout_and_broken_pipe() {
        // 1. Esc during idle PendingKey closes pipe with 0 writes and leaves TIMEOUTS untouched.
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'w' as u32, modifiers: 0 }, false), Reply::Pending));
        let writes_before = p.written.len();
        p.timeouts = 1;
        p.now_ms = 1_600;
        p.escape(&mut slot);
        assert!(slot.is_none());
        assert_eq!(p.written.len(), writes_before);
        assert_eq!(p.timeouts, 1);
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::ESC_ESCAPE, 600)));

        // 2. Single 5s expiry on idle PendingKey increments TIMEOUTS 0 -> 1 without tripping 10s breaker;
        //    2nd consecutive 5s expiry on idle PendingKey trips 10s breaker.
        let mut p2 = MockPipe::new(1_000);
        let mut slot2 = Some(ConnState::new());
        p2.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p2.send_key(&mut slot2, 7, Key { kind: 1, ch: 'w' as u32, modifiers: 0 }, false), Reply::Pending));
        p2.now_ms = 6_500;
        assert!(matches!(p2.reap(&mut slot2, None), ReapResult::Failed { timed_out_5s: true }));
        assert!(slot2.is_none());
        assert_eq!(p2.timeouts, 1);
        assert!(!p2.blocked(), "single 5s timeout must NOT trip 10s breaker");

        p2.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p2.send_key(&mut slot2, 7, Key { kind: 1, ch: 'w' as u32, modifiers: 0 }, false), Reply::Pending));
        p2.now_ms = 12_000;
        assert!(matches!(p2.reap(&mut slot2, None), ReapResult::Failed { timed_out_5s: true }));
        assert!(slot2.is_none());
        assert_eq!(p2.timeouts, 0);
        assert!(p2.blocked(), "2nd consecutive 5s timeout must trip 10s breaker");

        // 3. BROKEN_OR_BAD during idle PendingKey reap closes pipe without incrementing TIMEOUTS.
        for bad_read in [
            MockRead::Err(ERR_BROKEN_PIPE_CODE, 0, 1),
            MockRead::Frame(proto::encode_server(1, &ServerMsg::NotReady).unwrap()),
        ] {
            let mut p3 = MockPipe::new(1_000);
            let mut slot3 = Some(ConnState::new());
            p3.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
            assert!(matches!(p3.send_key(&mut slot3, 7, Key { kind: 1, ch: 'w' as u32, modifiers: 0 }, false), Reply::Pending));
            p3.timeouts = 1;
            p3.reads.push_back(bad_read);
            assert!(matches!(p3.reap(&mut slot3, None), ReapResult::Failed { timed_out_5s: false }));
            assert!(slot3.is_none());
            assert_eq!(p3.timeouts, 0, "BROKEN_OR_BAD must never increment TIMEOUTS");
            assert!(!p3.blocked());
            assert!(p3.timings.iter().any(|(ev, tag, _)| *ev == timing::EV_PENDING_KEY && *tag == timing::pending_key_ev::BROKEN_OR_BAD));
        }
    }

    #[test]
    fn pending_key_row3_next_key_reaps_796ms_and_still_pending_eats_without_breaker() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        // Key 1 enters PendingKey at 1500ms (deadline = 6500ms).
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pending));

        // K+1 arrives at 1550ms; Out(N) takes another 700ms so K+1's 500ms reap hits StillPending!
        p.now_ms = 1_550;
        p.reads.push_back(MockRead::DelayThenFrame {
            wait_ms: 700,
            frame: proto::encode_server(1, &ServerMsg::Out(out_pre("他ㄗ", true))).unwrap(),
        });
        assert!(matches!(p.reap(&mut slot, Some(REPLY_MS)), ReapResult::StillPending));
        assert_eq!(p.now_ms, 2_050);
        assert_eq!(p.timeouts, 0, "StillPending on K+1 must NEVER increment TIMEOUTS");
        assert!(slot.is_some() && slot.as_ref().unwrap().pending_key.is_some());
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::STILL_PENDING_EAT, 1_050)));

        // K+2 arrives at 2100ms; remaining 200ms arrives inside budget -> ReapResult::Out!
        p.now_ms = 2_100;
        match p.reap(&mut slot, Some(REPLY_MS)) {
            ReapResult::Out(o) => assert_eq!(o.preedit, w("他ㄗ")),
            _ => panic!("expected ReapResult::Out on K+2"),
        }
        assert_eq!(p.now_ms, 2_300);
        assert_eq!(p.timeouts, 0);
        assert!(slot.as_ref().unwrap().pending_key.is_none());
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::REAP_NEXT_KEY, 1_300)));
    }

    #[test]
    fn pending_key_row4_esc_zero_io_closes_pipe_without_incrementing_timeouts() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pending));
        let writes_before = p.written.len();
        p.timeouts = 1;
        p.now_ms = 1_800;
        p.escape(&mut slot);
        assert!(slot.is_none(), "Esc closes pipe immediately");
        assert_eq!(p.written.len(), writes_before, "Esc performs ZERO pipe writes");
        assert_eq!(p.timeouts, 1, "Esc does not increment or reset TIMEOUTS");
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::ESC_ESCAPE, 800)));
    }

    #[test]
    fn pending_key_row5_5s_expiry_and_broken_pipe_open_breaker_on_second_timeout() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pending));

        // 5s deadline expires at 6500ms -> closes pipe, increments timeouts to 1.
        p.now_ms = 6_500;
        assert_eq!(p.peek(&slot), PeekPending::Expired);
        assert!(matches!(p.reap(&mut slot, None), ReapResult::Failed { timed_out_5s: true }));
        assert!(slot.is_none());
        assert_eq!(p.timeouts, 1);
        assert!(!p.blocked());
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::TIMEOUT_5S, 5_500)));

        // Reconnect on next key (connect preserves timeouts == 1!), then a non-PendingKey timeout (read > 0) opens 10s breaker!
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 4, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, false), Reply::Pass));
        assert!(p.blocked(), "2nd timeout after reconnect must open 10s circuit breaker");

        // Invalid header during PendingKey -> PeekPending::Broken -> ReapResult::Failed { timed_out_5s: false }.
        let mut p2 = MockPipe::new(1_000);
        let mut slot2 = Some(ConnState::new());
        slot2.as_mut().unwrap().composing = true;
        p2.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p2.send_key(&mut slot2, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pending));
        p2.peek_override = Some(Ok(PeekFrameStatus::Broken));
        assert_eq!(p2.peek(&slot2), PeekPending::Broken);
        p2.peek_override = Some(Ok(PeekFrameStatus::Broken));
        assert!(matches!(p2.reap(&mut slot2, None), ReapResult::Failed { timed_out_5s: false }));
        assert!(slot2.is_none());
        assert!(p2.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::BROKEN_OR_BAD, u64::from(ERR_BAD_DATA_CODE))));
    }

    #[test]
    fn pending_key_row8_menu_action_ignored_during_pending_key() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pending));
        let writes_before = p.written.len();
        assert!(p.menu_action(&mut slot, MenuAction::TogglePrediction).is_none());
        assert_eq!(p.written.len(), writes_before, "MenuAction sends nothing while PendingKey is active");
        assert!(slot.is_some());
    }

    #[test]
    fn pending_key_row9_transfer_to_late_lets_get_config_skip_late_out() {
        let mut p = MockPipe::new(1_000);
        let mut slot = Some(ConnState::new());
        slot.as_mut().unwrap().composing = true;
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 0, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, true), Reply::Pending));
        assert_eq!(slot.as_ref().unwrap().pending_key.unwrap().seq, 1);

        p.now_ms = 1_700;
        p.transfer_to_late(&mut slot);
        assert!(slot.is_some() && slot.as_ref().unwrap().pending_key.is_none());
        assert!(p.timings.contains(&(timing::EV_PENDING_KEY, timing::pending_key_ev::FOCUS_LATE, 700)));

        // Late Out(seq 1) arrives before Config(seq 2) for GetConfig -> skipped cleanly!
        let cfg_v3 = ClientConfig { config_gen: 3, ..ClientConfig::default() };
        p.reads.push_back(MockRead::Frame(proto::encode_server(1, &ServerMsg::Out(out_pre("他", true))).unwrap()));
        p.reads.push_back(MockRead::Frame(proto::encode_server(2, &ServerMsg::Config(cfg_v3)).unwrap()));
        assert!(p.get_config(&mut slot));
        assert_eq!(slot.as_ref().unwrap().config.config_gen, 3);
    }

    #[test]
    fn connect_preserves_timeouts_and_second_timeout_opens_breaker_while_out_resets_it() {
        // Case A: timeout 1 (read > 0) -> reconnect -> timeout 2 (read > 0) => opens breaker (client.rs:1046 fix).
        let mut p = MockPipe::new(1_000);
        let mut slot = None;
        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 4, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, false), Reply::Pass));
        assert_eq!(p.timeouts, 1);
        assert!(!p.blocked());

        p.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 4, 500));
        assert!(matches!(p.send_key(&mut slot, 7, Key { kind: 1, ch: 'b' as u32, modifiers: 0 }, false), Reply::Pass));
        assert_eq!(p.connect_count, 2, "reconnected before second timeout");
        assert!(p.blocked(), "connect() must NOT reset TIMEOUTS; second timeout opens breaker");

        // Case B: timeout 1 (read > 0) -> reconnect -> ServerMsg::Out resets TIMEOUTS to 0 -> another single timeout does not trip breaker.
        let mut p2 = MockPipe::new(1_000);
        let mut slot2 = None;
        p2.reads.push_back(MockRead::Err(ERR_TIMEOUT_CODE, 4, 500));
        assert!(matches!(p2.send_key(&mut slot2, 7, Key { kind: 1, ch: 'a' as u32, modifiers: 0 }, false), Reply::Pass));
        assert_eq!(p2.timeouts, 1);

        p2.reads.push_back(MockRead::Frame(proto::encode_server(1, &ServerMsg::Out(out_pre("ㄊ", true))).unwrap()));
        assert!(matches!(p2.send_key(&mut slot2, 7, Key { kind: 1, ch: 'w' as u32, modifiers: 0 }, false), Reply::Out(_)));
        assert_eq!(p2.timeouts, 0, "ServerMsg::Out resets TIMEOUTS to 0");
    }
}
