//! The measurement file (docs/spec/windows-tip.md §3.11 and §5.8). The line format is pure and always
//! compiled; the file exists only with the cargo feature `timing`. Numbers only: `<event>\t<start>\t<end>\n`, microseconds of one
//! `QueryPerformanceCounter` clock (the same clock in every process, so the DLL's and the host's times compare). Shared by the text
//! service (`timing-<pid>.txt`) and the resident host (`host-<pid>.txt`, which includes this file by path): the event codes of both
//! are listed here, in one place.

// Each program uses its own events of the one list, and a build without the feature records nothing.
#![allow(dead_code)]

pub const EV_ACTIVATE: u32 = 1;
/// The model load: written by the host only since the resident host (§5; the DLL loads nothing).
pub const EV_LOAD: u32 = 2;
/// One key: in the DLL from entering `OnKeyDown` to the document edited and the candidate window updated (shown, moved, redrawn or hidden; docs/spec/windows-tip.md §3.15);
/// in the host from the key received to the answer sent.
pub const EV_KEY: u32 = 3;
/// Diagnostic events (docs/spec/windows-tip.md §3.11): a point in time (start = end) with a numeric reason, never any key or text.
/// 41-44: OnTestKeyDown answered FALSE because the instance is not active, the client is blocked (since the resident host, §5: the circuit
/// breaker, the permanent pass-through after `Refuse { 1 }`, the cool-down after `Refuse { 3 }`, or, with an empty composition, no
/// working connection to the host: §5.4), the keyboard compartment is
/// closed, or the context is disabled or empty. 47: ActivateEx could not advise its sinks. 48: ActivateEx in secure mode.
pub const EV_TEST_INACTIVE: u32 = 41;
pub const EV_TEST_UNUSABLE: u32 = 42;
pub const EV_TEST_CLOSED: u32 = 43;
pub const EV_TEST_CONTEXT: u32 = 44;
pub const EV_ACTIVATE_ADVISE_FAILED: u32 = 47;
pub const EV_ACTIVATE_SECURE: u32 = 48;
/// 49: ActivateEx on a thread; both columns are the thread id (not a time), so runs show which threads activated the TIP.
pub const EV_ACTIVATE_THREAD: u32 = 49;
/// 40: OnTestKeyDown answered TRUE; 50: OnKeyDown entered. Both columns are the OS thread id, so runs show which threads get keys.
pub const EV_TEST_TRUE_THREAD: u32 = 40;
pub const EV_KEYDOWN_THREAD: u32 = 50;
/// 45: OnKeyDown's synchronous edit session was not granted; both columns are the HRESULT (as u32). 46 (the DLL's engine lock was
/// busy) is no longer written: a busy host engine is event 63 with reason `pass::BUSY`.
pub const EV_KEY_SESSION_REFUSED: u32 = 45;
/// 51-55: OnKeyDown returned before calling the host because the instance is not active, the client is blocked (as 42), the keyboard
/// compartment is closed, the context is disabled or empty, or the key has no mapping. 56: the keyboard compartment read closed when the
/// TIP opened it for a document manager getting focus for the first time (docs/spec/windows-tip.md §3.11).
pub const EV_KD_INACTIVE: u32 = 51;
pub const EV_KD_UNUSABLE: u32 = 52;
pub const EV_KD_CLOSED: u32 = 53;
pub const EV_KD_CONTEXT: u32 = 54;
pub const EV_KD_UNMAPPED: u32 = 55;
pub const EV_REOPENED: u32 = 56;
/// docs/spec/windows-tip.md §5.8. 60: the DLL waited for the host's answer to a key (start = sent, end = received). 61: the DLL's
/// `CreateProcessW` of the host succeeded (start = end = now). 62: a timeout or a broken connection (both columns: the Win32 code).
/// 63: the DLL passed a key through for a reason below (both columns: the reason). 64: the host accepted an AppContainer client
/// (both columns 1). 65: the host's number of simultaneous connections reached a new high (both columns: that number).
pub const EV_WAIT: u32 = 60;
pub const EV_LAUNCHED: u32 = 61;
pub const EV_IO_FAILED: u32 = 62;
pub const EV_PASS: u32 = 63;
pub const EV_HOST_APPCONTAINER: u32 = 64;
pub const EV_HOST_PEAK: u32 = 65;
/// docs/spec/windows-tip.md §3.15, written by the DLL (a Medium process) only. 66: one update of the candidate window (start = the `Out` arrived, end = `UpdateLayeredWindow` returned, µs).
/// 67: the first window of the process was made (start = before the Direct2D and DirectWrite factories, end = after `CreateWindowExW`, µs). 68: where a window was shown,
/// as six lines in a row whose two columns both hold one number (an `i32` as `u32`): the composition rectangle's left, top, right, bottom, then the window's x, y; physical screen pixels.
pub const EV_CAND_UPDATE: u32 = 66;
pub const EV_CAND_FIRST: u32 = 67;
pub const EV_CAND_POS: u32 = 68;
/// docs/spec/windows-tip.md §5.2, written by the host only. 69: the warm-up before `install` (start = before the first key, end = after the reset, µs).
/// 70: a warm-up key the core refused (both columns numbers: its 0-based position in the key list, the return code).
pub const EV_WARM: u32 = 69;
pub const EV_WARM_FAILED: u32 = 70;
/// docs/spec/windows-tip.md §5.2, §5.8, written by the host only. 71: the key scheme the host started with: both columns are numbers, not times: the scheme given to the core
/// (0 or 1) and where it came from (0 no value, 1 a valid value, 2 an invalid one, which gave 1).
pub const EV_KEY_SCHEME: u32 = 71;
/// The semantic rerank (docs/spec/windows-tip.md §5.8). Written by the DLL: 72 one `Poll` exchange: the first column is its length in µs (from just before the `Poll` is sent
/// to its answer read, or to the timeout), the second its result (`poll_result` below); both are numbers, not times. 73: a rerank reached the screen (start = the
/// answer to the last key that carried the pending flag arrived, end = the asynchronous edit session wrote the composition, µs). 74: the answer to a key
/// carried the pending flag, so a rerank was not finished when the key was answered (both columns 1).
/// Written by the host: 75 one run of a rerank job on the rerank thread (start, end, µs). 76: the `Rerank` setting the host started with, as 71: the value given to the
/// core (0 or 1) and where it came from (0 no value, 1 a valid value, 2 an invalid one, which gave 1); numbers, not times.
pub const EV_POLL: u32 = 72;
pub const EV_RERANK_SHOWN: u32 = 73;
pub const EV_KEY_PENDING: u32 = 74;
pub const EV_RERANK_RUN: u32 = 75;
pub const EV_RERANK_SETTING: u32 = 76;
/// WIN-W5 §1.3, written by the host only (numbers only, not times): first column `0` no left context / `1` left context applied;
/// second column `0` normal / `1` blocked by token gate (elevated, non-Medium, AppContainer, or restricted).
pub const EV_LEFT_CTX: u32 = 77;
/// 78: the DLL connected to a host whose `Welcome.build_hash` differs from `proto::BUILD_HASH` (written once per mismatched connection,
/// start = end = now_us(), numbers only, R2-safe; docs/spec/windows-tip.md §5.3, §5.8).
pub const EV_BUILD_MISMATCH: u32 = 78;
/// 79: a TSF document edit failed (`doc::apply` or `doc::apply_snapshot` returned `Err(e)`). Both columns are numbers, not times:
/// column 1 = caller site tag (`doc_apply_site`), column 2 = `HRESULT` (`e.code().0 as u32 as u64`), R2-safe (docs/spec/windows-tip.md §3.11, §5.8).
pub const EV_DOC_APPLY_FAILED: u32 = 79;
/// 80: written once by host on startup after priority normalization; two packed numeric columns (`pack_host_prio`),
/// exempt from `start <= end`, R2 numeric-only (docs/spec/windows-tip.md §5.2, §5.8).
pub const EV_HOST_PRIO: u32 = 80;
/// 81: `PendingKey` timeout-recovery state machine event (DLL only); two numeric columns, exempt from `start <= end`,
/// R2 numeric-only (`col1` = `pending_key_ev`, `col2` = elapsed ms, Win32 code for `BROKEN_OR_BAD`, `0`/`1` for `PICK_DISCARD`, or for `ENTER`: `0` = composing, `1` = idle first key).
pub const EV_PENDING_KEY: u32 = 81;
/// WIN-POLL-1 (docs/contracts/win-poll-tick.md §1 item 1): result ready -> visible, for the analysis program `scripts/windows/poll_latency.py`. Both events are `<event>\t<start>\t<end>`, µs of the one QPC clock.
/// 82, written by the host (`host/src/pred.rs`, `pred_thread`): one run of a prediction job on the prediction thread (start = before `shanjie_pred_run`, end = after), the counterpart of 75 for the rerank.
/// 83, written by the DLL (`tip/src/tip.rs`, `flush_presentation`): a passive prediction row that arrived by `Poll` is on the screen (start = the `Poll` answer arrived, end = `cand::present_ui` returned, i.e. after
/// the `present_timer` hop). Rows that arrive with a key's answer are not recorded here.
/// Where the events are written (this commit's lines): 73 `tip/src/poll.rs` `Poller::session`; 74 `poll.rs` `Poller::key_answered`; 75 `host/src/engine.rs:1141`; 3 (host) `host/src/server.rs:809, 831, 843`; 82 `host/src/pred.rs:124`; 83 `tip/src/tip.rs:1452`.
/// Pairing, by end time and per process pair: rerank = 74 -> last 75 that ended before the 73 -> 73 (the 73's end is "visible"); prediction = the host's 3 (use its start) -> last 82 that ended before the 83, after that 3 started -> 83.
pub const EV_PRED_RUN: u32 = 82;
pub const EV_PRED_SHOWN: u32 = 83;

