//! In-memory bounded diagnostic ring buffers for `shanjie-host.exe` (WIN-W1 §1.3, W1-02).
//!
//! Zero disk I/O. Never records typed characters, composition text, commits, candidates or
//! client-supplied `app_id`. Process names come strictly from the host querying the verified
//! client PID via `QueryFullProcessImageNameW` and filtering the basename to `[A-Za-z0-9._-]`.
//!
//! R2: no struct holding diagnostic text derives `Debug`.

use shanjie_win_proto as proto;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

pub const ASCII_CAP: usize = 200;
pub const OTHER_CAP: usize = 800;
const BASENAME_MAX: usize = 128;

struct DiagState {
    enabled: bool,
    clear_gen: u64,
    startup_prio: Option<String>,
    ascii: VecDeque<String>,
    other: VecDeque<String>,
}

impl DiagState {
    const fn new() -> Self {
        Self { enabled: true, clear_gen: 0, startup_prio: None, ascii: VecDeque::new(), other: VecDeque::new() }
    }

    fn set_enabled(&mut self, on: bool) {
        if self.enabled != on {
            self.enabled = on;
            self.ascii.clear();
            self.other.clear();
            self.clear_gen = self.clear_gen.wrapping_add(1);
        }
    }

    fn push_other(&mut self, line: String) {
        if !self.enabled {
            return;
        }
        if self.other.len() >= OTHER_CAP {
            self.other.pop_front();
        }
        self.other.push_back(line);
    }

    fn push_ascii(&mut self, line: String) {
        if !self.enabled {
            return;
        }
        if self.ascii.len() >= ASCII_CAP {
            self.ascii.pop_front();
        }
        self.ascii.push_back(line);
    }

    fn export(&self) -> (u64, bool, Vec<u16>) {
        if !self.enabled || (self.startup_prio.is_none() && self.ascii.is_empty() && self.other.is_empty()) {
            return (self.clear_gen, true, Vec::new());
        }
        let mut out = String::with_capacity(1024);
        out.push_str("shanjie-host diag\n");
        if let Some(prio) = &self.startup_prio {
            out.push_str(prio);
            out.push('\n');
        }
        for line in &self.other {
            out.push_str(line);
            out.push('\n');
        }
        for line in &self.ascii {
            out.push_str(line);
            out.push('\n');
        }
        let mut utf16: Vec<u16> = Vec::with_capacity(out.len().min(proto::DIAG_MAX_UTF16));
        for ch in out.chars() {
            let safe = if ch == '\n' || !ch.is_control() { ch } else { '?' };
            let mut buf = [0u16; 2];
            let units = safe.encode_utf16(&mut buf);
            if utf16.len() + units.len() > proto::DIAG_MAX_UTF16 {
                break;
            }
            utf16.extend_from_slice(units);
        }
        if utf16.is_empty() {
            (self.clear_gen, true, Vec::new())
        } else {
            (self.clear_gen, false, utf16)
        }
    }
}

static DIAG: Mutex<DiagState> = Mutex::new(DiagState::new());

fn lock() -> std::sync::MutexGuard<'static, DiagState> {
    DIAG.lock().unwrap_or_else(PoisonError::into_inner)
}

fn uptime_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Initializes diagnostic logging state at host startup (clears buffers without bumping `clear_gen`).
pub fn init(enabled: bool) {
    let mut g = lock();
    g.enabled = enabled;
    g.ascii.clear();
    g.other.clear();
}

/// Toggles diagnostic logging. Any change in either direction immediately clears both ring buffers
/// and increments `clear_gen` (WIN-W1 §1.3, W1-02).
pub fn set_enabled(enabled: bool) {
    lock().set_enabled(enabled);
}