/// Numeric `col1` tags for event 81 (`EV_PENDING_KEY`).
pub mod pending_key_ev {
    pub const ENTER: u64 = 1;
    pub const REAP_TIMER: u64 = 2;
    pub const REAP_NEXT_KEY: u64 = 3;
    pub const STILL_PENDING_EAT: u64 = 4;
    pub const ESC_ESCAPE: u64 = 5;
    pub const TIMEOUT_5S: u64 = 6;
    pub const BROKEN_OR_BAD: u64 = 7;
    pub const PICK_DISCARD: u64 = 8;
    pub const FOCUS_LATE: u64 = 9;
}

/// Packs host startup priority readback into two R2-safe decimal columns for `EV_HOST_PRIO` (80):
/// - `col1`: `prio_class` (bits 0..32) | `mem_prio & 0xFF` (bits 32..40) | `mem_ok` (bit 40)
/// - `col2`: `eco_ctrl & 0xFF` (bits 0..8) | `eco_state & 0xFF` (bits 8..16) | `eco_err` (bits 16..48)
pub const fn pack_host_prio(prio_class: u32, mem_prio: u32, mem_ok: bool, eco_ctrl: u32, eco_state: u32, eco_err: u32) -> (u64, u64) {
    let col1 = (prio_class as u64) | (((mem_prio & 0xFF) as u64) << 32) | ((mem_ok as u64) << 40);
    let col2 = ((eco_ctrl & 0xFF) as u64) | (((eco_state & 0xFF) as u64) << 8) | ((eco_err as u64) << 16);
    (col1, col2)
}

/// The first column of event 79 (`EV_DOC_APPLY_FAILED`).
pub mod doc_apply_site {
    pub const KEY_DOWN: u64 = 1;
    pub const SET_ASCII: u64 = 2;
    pub const CAND_ACTION: u64 = 3;
    pub const POLL_REPLACE: u64 = 4;
    pub const PENDING_REAP: u64 = 5;
}

/// The second column of event 72.
pub mod poll_result {
    pub const SNAPSHOT: u64 = 0;
    pub const IDLE: u64 = 1;
    pub const RUNNING: u64 = 2;
    /// No byte of the answer arrived in time; the connection stays.
    pub const TIMEOUT: u64 = 3;
    /// Any other failure; the connection is closed.
    pub const FAILED: u64 = 4;
}

/// Reasons of event 63.
pub mod pass {
    /// This process may not connect (SYSTEM or a service account, integrity System or above).
    pub const NO_CONNECT: u64 = 1;
    /// The host is not running and this process may not start it (package identity, AppContainer, elevated, restricted, session 0).
    pub const NOT_ELIGIBLE: u64 = 2;
    /// The host is not running; a start by this process is less than 10 s old (or in progress on another thread).
    pub const BACKOFF: u64 = 3;
    /// `CreateProcessW` failed (a job that refuses breakaway among the causes).
    pub const LAUNCH_FAILED: u64 = 4;
    /// Still no pipe 15 s after this process started the host, or the host it started has exited (noted once per start).
    pub const STILL_MISSING: u64 = 5;
    /// `ERROR_PIPE_BUSY`: every instance is taken.
    pub const PIPE_BUSY: u64 = 6;
    pub const NOT_READY: u64 = 7;
    pub const BUSY: u64 = 8;
    /// The server check of §5.5 item 1 failed.
    pub const SERVER_CHECK: u64 = 9;
    pub const REFUSE_PROTO: u64 = 10;
    pub const REFUSE_LIMIT: u64 = 11;
    pub const REFUSE_CLIENT: u64 = 12;
    /// An answer of the wrong type for the request.
    pub const UNEXPECTED: u64 = 13;
}