/// Extracts and sanitizes an executable basename to ASCII `[A-Za-z0-9._-]` (1..=128 chars; others `?`; empty `-`).
pub fn sanitize_basename(raw: &str) -> String {
    let leaf = raw.rsplit(['\\', '/']).next().unwrap_or("");
    if leaf.is_empty() {
        return "-".to_string();
    }
    let mut out = String::with_capacity(leaf.len().min(BASENAME_MAX));
    for ch in leaf.chars().take(BASENAME_MAX) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('?');
        }
    }
    if out.is_empty() {
        "-".to_string()
    } else {
        out
    }
}

/// Queries the executable basename of a verified non-zero PID from the OS (`"-"` on failure).
#[cfg(windows)]
pub fn process_basename(pid: Option<u32>) -> String {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

    let Some(pid) = pid.filter(|&p| p != 0) else {
        return "-".to_string();
    };
    // SAFETY: query-only process handle, closed below.
    let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return "-".to_string();
    };
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` UTF-16 code units.
    let ok = unsafe { QueryFullProcessImageNameW(proc_h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    // SAFETY: handle opened above.
    unsafe {
        let _ = CloseHandle(proc_h);
    }
    if !ok || len == 0 {
        return "-".to_string();
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    sanitize_basename(&path)
}

/// Records an app/connection switch using the host-verified sanitized process basename.
pub fn record_app_switch(basename: &str) {
    let clean = sanitize_basename(basename);
    let ms = uptime_ms();
    lock().push_other(format!("t={ms} event=app_switch app={clean}"));
}

/// Records a settings hot-reload event (numeric fields only, never user text).
pub fn record_settings_reload(config_gen: u64, key_scheme: u8, rerank: bool, w1_packs: u32, rebuild_ok: bool) {
    let ms = uptime_ms();
    lock().push_other(format!("t={ms} event=settings_reload gen={config_gen} scheme={key_scheme} rerank={} packs={w1_packs} rebuild_ok={}", u8::from(rerank), u8::from(rebuild_ok)));
}

/// Records a host-observed `T_SET_ASCII` toggle event (never records `interrupted` or typed text).
pub fn record_ascii(tag: &str) {
    let clean = sanitize_basename(tag);
    let ms = uptime_ms();
    lock().push_ascii(format!("t={ms} event=ascii tag={clean}"));
}

fn format_startup_priority(prio_class: u32, mem_prio: u32, mem_ok: bool, eco_ctrl: u32, eco_state: u32, eco_err: u32) -> String {
    let mem = if mem_ok { mem_prio.to_string() } else { "err".to_string() };
    let eco = if eco_err == 0 { format!("{eco_ctrl}:{eco_state}") } else { format!("e{eco_err}") };
    format!("prio pc=0x{prio_class:X} mem={mem} eco={eco}")
}

/// Records normalized startup CPU/memory/EcoQoS priority readback (static ASCII + numbers only, R2-safe).
pub fn set_startup_priority(prio_class: u32, mem_prio: u32, mem_ok: bool, eco_ctrl: u32, eco_state: u32, eco_err: u32) {
    let line = format_startup_priority(prio_class, mem_prio, mem_ok, eco_ctrl, eco_state, eco_err);
    lock().startup_prio = Some(line);
}

/// Exports the current diagnostic snapshot (`(clear_gen, empty, text_utf16)`).
pub fn export() -> (u64, bool, Vec<u16>) {
    lock().export()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_basename_enforces_whitelist_and_bounds() {
        assert_eq!(sanitize_basename(r"C:\Windows\System32\notepad.exe"), "notepad.exe");
        assert_eq!(sanitize_basename("/usr/bin/my_app-1.2"), "my_app-1.2");
        assert_eq!(sanitize_basename("C:\\Apps\\My App (中文)\\evil\nname.exe"), "evil?name.exe");
        assert_eq!(sanitize_basename("C:\\Apps\\bad name 中文\\t\t.exe"), "t?.exe");
        assert_eq!(sanitize_basename(r"C:\Apps\space name 中文.exe"), "space?name???.exe");
        assert_eq!(sanitize_basename(""), "-");
        assert_eq!(sanitize_basename(r"C:\trailing\"), "-");
        let long = "a".repeat(200);
        assert_eq!(sanitize_basename(&long).len(), BASENAME_MAX);
    }

    #[test]
    fn toggle_clears_buffers_and_bumps_clear_gen_both_directions() {
        let mut s = DiagState::new();
        assert_eq!(s.clear_gen, 0);
        s.push_other("t=1 event=app_switch app=notepad.exe".into());
        s.push_ascii("t=2 event=ascii tag=ascii_on".into());
        let (g0, empty0, text0) = s.export();
        assert_eq!(g0, 0);
        assert!(!empty0);
        assert!(proto::diag_text_ok(&text0));

        // Same state is a no-op.
        s.set_enabled(true);
        assert_eq!(s.clear_gen, 0);
        assert!(!s.other.is_empty());

        // true -> false clears and increments clear_gen.
        s.set_enabled(false);
        assert_eq!(s.clear_gen, 1);
        assert!(s.other.is_empty() && s.ascii.is_empty());
        let (g1, empty1, text1) = s.export();
        assert_eq!(g1, 1);
        assert!(empty1 && text1.is_empty());
        // Pushing while disabled drops events.
        s.push_other("ignored".into());
        assert!(s.other.is_empty());

        // false -> true ALSO clears and increments clear_gen.
        s.set_enabled(true);
        assert_eq!(s.clear_gen, 2);
        let (g2, empty2, text2) = s.export();
        assert_eq!(g2, 2);
        assert!(empty2 && text2.is_empty());
    }

    #[test]
    fn ring_buffers_are_bounded() {
        let mut s = DiagState::new();
        for i in 0..(OTHER_CAP + 50) {
            s.push_other(format!("other-{i}"));
        }
        for i in 0..(ASCII_CAP + 50) {
            s.push_ascii(format!("ascii-{i}"));
        }
        assert_eq!(s.other.len(), OTHER_CAP);
        assert_eq!(s.ascii.len(), ASCII_CAP);
        assert_eq!(s.other.front().unwrap(), "other-50");
        assert_eq!(s.ascii.front().unwrap(), "ascii-50");
        let (_, empty, text) = s.export();
        assert!(!empty && text.len() <= proto::DIAG_MAX_UTF16 && proto::diag_text_ok(&text));
    }

    #[test]
    fn startup_prio_passes_diag_text_ok_and_respects_enabled() {
        let mut s = DiagState::new();
        s.startup_prio = Some(format_startup_priority(0x20, 5, true, 1, 0, 0));
        s.push_other("t=1 event=app_switch app=notepad.exe".into());
        let (g0, empty0, text0) = s.export();
        assert_eq!(g0, 0);
        assert!(!empty0);
        assert!(proto::diag_text_ok(&text0));
        let rendered = String::from_utf16_lossy(&text0);
        assert!(rendered.starts_with("shanjie-host diag\nprio pc=0x20 mem=5 eco=1:0\nt=1 event=app_switch app=notepad.exe\n"));

        // Disabled state hides startup_prio too without clearing it.
        s.set_enabled(false);
        let (g1, empty1, text1) = s.export();
        assert_eq!(g1, 1);
        assert!(empty1 && text1.is_empty());

        // Re-enabling preserves startup_prio even though ring buffers were cleared.
        s.set_enabled(true);
        let (g2, empty2, text2) = s.export();
        assert_eq!(g2, 2);
        assert!(!empty2);
        assert!(proto::diag_text_ok(&text2));
        let rendered2 = String::from_utf16_lossy(&text2);
        assert_eq!(rendered2, "shanjie-host diag\nprio pc=0x20 mem=5 eco=1:0\n");

        // Win10 readback error formatting is also valid diag text.
        s.startup_prio = Some(format_startup_priority(0x20, 0, false, 0, 0, 87));
        let (_, empty3, text3) = s.export();
        assert!(!empty3 && proto::diag_text_ok(&text3));
        assert_eq!(String::from_utf16_lossy(&text3), "shanjie-host diag\nprio pc=0x20 mem=err eco=e87\n");
    }
}