/// Records a diagnostic event whose two columns carry one number (a thread id or an HRESULT), not times.
pub fn diag_value(event: u32, value: u64) {
    record(event, value, value);
}

/// Records a diagnostic event at the current time (no-op without the `timing` feature).
pub fn diag(event: u32) {
    let t = now_us();
    record(event, t, t);
}

/// One line: three decimal numbers, tabs, newline; nothing else ever reaches the file.
pub fn format_line(event: u32, start_us: u64, end_us: u64) -> String {
    format!("{event}\t{start_us}\t{end_us}\n")
}

#[cfg(all(windows, feature = "timing"))]
mod file {
    use std::io::Write;
    use std::sync::{Mutex, Once};
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL, TOKEN_QUERY};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_NO_PACKAGE_REDIRECTION};

    /// SECURITY_MANDATORY_MEDIUM_RID: only a process of exactly this level writes (docs/spec/windows-tip.md §3.11).
    const MEDIUM_RID: u32 = 0x2000;

    static SINK: Mutex<Option<std::fs::File>> = Mutex::new(None);
    static OPEN: Once = Once::new();

    pub fn now_us() -> u64 {
        let (mut c, mut f) = (0i64, 0i64);
        // SAFETY: both pointers are to live locals.
        unsafe {
            let _ = QueryPerformanceCounter(&mut c);
            let _ = QueryPerformanceFrequency(&mut f);
        }
        if f <= 0 {
            return 0;
        }
        (c as u128 * 1_000_000 / f as u128) as u64
    }

    fn is_medium() -> bool {
        // SAFETY: standard token query; the buffer is sized by the first call and the label points into it.
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut len = 0u32;
            let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)]; // 8-byte aligned
            let ok = len != 0 && GetTokenInformation(token, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), len, &mut len).is_ok();
            let _ = CloseHandle(token);
            if !ok {
                return false;
            }
            let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            if sid.0.is_null() {
                return false;
            }
            let n = *GetSidSubAuthorityCount(sid);
            n > 0 && *GetSidSubAuthority(sid, u32::from(n) - 1) == MEDIUM_RID
        }
    }

    /// `%LOCALAPPDATA%\<ids::IDS.timing_dir>\timing\<prefix>-<pid>.txt` (`shanjie-dev` or `Shanjie`); the folder is made by the driver script, never by the TIP or the host.
    fn open_file(prefix: &str) -> Option<std::fs::File> {
        if !is_medium() {
            return None;
        }
        // SAFETY: the returned string is CoTaskMem memory, copied and freed here.
        let dir = unsafe {
            let p: PWSTR = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, None).ok()?;
            let s = p.to_string();
            CoTaskMemFree(Some(p.0.cast()));
            s.ok()?
        };
        // SAFETY: plain query.
        let pid = unsafe { GetCurrentProcessId() };
        let path = std::path::Path::new(&dir).join(shanjie_win_proto::ids::IDS.timing_dir).join("timing").join(format!("{prefix}-{pid}.txt"));
        std::fs::OpenOptions::new().write(true).create_new(true).open(path).ok()
    }

    /// Opens the file once per process (`prefix`: "timing" for the DLL, "host" for the host); any failure leaves the process without timing.
    pub fn init(prefix: &str) {
        OPEN.call_once(|| {
            WAIT.store(prefix == "host", std::sync::atomic::Ordering::Relaxed);
            if let Ok(mut g) = SINK.lock() {
                *g = open_file(prefix);
            }
        });
    }

    /// The host waits for the file lock: it has many connection threads and no UI thread, and a dropped load event (2) would fail the
    /// VM acceptance. The DLL keeps `try_lock` (a UI thread never waits on the timing file; a contended line is dropped).
    static WAIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub fn record(event: u32, start_us: u64, end_us: u64) {
        let g = if WAIT.load(std::sync::atomic::Ordering::Relaxed) { SINK.lock().ok() } else { SINK.try_lock().ok() };
        if let Some(mut g) = g {
            if let Some(f) = g.as_mut() {
                let line = super::format_line(event, start_us, end_us);
                if f.write_all(line.as_bytes()).and_then(|_| f.flush()).is_err() {
                    *g = None;
                }
            }
        }
    }
}

#[cfg(all(windows, feature = "timing"))]
pub use file::{init, now_us, record};

// Off Windows only the host's portable tests include this file: no file there, whatever the feature.
#[cfg(not(all(windows, feature = "timing")))]
pub fn init(_prefix: &str) {}
#[cfg(not(all(windows, feature = "timing")))]
pub fn now_us() -> u64 {
    0
}
#[cfg(not(all(windows, feature = "timing")))]
pub fn record(_event: u32, _start_us: u64, _end_us: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_has_three_numeric_columns() {
        let l = format_line(3, 12, 4_000_000_000_000);
        assert!(l == "3\t12\t4000000000000\n");
        assert!(l.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
        assert!(l.matches('\t').count() == 2 && l.matches('\n').count() == 1 && l.ends_with('\n'));
        for ev in [EV_ACTIVATE, EV_LOAD, EV_KEY, EV_WAIT, EV_LAUNCHED, EV_IO_FAILED, EV_PASS, EV_HOST_APPCONTAINER, EV_HOST_PEAK, EV_CAND_UPDATE, EV_CAND_FIRST, EV_CAND_POS, EV_WARM, EV_WARM_FAILED, EV_KEY_SCHEME, EV_POLL, EV_RERANK_SHOWN, EV_KEY_PENDING, EV_RERANK_RUN, EV_RERANK_SETTING, EV_LEFT_CTX, EV_BUILD_MISMATCH, EV_DOC_APPLY_FAILED, EV_HOST_PRIO, EV_PENDING_KEY, EV_PRED_RUN, EV_PRED_SHOWN] {
            let l = format_line(ev, 0, u64::MAX);
            assert!(l.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
        }
    }

    #[test]
    fn host_prio_event_and_packing_are_r2_numeric() {
        assert_eq!(EV_HOST_PRIO, 80);
        // Win11 readback: NORMAL_PRIORITY_CLASS (0x20), MEMORY_PRIORITY_NORMAL (5), eco_ctrl=1, eco_state=0, eco_err=0.
        let (c1, c2) = pack_host_prio(0x20, 5, true, 1, 0, 0);
        assert_eq!(c1 & 0xFFFF_FFFF, 0x20);
        assert_eq!((c1 >> 32) & 0xFF, 5);
        assert_eq!((c1 >> 40) & 1, 1);
        assert_eq!(c2 & 0xFF, 1);
        assert_eq!((c2 >> 8) & 0xFF, 0);
        assert_eq!(c2 >> 16, 0);
        let l1 = format_line(EV_HOST_PRIO, c1, c2);
        assert!(l1.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
        assert_eq!(l1.matches('\t').count(), 2);
        assert_eq!(l1.matches('\n').count(), 1);
        assert!(l1.ends_with('\n'));

        // Win10 readback: ProcessPowerThrottling unsupported -> ERROR_INVALID_PARAMETER (87), mem_ok=false.
        let (c1_w10, c2_w10) = pack_host_prio(0x20, 0, false, 0, 0, 87);
        assert_eq!(c1_w10, 0x20);
        assert_eq!(c2_w10 >> 16, 87);
        let l2 = format_line(EV_HOST_PRIO, c1_w10, c2_w10);
        assert!(l2.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
        assert_eq!(l2, format!("80\t{c1_w10}\t{c2_w10}\n"));
    }

    #[test]
    fn doc_apply_failed_event_and_sites_are_r2_numeric() {
        assert_eq!(EV_DOC_APPLY_FAILED, 79);
        let sites = [
            doc_apply_site::KEY_DOWN,
            doc_apply_site::SET_ASCII,
            doc_apply_site::CAND_ACTION,
            doc_apply_site::POLL_REPLACE,
        ];
        assert_eq!(sites, [1, 2, 3, 4]);
        for site in sites {
            for hr in [0u64, 0x8000_4005u64, u32::MAX as u64] {
                let l = format_line(EV_DOC_APPLY_FAILED, site, hr);
                assert!(l.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
                assert_eq!(l.matches('\t').count(), 2);
                assert_eq!(l.matches('\n').count(), 1);
                assert!(l.ends_with('\n'));
                assert_eq!(l, format!("79\t{site}\t{hr}\n"));
            }
        }
    }

    #[test]
    fn pending_key_event_and_sites_are_r2_numeric() {
        assert_eq!(EV_PENDING_KEY, 81);
        assert_eq!(doc_apply_site::PENDING_REAP, 5);
        let tags = [
            pending_key_ev::ENTER,
            pending_key_ev::REAP_TIMER,
            pending_key_ev::REAP_NEXT_KEY,
            pending_key_ev::STILL_PENDING_EAT,
            pending_key_ev::ESC_ESCAPE,
            pending_key_ev::TIMEOUT_5S,
            pending_key_ev::BROKEN_OR_BAD,
            pending_key_ev::PICK_DISCARD,
            pending_key_ev::FOCUS_LATE,
        ];
        assert_eq!(tags, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        for tag in tags {
            for col2 in [0u64, 1, 796, 1460, 5_000] {
                let l = format_line(EV_PENDING_KEY, tag, col2);
                assert!(l.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
                assert_eq!(l.matches('\t').count(), 2);
                assert_eq!(l.matches('\n').count(), 1);
                assert!(l.ends_with('\n'));
                assert_eq!(l, format!("81\t{tag}\t{col2}\n"));
            }
        }
        let reap_line = format_line(EV_DOC_APPLY_FAILED, doc_apply_site::PENDING_REAP, 0x8000_4005);
        assert!(reap_line.bytes().all(|b| b.is_ascii_digit() || b == b'\t' || b == b'\n'));
    }
}
