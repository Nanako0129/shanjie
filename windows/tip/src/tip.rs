//! The text service object (docs/spec/windows-tip.md §3.5): activation, the key sink, the focus sinks and the composition sink.
//! One instance per UI thread. The core, in the resident host, decides what a key does (`client` carries it there and back,
//! docs/spec/windows-tip.md §5); this file maps keys in, applies the answer to the document (`doc`), and ends compositions in time.
//!
//! The semantic rerank (docs/spec/windows-tip.md §5.4): the host computes it off the key path and never pushes it. While an answer says something is pending, a thread timer
//! (`poll_timer`, every `poll::TICK_MS` = `USER_TIMER_MINIMUM` = 10 ms, on this UI thread's message loop) asks for an asynchronous edit session on the composition's context; inside it the host is
//! asked and the snapshot written (`poll::Poller` holds the rules, `PollSession` is its view of TSF and the pipe).
#[cfg(windows)]
use crate::appinfo;
#[cfg(windows)]
use crate::cand;
use crate::cjk_spacing;
#[cfg(windows)]
use crate::cjk_spacing::LastCharKind;
use crate::client::{self, PeekPending, ReapResult, Reply};
#[cfg(windows)]
use crate::display::{DisplayEnum, DisplayInfo};
#[cfg(windows)]
use crate::doc::{self, Comp, CompSlot};
#[cfg(windows)]
use crate::guard;
#[cfg(windows)]
use crate::guids::{CLSID_SHANJIE, DISPLAY_ATTR_ACTIVE, DISPLAY_ATTR_COMPOSING, LANGID_ZH_TW, PROFILE_SHANJIE};
use crate::keys::{self, map_key, may_eat, may_eat_either, Key, Mods};
#[cfg(windows)]
use crate::langbar::{self, LangBarButton, LearningPause};
#[cfg(windows)]
use crate::leftctx;
#[cfg(windows)]
use crate::modehint;
#[cfg(windows)]
use crate::poll::{self, ApplyEffect, Asked, Poller, Presentation, WriteOutcome};
use crate::poll::RowAction;
use crate::timing;
#[cfg(windows)]
use crate::token;
use shanjie_win_proto::ClientConfig;
use shanjie_win_proto::Out;
#[cfg(windows)]
use std::cell::{Cell, RefCell};
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::rc::Rc;
#[cfg(windows)]
use std::sync::atomic::Ordering;
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};
#[cfg(windows)]
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::core::{BOOL, BSTR, PCWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, E_ACCESSDENIED, E_INVALIDARG, E_NOINTERFACE, FALSE, HANDLE, HWND, LPARAM, WPARAM};
#[cfg(windows)]
use windows::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
#[cfg(windows)]
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
#[cfg(windows)]
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetCurrentThreadId, InitializeProcThreadAttributeList, OpenProcessToken, UpdateProcThreadAttribute,
    CREATE_BREAKAWAY_FROM_JOB, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, STARTUPINFOEXW, STARTUPINFOW,
};
#[cfg(windows)]
use windows::Win32::System::Variant::VARIANT;
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
#[cfg(windows)]
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, IEnumTfDisplayAttributeInfo, ITfCategoryMgr, ITfCompartmentMgr, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext, ITfDisplayAttributeInfo,
    ITfDisplayAttributeProvider, ITfDisplayAttributeProvider_Impl, ITfDocumentMgr, ITfFnConfigure, ITfFnConfigure_Impl, ITfFunction, ITfFunctionProvider, ITfFunctionProvider_Impl,
    ITfFunction_Impl, ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfLangBarItem, ITfLangBarItemButton, ITfLangBarItemMgr, ITfSource, ITfTextInputProcessorEx,
    ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl, ITfThreadFocusSink, ITfThreadFocusSink_Impl, ITfThreadMgr, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl, ITfUIElementMgr,
    GUID_COMPARTMENT_EMPTYCONTEXT, GUID_COMPARTMENT_KEYBOARD_DISABLED, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, GUID_PROP_ATTRIBUTE, TF_TMAE_SECUREMODE,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow, KillTimer, SetTimer, USER_TIMER_MINIMUM};
#[cfg(windows)]
use windows_core::{implement, ComObject, Error, IUnknown, IUnknownImpl, Interface, Ref, Result, GUID};

/// Win32 `CreateProcessW` flag values and `ERROR_ACCESS_DENIED`, kept portable so cross-platform unit tests
/// exercise the primary/fallback flag contract on Linux and Windows in CI (and macOS locally).
const FLAG_CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
const FLAG_CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const FLAG_EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
const WIN32_ERROR_ACCESS_DENIED: u32 = 5;

#[cfg(windows)]
const _: () = {
    assert!(FLAG_CREATE_UNICODE_ENVIRONMENT == CREATE_UNICODE_ENVIRONMENT.0);
    assert!(FLAG_CREATE_BREAKAWAY_FROM_JOB == CREATE_BREAKAWAY_FROM_JOB.0);
    assert!(FLAG_EXTENDED_STARTUPINFO_PRESENT == EXTENDED_STARTUPINFO_PRESENT.0);
    assert!(WIN32_ERROR_ACCESS_DENIED == ERROR_ACCESS_DENIED.0);
};

/// Computes the primary `CreateProcessW` flags for launching `shanjie-settings.exe`:
/// always `CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB`, plus
/// `EXTENDED_STARTUPINFO_PRESENT` when the caller has package identity (to attach
/// `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY = PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE`).
pub(crate) const fn settings_launch_flags(packaged: bool) -> u32 {
    let base = FLAG_CREATE_UNICODE_ENVIRONMENT | FLAG_CREATE_BREAKAWAY_FROM_JOB;
    if packaged {
        base | FLAG_EXTENDED_STARTUPINFO_PRESENT
    } else {
        base
    }
}

/// Computes fallback `CreateProcessW` flags when the primary launch fails with `last_err`.
///
/// Only `ERROR_ACCESS_DENIED` (5) — returned when the caller lives in a Job Object without
/// `JOB_OBJECT_LIMIT_BREAKAWAY_OK` — triggers a single retry with `CREATE_BREAKAWAY_FROM_JOB`
/// stripped while preserving `CREATE_UNICODE_ENVIRONMENT` (and `EXTENDED_STARTUPINFO_PRESENT`
/// when `packaged`). Every other error code returns `None` (no retry).
pub(crate) const fn settings_launch_fallback_flags(packaged: bool, last_err: u32) -> Option<u32> {
    if last_err != WIN32_ERROR_ACCESS_DENIED {
        return None;
    }
    Some(settings_launch_flags(packaged) & !FLAG_CREATE_BREAKAWAY_FROM_JOB)
}

/// Returns the printable ASCII character to insert directly when `OnTestKeyDown` already claimed
/// the key (`composing_before == true`) and the core returned without handling the key itself
/// (`!out.handled && out.preedit.is_empty() && out.candidate_selected < 0`, e.g. Rule 21), so
/// IMM32/CUAS hosts do not swallow `VK_PROCESSKEY`.
pub(crate) fn passthrough_commit_char(composing_before: bool, out: &Out, vk: u32, mods: Mods) -> Option<char> {
    if composing_before && !out.core_error && !out.handled && out.preedit.is_empty() && out.candidate_selected < 0 {
        keys::passthrough_ascii(vk, mods)
    } else {
        None
    }
}

/// Single in-flight key metadata held while `PendingKey` recovery waits for `Out(N)` (R2: zeroed on drop; never copied or stored as history).
#[derive(PartialEq, Eq)]
pub(crate) struct PendingKeyMeta {
    pub vk: u32,
    pub mods: u32,
    pub composing_before: bool,
    pub t_start_us: u64,
}

impl Drop for PendingKeyMeta {
    fn drop(&mut self) {
        // SAFETY: aligned mutable references to own fields; volatile writes + SeqCst compiler fence prevent dead-store elimination (R2).
        unsafe {
            std::ptr::write_volatile(&mut self.vk, 0);
            std::ptr::write_volatile(&mut self.mods, 0);
            std::ptr::write_volatile(&mut self.composing_before, false);
            std::ptr::write_volatile(&mut self.t_start_us, 0);
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

pub(crate) fn mods_to_bits(m: Mods) -> u32 {
    u32::from(m.shift)
        | (u32::from(m.ctrl) << 1)
        | (u32::from(m.alt) << 2)
        | (u32::from(m.win) << 3)
        | (u32::from(m.caps) << 4)
}

pub(crate) fn bits_to_mods(bits: u32) -> Mods {
    Mods {
        shift: bits & (1 << 0) != 0,
        ctrl: bits & (1 << 1) != 0,
        alt: bits & (1 << 2) != 0,
        win: bits & (1 << 3) != 0,
        caps: bits & (1 << 4) != 0,
    }
}

#[cfg(any(windows, test))]
pub(crate) fn empty_out() -> Out {
    Out {
        config_gen: 0,
        ran: true,
        core_error: false,
        took_over: false,
        handled: true,
        pending: false,
        pred_pending: false,
        commit: Vec::new(),
        preedit: Vec::new(),
        cursor_utf16: 0,
        candidate_selected: -1,
        candidate_first: 0,
        candidate_total: 0,
        candidate_vertical: 0,
        candidate_columns: 0,
        english_run_utf16_start: 0,
        english_run_utf16_len: 0,
        active_span_utf16_start: 0,
        active_span_utf16_len: 0,
        candidates: Vec::new(),
    }
}

pub(crate) struct KeyApplied<S> {
    pub ran: bool,
    pub eaten: bool,
    pub page_keys_open: bool,
    pub sel_open: bool,
    pub action: RowAction<S>,
    pub pending: bool,
    pub pred_pending: bool,
    pub t_out: u64,
}

pub(crate) trait PendingKeySessionPort<S> {
    fn take_pending_meta(&mut self) -> Option<PendingKeyMeta>;
    fn set_pending_meta(&mut self, meta: PendingKeyMeta);
    fn has_comp(&self) -> bool;
    fn live_page_keys_open(&self) -> bool;
    fn live_sel_open(&self) -> bool;
    fn reset_last_char_kind(&mut self);
    fn end_stale_comp(&mut self);
    fn end_comp_on_apply_err(&mut self);
    fn release_host(&mut self);
    fn doc_apply(&mut self, out: &Out) -> std::result::Result<(), u32>;
    fn doc_apply_empty_escape(&mut self) -> bool;
    fn insert_passthrough_ascii(&mut self, ch: char, vk: u32, mods: Mods) -> bool;
    fn note_unhandled_passthrough(&mut self, vk: u32, mods: Mods);
    fn update_last_preedit(&mut self, out: &Out);
    fn capture_ui_action(&mut self, out: &Out, t_out: u64) -> RowAction<S>;
    fn now_us(&self) -> u64;
    fn record_timing(&mut self, event: u32, a: u64, b: u64);
    fn reap_pending_key(&mut self, wait_ms: Option<u64>) -> ReapResult;
    fn escape_pending_key(&mut self);
    fn ascii_on_cfg(&self) -> bool;
    fn allows_left_context_for(&self, k: Key) -> bool;
    fn sample_allow_learning(&mut self) -> bool;
    fn read_left_context(&mut self) -> Vec<u16>;
    fn send_key(&mut self, k: Key, composing: bool, allow_learning: bool, left_context: Vec<u16>) -> Reply;
}

pub(crate) fn apply_key_out_port<S, P: PendingKeySessionPort<S>>(
    port: &mut P,
    meta: PendingKeyMeta,
    out: &Out,
    t_out: u64,
    apply_site: u64,
) -> std::result::Result<KeyApplied<S>, ()> {
    if out.took_over {
        port.reset_last_char_kind();
        port.end_stale_comp();
    }
    if out.core_error {
        return Ok(KeyApplied {
            ran: true,
            eaten: false,
            page_keys_open: false,
            sel_open: false,
            action: RowAction::Hide,
            pending: false,
            pred_pending: false,
            t_out,
        });
    }
    if let Err(hr) = port.doc_apply(out) {
        port.record_timing(timing::EV_DOC_APPLY_FAILED, apply_site, u64::from(hr));
        port.reset_last_char_kind();
        port.end_comp_on_apply_err();
        port.release_host();
        return Err(());
    }
    let mods = bits_to_mods(meta.mods);
    let eaten = if let Some(ch) = passthrough_commit_char(meta.composing_before, out, meta.vk, mods) {
        port.insert_passthrough_ascii(ch, meta.vk, mods)
    } else {
        if !out.handled {
            port.note_unhandled_passthrough(meta.vk, mods);
        }
        out.handled
    };
    port.update_last_preedit(out);
    let page_keys_open = keys::page_keys_open(out);
    let sel_open = out.candidate_selected >= 0;
    let action = port.capture_ui_action(out, t_out);
    Ok(KeyApplied {
        ran: true,
        eaten,
        page_keys_open,
        sel_open,
        action,
        pending: out.pending,
        pred_pending: out.pred_pending,
        t_out,
    })
}

pub(crate) enum TimerReapOutcome<S> {
    Applied(KeyApplied<S>),
    StillPending,
    Failed,
    ApplyFailed,
    NoPending,
}

pub(crate) fn process_pending_timer_reap<S, P: PendingKeySessionPort<S>>(port: &mut P) -> TimerReapOutcome<S> {
    match port.reap_pending_key(None) {
        ReapResult::NoPending => {
            let _ = port.take_pending_meta();
            TimerReapOutcome::NoPending
        }
        ReapResult::StillPending => TimerReapOutcome::StillPending,
        ReapResult::Failed { .. } => {
            let _ = port.take_pending_meta();
            port.reset_last_char_kind();
            port.end_stale_comp();
            TimerReapOutcome::Failed
        }
        ReapResult::Out(out_n) => {
            let t_out = port.now_us();
            let meta = port.take_pending_meta().unwrap_or(PendingKeyMeta {
                vk: 0,
                mods: 0,
                composing_before: true,
                t_start_us: t_out,
            });
            let t_start_us = meta.t_start_us;
            match apply_key_out_port(port, meta, &out_n, t_out, timing::doc_apply_site::PENDING_REAP) {
                Ok(applied) => {
                    port.record_timing(timing::EV_KEY, t_start_us, port.now_us());
                    TimerReapOutcome::Applied(applied)
                }
                Err(()) => TimerReapOutcome::ApplyFailed,
            }
        }
    }
}

pub(crate) fn process_pending_escape<S, P: PendingKeySessionPort<S>>(port: &mut P) -> bool {
    port.escape_pending_key();
    let _ = port.take_pending_meta();
    let ok = port.doc_apply_empty_escape();
    port.reset_last_char_kind();
    ok
}

pub(crate) enum NextKeyOutcome<S> {
    Applied { applied: KeyApplied<S>, emit_ev_key: bool },
    EnteredPendingWithUi(KeyApplied<S>),
    EnteredPendingKeepUi,
    KeepStillPending,
    Aborted { eaten: bool },
    Passthrough,
}

pub(crate) fn process_next_key_during_pending<S, P: PendingKeySessionPort<S>>(
    port: &mut P,
    vk: u32,
    mods: Mods,
    ascii_mode: bool,
    t0_us: u64,
) -> NextKeyOutcome<S> {
    let outcome_n = match port.reap_pending_key(Some(client::REPLY_MS)) {
        ReapResult::Failed { .. } => {
            let _ = port.take_pending_meta();
            port.reset_last_char_kind();
            port.end_stale_comp();
            return NextKeyOutcome::Aborted { eaten: true };
        }
        ReapResult::StillPending => return NextKeyOutcome::KeepStillPending,
        ReapResult::NoPending => {
            let _ = port.take_pending_meta();
            None
        }
        ReapResult::Out(out_n) => {
            let t_out_n = port.now_us();
            let meta_n = port.take_pending_meta().unwrap_or(PendingKeyMeta {
                vk: 0,
                mods: 0,
                composing_before: true,
                t_start_us: t_out_n,
            });
            let t_start_us = meta_n.t_start_us;
            match apply_key_out_port(port, meta_n, &out_n, t_out_n, timing::doc_apply_site::PENDING_REAP) {
                Ok(applied_n) => {
                    port.record_timing(timing::EV_KEY, t_start_us, t_out_n);
                    Some(applied_n)
                }
                Err(()) => return NextKeyOutcome::Aborted { eaten: true },
            }
        }
    };

    let composing_after = port.has_comp();
    let (page_keys_after, sel_after) = match &outcome_n {
        Some(a) => (a.page_keys_open, a.sel_open),
        None => (port.live_page_keys_open(), port.live_sel_open()),
    };
    let composing_or_sel_after = composing_after || sel_after;

    if ascii_mode && !composing_after {
        let eaten = if let Some(ch) = keys::passthrough_ascii(vk, mods) {
            port.insert_passthrough_ascii(ch, vk, mods)
        } else {
            port.note_unhandled_passthrough(vk, mods);
            false
        };
        return match outcome_n {
            Some(mut a) => {
                a.eaten = eaten;
                NextKeyOutcome::Applied { applied: a, emit_ev_key: false }
            }
            None => NextKeyOutcome::Aborted { eaten },
        };
    }

    let Some(raw_k2) = keys::map_key(vk, mods, page_keys_after) else {
        return match outcome_n {
            Some(mut a) => {
                a.eaten = true;
                NextKeyOutcome::Applied { applied: a, emit_ev_key: false }
            }
            None => NextKeyOutcome::Passthrough,
        };
    };

    let k2 = if ascii_mode && composing_or_sel_after && port.ascii_on_cfg() {
        keys::translate_ascii_composing(raw_k2)
    } else {
        raw_k2
    };
    let allow_learning = port.sample_allow_learning();
    let left_context = if !composing_after && !sel_after && port.allows_left_context_for(k2) {
        port.read_left_context()
    } else {
        Vec::new()
    };

    // OnTestKeyDown already claimed K+1 while the pre-Out(N) composition was open (`outcome_n.is_some()`),
    // so if Out(N) ended composition and K+1 is an S0-unhandled printable ASCII key, Rule 21 must insert it
    // instead of letting IMM32/CUAS swallow VK_PROCESSKEY.
    let k1_claimed_composing = composing_or_sel_after || outcome_n.is_some();

    match port.send_key(k2, composing_after, allow_learning, left_context) {
        Reply::Out(out_k1) => {
            let t_out_k1 = port.now_us();
            let meta_k1 = PendingKeyMeta {
                vk,
                mods: mods_to_bits(mods),
                composing_before: k1_claimed_composing,
                t_start_us: t0_us,
            };
            match apply_key_out_port(port, meta_k1, &out_k1, t_out_k1, timing::doc_apply_site::KEY_DOWN) {
                Ok(applied_k1) => NextKeyOutcome::Applied { applied: applied_k1, emit_ev_key: true },
                Err(()) => NextKeyOutcome::Aborted { eaten: false },
            }
        }
        Reply::Pending => {
            port.set_pending_meta(PendingKeyMeta {
                vk,
                mods: mods_to_bits(mods),
                // Entering PendingKey returns Ok(true) (pfEaten = TRUE) from OnKeyDown, so deferred reap
                // must treat the key as claimed when checking Rule 21 printable-ASCII passthrough.
                composing_before: true,
                t_start_us: t0_us,
            });
            match outcome_n {
                Some(a) => NextKeyOutcome::EnteredPendingWithUi(a),
                None => NextKeyOutcome::EnteredPendingKeepUi,
            }
        }
        Reply::Pass => {
            port.reset_last_char_kind();
            port.end_stale_comp();
            NextKeyOutcome::Aborted { eaten: composing_or_sel_after }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CandPendingAction {
    WaitingDiscard,
    NeedReapSession,
    Proceed,
}

pub(crate) fn classify_cand_action_pending(peek: PeekPending) -> CandPendingAction {
    match peek {
        PeekPending::None => CandPendingAction::Proceed,
        PeekPending::Waiting => CandPendingAction::WaitingDiscard,
        PeekPending::Ready | PeekPending::Expired | PeekPending::Broken => CandPendingAction::NeedReapSession,
    }
}

pub(crate) fn should_ignore_langbar_ascii_toggle(active: bool, blocked: bool, keyboard_open: bool, has_pending_key: bool) -> bool {
    !active || blocked || !keyboard_open || has_pending_key
}

/// Pure `OnTestKeyDown` decision after context/keyboard-open gates (R2: no `Debug` because variant carries `Key`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestKeyDecision {
    Eat,
    NeedReadyCheck(Key),
    PassKeepKind,
    PassUpdateKind,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decide_test_key_down(
    vk: u32,
    mods: Mods,
    has_comp: bool,
    window: bool,
    page_keys_open: bool,
    has_pending_key: bool,
    ascii_mode: bool,
    cjk_spacing_han: bool,
    live_cfg: Option<ClientConfig>,
) -> TestKeyDecision {
    if has_pending_key && vk == 0x1B && !mods.alt && !mods.win && !mods.ctrl {
        return TestKeyDecision::Eat;
    }
    let composing = has_comp || window || has_pending_key;
    if ascii_mode && !composing {
        if cjk_spacing_han && cjk_spacing::strict_ascii_alnum(vk, mods).is_some() {
            return TestKeyDecision::Eat;
        }
        return TestKeyDecision::PassUpdateKind;
    }
    let Some(k) = map_key(vk, mods, page_keys_open || has_pending_key) else {
        return if composing { TestKeyDecision::PassKeepKind } else { TestKeyDecision::PassUpdateKind };
    };
    let eat = if composing {
        may_eat(&ClientConfig::default(), true, window, k)
    } else {
        match live_cfg {
            Some(cfg) => may_eat(&cfg, false, false, k),
            None => may_eat_either(k),
        }
    };
    if eat && !composing {
        TestKeyDecision::NeedReadyCheck(k)
    } else if eat {
        TestKeyDecision::Eat
    } else if composing {
        TestKeyDecision::PassKeepKind
    } else {
        TestKeyDecision::PassUpdateKind
    }
}

pub(crate) trait FocusTransferPort {
    fn clear_pending_meta(&mut self);
    fn transfer_pending_to_late(&mut self);
    fn release_host(&mut self, ctx: u64);
}

pub(crate) fn process_focus_transfer<P: FocusTransferPort>(port: &mut P, release_ctx: Option<u64>) {
    port.clear_pending_meta();
    port.transfer_pending_to_late();
    if let Some(ctx) = release_ctx {
        port.release_host(ctx);
    }
}

/// `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE` (`WinBase.h`): breaks a packaged Medium caller's child out of the MSIX container.
#[cfg(windows)]
const PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE: u32 = 4;
#[cfg(windows)]
const SHOW_RATE_LIMIT: Duration = Duration::from_secs(2);
#[cfg(windows)]
static LAST_SHOW: Mutex<Option<Instant>> = Mutex::new(None);

#[cfg(windows)]
#[implement(
    ITfTextInputProcessorEx,
    ITfThreadMgrEventSink,
    ITfThreadFocusSink,
    ITfKeyEventSink,
    ITfCompositionSink,
    ITfDisplayAttributeProvider,
    ITfFunctionProvider,
    ITfFnConfigure
)]
pub struct TextService {
    tid: Cell<u32>,
    thread_mgr: RefCell<Option<ITfThreadMgr>>,
    /// False before `ActivateEx`, after `Deactivate`, and in secure mode: the TIP does nothing.
    active: Cell<bool>,
    key_sink_on: Cell<bool>,
    mgr_cookie: Cell<Option<u32>>,
    focus_cookie: Cell<Option<u32>>,
    /// `TfGuidAtom` of the composition's dashed underline attribute (`DISPLAY_ATTR_COMPOSING`).
    atom: Cell<u32>,
    /// `TfGuidAtom` of the active word/span or English-run highlight attribute (`DISPLAY_ATTR_ACTIVE`).
    atom_active: Cell<u32>,
    /// The composition this instance opened (each instance ends its own, docs/spec/windows-tip.md §3.8).
    comp: CompSlot,
    /// Last applied `(preedit, cursor_utf16, highlight_span)` for distinguishing rerank/resegmentation changes from passive prediction updates.
    last_preedit: RefCell<(Vec<u16>, u32, Option<(u32, u32)>)>,
    /// `candidate_vertical == 1 && candidate_selected >= 0`: ONLY flag passed to `keys::map_key` for `VK_PRIOR`/`VK_NEXT`.
    page_keys_open: Cell<bool>,
    /// `candidate_selected >= 0`: passed to `poller.tick` and `may_eat` (covers candidate window and entered prediction row).
    sel_open: Cell<bool>,
    /// Document managers this thread has already focused: the keyboard is opened only the first time each one gets focus, so a state
    /// the user changed later (for example Ctrl+Space in that window) is kept. Holding the references keeps their addresses unique;
    /// a manager is removed when TSF uninitialises it (`OnUninitDocumentMgr`), and the list is cleared on Deactivate.
    seen_dims: RefCell<Vec<ITfDocumentMgr>>,
    /// Document managers currently in per-document ASCII mode (toggled via taskbar `OnClick`).
    /// Cleaned on `OnUninitDocumentMgr` / `Deactivate`.
    ascii_dims: RefCell<Vec<ITfDocumentMgr>>,
    /// Most recently focused document manager on this thread: fallback when taskbar `OnClick` / `InitMenu` steals focus (§1.1).
    last_focus_dim: RefCell<Option<ITfDocumentMgr>>,
    /// Cached per-field privacy verdict from the latest key in the current focus; cleared on focus change / Deactivate.
    last_field_sensitive: Cell<bool>,
    /// Native TSF taskbar input-indicator button (`GUID_LBI_INPUTMODE`, WIN-W12).
    langbar: RefCell<Option<ComObject<LangBarButton>>>,
    /// Memory-only previous-character category for `CjkSpacing` (strictly zero TSF `GetText` calls).
    last_char_kind: Cell<LastCharKind>,
    /// When to ask the host for the rerank / prediction of the open composition (docs/spec/windows-tip.md §5.4).
    poller: RefCell<Poller>,
    /// Generation-guarded UI presentation queue + 100 ms inertia state (WIN-W2 §1.3, WIN-W3 §1.3).
    presentation: RefCell<Presentation<PopupShow>>,
    /// Single in-flight key metadata while `PendingKey` waits for late `Out(N)` (zeroed on drop; never stores keystroke history).
    pending_key_meta: RefCell<Option<PendingKeyMeta>>,
    /// Context associated with an in-flight `PendingKey`, enabling async reap, new-comp creation, and focus `Release` when `comp` is `None`.
    pending_ctx: RefCell<Option<ITfContext>>,
}

#[cfg(windows)]
thread_local! {
    /// The poll timer of this UI thread and the instance it asks for (one text service per thread): set exactly while the instance's poller is armed.
    static POLLING: RefCell<Option<(usize, ComObject<TextService>)>> = const { RefCell::new(None) };
    /// UI thread one-shot timer for deferred presentation from `PollSession` (`SetTimer(None, ...)`, works before any `HWND` exists).
    static PRESENT_TIMER: RefCell<Option<(usize, ComObject<TextService>)>> = const { RefCell::new(None) };
    /// UI thread one-shot 100 ms timer for hiding a retained inert passive prediction row.
    static INERTIA_TIMER: RefCell<Option<(usize, ComObject<TextService>)>> = const { RefCell::new(None) };
}

/// `poll.rs` is built on every platform and cannot name the Win32 constant; this keeps `TICK_MS` equal to the shortest interval `SetTimer` honours.
#[cfg(windows)]
const _: () = assert!(poll::TICK_MS == USER_TIMER_MINIMUM);

/// The poll timer (a thread timer: it runs on this UI thread, from the host app's message loop, never inside a key's exchange). A timer whose instance is
/// gone is killed.
#[cfg(windows)]
unsafe extern "system" fn poll_timer(_hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    guard::run(
        (),
        || {
            let svc = POLLING.try_with(|cell| cell.try_borrow().ok().and_then(|slot| slot.as_ref().filter(|(timer, _)| *timer == id).map(|(_, svc)| svc.clone()))).ok().flatten();
            match svc {
                Some(svc) => svc.poll_tick(),
                // SAFETY: a timer of this thread.
                None => unsafe {
                    let _ = KillTimer(None, id);
                },
            }
        },
        || {},
    );
}

#[cfg(windows)]
unsafe extern "system" fn present_timer(_hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    guard::run(
        (),
        || {
            // SAFETY: a timer of this thread.
            unsafe {
                let _ = KillTimer(None, id);
            }
            let svc = PRESENT_TIMER
                .try_with(|cell| {
                    cell.try_borrow_mut().ok().and_then(|mut slot| {
                        if slot.as_ref().is_some_and(|(timer, _)| *timer == id) {
                            slot.take().map(|(_, svc)| svc)
                        } else {
                            None
                        }
                    })
                })
                .ok()
                .flatten();
            if let Some(svc) = svc {
                svc.flush_presentation();
            }
        },
        || {},
    );
}

#[cfg(windows)]
unsafe extern "system" fn inertia_timer(_hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    guard::run(
        (),
        || {
            // SAFETY: a timer of this thread.
            unsafe {
                let _ = KillTimer(None, id);
            }
            let svc = INERTIA_TIMER
                .try_with(|cell| {
                    cell.try_borrow_mut().ok().and_then(|mut slot| {
                        if slot.as_ref().is_some_and(|(timer, _)| *timer == id) {
                            slot.take().map(|(_, svc)| svc)
                        } else {
                            None
                        }
                    })
                })
                .ok()
                .flatten();
            if let Some(svc) = svc {
                svc.check_inertia();
            }
        },
        || {},
    );
}

/// What one asynchronous edit session of the poll timer sees of TSF and the pipe (`poll::Port`).
#[cfg(windows)]
struct PollSession<'a> {
    ec: u32,
    svc: &'a TextService_Impl,
    expected_ui_gen: u64,
    t_out: Cell<u64>,
}

#[cfg(windows)]
impl poll::Port for PollSession<'_> {
    fn comp(&self) -> Option<usize> {
        self.svc.comp.borrow().as_ref().map(|c| c.composition.as_raw() as usize)
    }
    fn now_us(&self) -> u64 {
        timing::now_us()
    }
    fn ask(&mut self, acked: u64) -> Asked {
        let ctx = self.svc.comp.borrow().as_ref().map(|c| ctx_id(&c.ctx));
        let asked = match ctx {
            Some(ctx) => client::poll(ctx, acked),
            None => Asked::Idle { pending: false, pred_pending: false },
        };
        self.t_out.set(timing::now_us());
        asked
    }
    fn write(&mut self, out: &Out) -> WriteOutcome {
        let Some(c) = self.svc.comp.borrow().clone() else {
            return WriteOutcome::Failed;
        };
        let hl = doc::highlight_span(out);
        let changed = {
            let prev = self.svc.last_preedit.borrow();
            prev.0 != out.preedit || prev.1 != out.cursor_utf16 || prev.2 != hl
        };
        if !changed {
            return WriteOutcome::Unchanged;
        }
        if let Err(e) = doc::apply_snapshot(self.ec, &c, self.svc.atoms(), out) {
            timing::record(timing::EV_DOC_APPLY_FAILED, timing::doc_apply_site::POLL_REPLACE, e.code().0 as u32 as u64);
            return WriteOutcome::Failed;
        }
        *self.svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, hl);
        WriteOutcome::Changed
    }
    fn on_snapshot(&mut self, out: &Out) {
        self.svc.page_keys_open.set(keys::page_keys_open(out));
        self.svc.sel_open.set(out.candidate_selected >= 0);
        let action = match self.svc.comp.borrow().as_ref() {
            Some(c) => capture_action(self.ec, &c.ctx, &self.svc.comp, out, self.t_out.get(), false),
            None => poll::row_action_for(out, None),
        };
        self.svc.schedule_poll_action(self.expected_ui_gen, action);
    }
    fn on_idle(&mut self, pred_pending: bool) {
        if !pred_pending && cand::is_waiting() {
            self.svc.schedule_poll_action(self.expected_ui_gen, RowAction::Hide);
        }
    }
    /// docs/spec/windows-tip.md §5.6, first row: the composition ends here (underline off, the text stays) and the connection closes, so the host drops its side too.
    fn give_up(&mut self) {
        let open = self.svc.comp.borrow_mut().take();
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        if let Some(c) = open {
            let _ = doc::end_composition(self.ec, &c);
        }
        client::close();
        self.svc.page_keys_open.set(false);
        self.svc.sel_open.set(false);
        self.svc.last_char_kind.set(LastCharKind::Unknown);
        self.svc.invalidate_presentation();
        self.svc.kill_inertia_timer();
        if let Ok(mut pr) = self.svc.presentation.try_borrow_mut() {
            pr.clear_inertia();
        }
        cand::hide_later();
    }
    fn record(&mut self, event: u32, a: u64, b: u64) {
        timing::record(event, a, b);
    }
}

#[cfg(windows)]
impl TextService {
    pub fn new() -> Self {
        crate::dll::OBJECTS.fetch_add(1, Ordering::AcqRel);
        Self {
            tid: Cell::new(0),
            thread_mgr: RefCell::new(None),
            active: Cell::new(false),
            key_sink_on: Cell::new(false),
            mgr_cookie: Cell::new(None),
            focus_cookie: Cell::new(None),
            atom: Cell::new(0),
            atom_active: Cell::new(0),
            comp: RefCell::new(None),
            last_preedit: RefCell::new((Vec::new(), 0, None)),
            page_keys_open: Cell::new(false),
            sel_open: Cell::new(false),
            seen_dims: RefCell::new(Vec::new()),
            ascii_dims: RefCell::new(Vec::new()),
            last_focus_dim: RefCell::new(None),
            last_field_sensitive: Cell::new(false),
            langbar: RefCell::new(None),
            last_char_kind: Cell::new(LastCharKind::Unknown),
            poller: RefCell::new(Poller::default()),
            presentation: RefCell::new(Presentation::default()),
            pending_key_meta: RefCell::new(None),
            pending_ctx: RefCell::new(None),
        }
    }

    fn clear_pending_key_meta(&self) {
        let _old_meta = self.pending_key_meta.try_borrow_mut().ok().and_then(|mut s| s.take());
        let _old_ctx = self.pending_ctx.try_borrow_mut().ok().and_then(|mut c| c.take());
    }
}

/// `Drop` runs inside `Release`: it only frees (the COM fields drop by themselves).
#[cfg(windows)]
impl Drop for TextService {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.langbar.try_borrow_mut() {
            if let Some(btn) = slot.take() {
                btn.detach();
            }
        }
        crate::dll::OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The context as this connection names it to the host: its pointer value. The host pairs it with the connection (docs/spec/windows-tip.md
/// §5.3), so it needs no thread id and means nothing on any other connection.
#[cfg(windows)]
fn ctx_id(ctx: &ITfContext) -> u64 {
    ctx.as_raw() as usize as u64
}

/// Canonical COM object identity comparison via `QueryInterface(IID_IUnknown)` (falls back to raw pointer if QI fails).
#[cfg(windows)]
fn same_com_identity<T: Interface>(a: &T, b: &T) -> bool {
    match (a.cast::<IUnknown>(), b.cast::<IUnknown>()) {
        (Ok(ua), Ok(ub)) => ua.as_raw() == ub.as_raw(),
        _ => a.as_raw() == b.as_raw(),
    }
}

/// Ends a composition the host no longer backs: in this edit session when it lives in `ctx`, else in its own context later.
#[cfg(windows)]
fn end_stale(ec: u32, ctx: &ITfContext, tid: u32, c: Comp) {
    if same_com_identity(&c.ctx, ctx) {
        let _ = doc::end_composition(ec, &c);
    } else {
        doc::end_composition_later(tid, c);
    }
}

/// `GetKeyState` high bit: down.
#[cfg(windows)]
fn down(vk: i32) -> bool {
    // SAFETY: plain query.
    unsafe { GetKeyState(vk) < 0 }
}

#[cfg(windows)]
fn read_mods() -> Mods {
    // SAFETY: plain query; the low bit of VK_CAPITAL is the toggle.
    let caps = unsafe { GetKeyState(0x14) } & 1 != 0;
    Mods { shift: down(0x10), ctrl: down(0x11), alt: down(0x12), win: down(0x5B) || down(0x5C), caps }
}

/// A compartment holding a non-zero number.
#[cfg(windows)]
fn flag(mgr: &ITfCompartmentMgr, guid: &GUID) -> Option<bool> {
    // SAFETY: live interfaces.
    let v: VARIANT = unsafe { mgr.GetCompartment(guid).ok()?.GetValue().ok()? };
    i32::try_from(&v).ok().map(|n| n != 0)
}

/// Popup content presented by `Presentation<PopupShow>`: either a candidate/prediction window or the compact
/// English-run break hint (`"空白：英文斷開"`, WIN-W3 §1.3).
#[cfg(windows)]
enum PopupShow {
    Cand(cand::Show),
    Hint(cand::HintShow),
}

#[cfg(windows)]
struct Outcome {
    /// The host answered with an `Out`.
    ran: bool,
    eaten: bool,
    /// `out.candidate_vertical == 1 && out.candidate_selected >= 0`.
    page_keys_open: bool,
    /// `out.candidate_selected >= 0`.
    sel_open: bool,
    /// Unified presentation action captured inside the edit session (`Cand`, `Hint`, `KeepWaitingOrHide`, or `Hide`).
    action: RowAction<PopupShow>,
    /// Mode hint target captured inside the edit session (used by `SetAscii`).
    mode_hint: Option<modehint::HintTarget>,
    /// True when `SetAscii` received `Reply::Pass` (ends composition, `cand_closed()`, `poll_ended()`).
    pass: bool,
    /// The answer carried the rerank pending flag, and when it arrived (µs).
    pending: bool,
    /// The answer carried the prediction pending flag.
    pred_pending: bool,
    /// `core_error && !took_over` (`rc == 2`): leave document, flags and open UI unchanged while keeping poll alive.
    keep_ui: bool,
    /// Entered `PendingKey` recovery mode on 0-byte `ERR_TIMEOUT` (composing or idle first key).
    entered_pending: bool,
    /// `K+1` arrived during `PendingKey` and was eaten while `Out(N)` is still in flight (< 5s).
    still_pending: bool,
    /// Emit `EV_KEY` for this key's own host exchange after UI update.
    emit_ev_key: bool,
    t_out: u64,
}

#[cfg(windows)]
impl Default for Outcome {
    fn default() -> Self {
        Self {
            ran: false,
            eaten: false,
            page_keys_open: false,
            sel_open: false,
            action: RowAction::Hide,
            mode_hint: None,
            pass: false,
            pending: false,
            pred_pending: false,
            keep_ui: false,
            entered_pending: false,
            still_pending: false,
            emit_ev_key: false,
            t_out: 0,
        }
    }
}

#[cfg(windows)]
struct RealPendingKeyPort<'a> {
    svc: &'a TextService,
    ec: u32,
    ctx: &'a ITfContext,
    tid: u32,
    me: u64,
    atoms: doc::Atoms,
    sink: &'a ITfCompositionSink,
    spacing_on: bool,
    suppress_cand: Cell<bool>,
    privacy_sampled: Cell<bool>,
}

#[cfg(windows)]
impl<'a> RealPendingKeyPort<'a> {
    fn new(svc: &'a TextService, ec: u32, ctx: &'a ITfContext, tid: u32, me: u64, atoms: doc::Atoms, sink: &'a ITfCompositionSink, spacing_on: bool) -> Self {
        Self {
            svc,
            ec,
            ctx,
            tid,
            me,
            atoms,
            sink,
            spacing_on,
            suppress_cand: Cell::new(false),
            privacy_sampled: Cell::new(false),
        }
    }

    fn sample_privacy_once(&self) -> crate::privacy_gate::ScopeVerdict {
        let comp_range = self.svc.comp.borrow().as_ref().and_then(|c| {
            if c.ctx.as_raw() != self.ctx.as_raw() {
                return None;
            }
            // SAFETY: live composition verified to belong to `self.ctx` in `self.ec`.
            unsafe { c.composition.GetRange().ok() }
        });
        // SAFETY: `self.ec` is the active edit session cookie for `self.ctx`.
        let privacy = unsafe { crate::privacy_gate::sample_context(self.ec, self.ctx, comp_range.as_ref()) };
        self.svc.last_field_sensitive.set(!privacy.allow_learning);
        self.suppress_cand.set(privacy.suppress_cand);
        self.privacy_sampled.set(true);
        privacy
    }
}

#[cfg(windows)]
impl PendingKeySessionPort<PopupShow> for RealPendingKeyPort<'_> {
    fn take_pending_meta(&mut self) -> Option<PendingKeyMeta> {
        let _old_ctx = self.svc.pending_ctx.try_borrow_mut().ok().and_then(|mut c| c.take());
        self.svc.pending_key_meta.try_borrow_mut().ok().and_then(|mut s| s.take())
    }
    fn set_pending_meta(&mut self, meta: PendingKeyMeta) {
        let _old_meta = self.svc.pending_key_meta.try_borrow_mut().ok().and_then(|mut s| s.replace(meta));
        let _old_ctx = self.svc.pending_ctx.try_borrow_mut().ok().and_then(|mut c| c.replace(self.ctx.clone()));
    }
    fn has_comp(&self) -> bool {
        self.svc.comp.borrow().is_some()
    }
    fn live_page_keys_open(&self) -> bool {
        self.svc.page_keys_open.get()
    }
    fn live_sel_open(&self) -> bool {
        self.svc.sel_open.get()
    }
    fn reset_last_char_kind(&mut self) {
        self.svc.last_char_kind.set(LastCharKind::Unknown);
    }
    fn end_stale_comp(&mut self) {
        let stale = self.svc.comp.borrow_mut().take();
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        if let Some(s) = stale {
            end_stale(self.ec, self.ctx, self.tid, s);
        }
    }
    fn end_comp_on_apply_err(&mut self) {
        let open = self.svc.comp.borrow_mut().take();
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        if let Some(c) = open {
            let _ = doc::end_composition(self.ec, &c);
        }
    }
    fn release_host(&mut self) {
        client::release(self.me);
    }
    fn doc_apply(&mut self, out: &Out) -> std::result::Result<(), u32> {
        let mut kind = self.svc.last_char_kind.get();
        match doc::apply(self.ec, self.ctx, &self.svc.comp, self.sink, self.atoms, out, self.spacing_on, &mut kind) {
            Ok(()) => {
                self.svc.last_char_kind.set(kind);
                Ok(())
            }
            Err(e) => Err(e.code().0 as u32),
        }
    }
    fn doc_apply_empty_escape(&mut self) -> bool {
        let mut kind = self.svc.last_char_kind.get();
        let ok = doc::apply(self.ec, self.ctx, &self.svc.comp, self.sink, self.atoms, &empty_out(), false, &mut kind).is_ok();
        if !ok {
            self.end_stale_comp();
        }
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        ok
    }
    fn insert_passthrough_ascii(&mut self, ch: char, vk: u32, mods: Mods) -> bool {
        let mut kind = self.svc.last_char_kind.get();
        let res = if self.spacing_on && kind == LastCharKind::Han && cjk_spacing::strict_ascii_alnum(vk, mods).is_some() {
            doc::insert_spaced_ascii(self.ec, self.ctx, ch, &mut kind)
        } else {
            let r = doc::insert_plain_ascii(self.ec, self.ctx, ch);
            if r.is_ok() {
                kind = cjk_spacing::passthrough_next_kind(vk, mods);
            }
            r
        };
        if res.is_ok() {
            self.svc.last_char_kind.set(kind);
            true
        } else {
            self.svc.last_char_kind.set(LastCharKind::Unknown);
            false
        }
    }
    fn note_unhandled_passthrough(&mut self, vk: u32, mods: Mods) {
        self.svc.last_char_kind.set(cjk_spacing::passthrough_next_kind(vk, mods));
    }
    fn update_last_preedit(&mut self, out: &Out) {
        if out.preedit.is_empty() && out.candidate_selected < 0 {
            *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        } else {
            *self.svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, doc::highlight_span(out));
        }
    }
    fn capture_ui_action(&mut self, out: &Out, t_out: u64) -> RowAction<PopupShow> {
        if !self.privacy_sampled.get() {
            let _ = self.sample_privacy_once();
        }
        capture_action(self.ec, self.ctx, &self.svc.comp, out, t_out, self.suppress_cand.get())
    }
    fn now_us(&self) -> u64 {
        timing::now_us()
    }
    fn record_timing(&mut self, event: u32, a: u64, b: u64) {
        timing::record(event, a, b);
    }
    fn reap_pending_key(&mut self, wait_ms: Option<u64>) -> ReapResult {
        client::reap_pending_key(wait_ms.map(Duration::from_millis))
    }
    fn escape_pending_key(&mut self) {
        client::escape_pending_key();
    }
    fn ascii_on_cfg(&self) -> bool {
        client::last_config().is_none_or(|c| c.layout == 0 && !c.abbreviation)
    }
    fn allows_left_context_for(&self, k: Key) -> bool {
        self.svc.active.get() && leftctx::should_read_for_key(k) && client::allows_left_context()
    }
    fn sample_allow_learning(&mut self) -> bool {
        let privacy = self.sample_privacy_once();
        self.svc.active.get() && privacy.allow_learning
    }
    fn read_left_context(&mut self) -> Vec<u16> {
        match appinfo::process_info() {
            Some(info) if !info.privacy_blocked => doc::read_left_context(self.ec, self.ctx, info.is_terminal),
            _ => Vec::new(),
        }
    }
    fn send_key(&mut self, k: Key, composing: bool, allow_learning: bool, left_context: Vec<u16>) -> Reply {
        client::key(self.me, k, composing, allow_learning, left_context)
    }
}

#[cfg(windows)]
fn capture_action(ec: u32, ctx: &ITfContext, comp_slot: &CompSlot, out: &Out, t_out: u64, suppress_cand: bool) -> RowAction<PopupShow> {
    if suppress_cand {
        return RowAction::Hide;
    }
    let cfg = client::config().unwrap_or_default();
    if !out.candidates.is_empty() {
        let show = comp_slot
            .borrow()
            .as_ref()
            .and_then(|c| cand::capture(ec, ctx, &c.composition, out, &cfg, t_out, false))
            .map(PopupShow::Cand);
        return poll::row_action_for(out, show);
    }
    if out.english_run_utf16_len > 0 {
        let hint = comp_slot
            .borrow()
            .as_ref()
            .and_then(|c| cand::capture_hint(ec, ctx, &c.composition, t_out, false));
        if let Some(h) = hint {
            return RowAction::Replace(Some(PopupShow::Hint(h)));
        }
    }
    poll::row_action_for(out, None)
}

#[cfg(windows)]
struct WinFocusPort<'a>(&'a TextService);

#[cfg(windows)]
impl FocusTransferPort for WinFocusPort<'_> {
    fn clear_pending_meta(&mut self) {
        self.0.clear_pending_key_meta();
    }
    fn transfer_pending_to_late(&mut self) {
        client::transfer_pending_to_late();
    }
    fn release_host(&mut self, ctx: u64) {
        client::release(ctx);
    }
}

#[cfg(windows)]
trait SetAsciiSessionPort {
    fn end_stale_comp(&mut self);
    fn reset_last_char_kind(&mut self);
    fn apply_out(&mut self, out: &Out) -> bool;
    fn capture_cand(&mut self, out: &Out, t_out: u64) -> Option<cand::Show>;
    fn capture_hint(&mut self, out: &Out, t_out: u64) -> Option<cand::HintShow>;
    fn capture_modehint(&mut self) -> Option<modehint::HintTarget>;
    fn has_comp(&self) -> bool;
    fn on_apply_err(&mut self);
}

#[cfg(windows)]
fn process_set_ascii_reply<P: SetAsciiSessionPort>(port: &mut P, reply: Reply, t_out: u64) -> Outcome {
    let out = match reply {
        Reply::Out(o) => o,
        Reply::Pass | Reply::Pending => {
            port.end_stale_comp();
            port.reset_last_char_kind();
            return Outcome { pass: true, ..Default::default() };
        }
    };
    if out.took_over {
        port.end_stale_comp();
        port.reset_last_char_kind();
    }
    if out.core_error {
        return Outcome { ran: true, t_out, ..Default::default() };
    }
    if !port.apply_out(&out) {
        port.on_apply_err();
        return Outcome { ran: true, t_out, ..Default::default() };
    }
    let page_keys_open = keys::page_keys_open(&out);
    let sel_open = out.candidate_selected >= 0;
    let action = if !out.candidates.is_empty() {
        poll::row_action_for(&out, port.capture_cand(&out, t_out).map(PopupShow::Cand))
    } else if out.english_run_utf16_len > 0 && port.has_comp() {
        match port.capture_hint(&out, t_out) {
            Some(h) => RowAction::Replace(Some(PopupShow::Hint(h))),
            None => poll::row_action_for(&out, None),
        }
    } else {
        poll::row_action_for(&out, None)
    };
    let mode_hint = port.capture_modehint();
    Outcome {
        ran: true,
        page_keys_open,
        sel_open,
        action,
        mode_hint,
        pending: out.pending,
        pred_pending: out.pred_pending,
        t_out,
        ..Default::default()
    }
}

#[cfg(windows)]
struct RealSetAsciiPort<'a> {
    svc: &'a TextService,
    ec: u32,
    ctx: &'a ITfContext,
    tid: u32,
    me: u64,
    atoms: doc::Atoms,
    sink: &'a ITfCompositionSink,
    spacing_on: bool,
}

#[cfg(windows)]
impl SetAsciiSessionPort for RealSetAsciiPort<'_> {
    fn end_stale_comp(&mut self) {
        let stale = self.svc.comp.borrow_mut().take();
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        if let Some(s) = stale {
            end_stale(self.ec, self.ctx, self.tid, s);
        }
    }
    fn reset_last_char_kind(&mut self) {
        self.svc.last_char_kind.set(LastCharKind::Unknown);
    }
    fn apply_out(&mut self, out: &Out) -> bool {
        let mut kind = self.svc.last_char_kind.get();
        match doc::apply(self.ec, self.ctx, &self.svc.comp, self.sink, self.atoms, out, self.spacing_on, &mut kind) {
            Ok(()) => {
                self.svc.last_char_kind.set(kind);
                if out.preedit.is_empty() && out.candidate_selected < 0 {
                    *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                } else {
                    *self.svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, doc::highlight_span(out));
                }
                true
            }
            Err(e) => {
                timing::record(timing::EV_DOC_APPLY_FAILED, timing::doc_apply_site::SET_ASCII, e.code().0 as u32 as u64);
                self.svc.last_char_kind.set(LastCharKind::Unknown);
                false
            }
        }
    }
    fn capture_cand(&mut self, out: &Out, t_out: u64) -> Option<cand::Show> {
        let comp = self.svc.comp.borrow().clone()?;
        let cfg = client::config().unwrap_or_default();
        cand::capture(self.ec, self.ctx, &comp.composition, out, &cfg, t_out, false)
    }
    fn capture_hint(&mut self, _out: &Out, t_out: u64) -> Option<cand::HintShow> {
        let comp = self.svc.comp.borrow().clone()?;
        cand::capture_hint(self.ec, self.ctx, &comp.composition, t_out, false)
    }
    fn capture_modehint(&mut self) -> Option<modehint::HintTarget> {
        let comp = self.svc.comp.borrow().clone();
        modehint::capture_from_context(self.ec, self.ctx, comp.as_ref().map(|c| &c.composition))
    }
    fn has_comp(&self) -> bool {
        self.svc.comp.borrow().is_some()
    }
    fn on_apply_err(&mut self) {
        let open = self.svc.comp.borrow_mut().take();
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        if let Some(c) = open {
            let _ = doc::end_composition(self.ec, &c);
        }
        self.svc.last_char_kind.set(LastCharKind::Unknown);
        client::release(self.me);
    }
}

#[cfg(windows)]
trait SetAsciiOuterPort {
    fn cand_closed(&self);
    fn poll_ended(&self);
    fn apply_ui(&self, page_keys_open: bool, sel_open: bool, action: RowAction<PopupShow>);
    fn key_answered(&self, pending: bool, pred_pending: bool, t_out: u64);
    fn poll_sync(&self);
}

#[cfg(windows)]
fn finish_set_ascii<P: SetAsciiOuterPort>(port: &P, granted_ok: bool, o: Outcome) -> Option<modehint::HintTarget> {
    if o.pass {
        port.cand_closed();
        port.poll_ended();
        return None;
    }
    if o.ran {
        if granted_ok {
            port.apply_ui(o.page_keys_open, o.sel_open, o.action);
        } else {
            port.cand_closed();
        }
        port.key_answered(o.pending && granted_ok, o.pred_pending && granted_ok, o.t_out);
        port.poll_sync();
    }
    o.mode_hint.filter(|_| granted_ok)
}

#[cfg(windows)]
impl SetAsciiOuterPort for TextService_Impl {
    fn cand_closed(&self) {
        TextService_Impl::cand_closed(self);
    }
    fn poll_ended(&self) {
        TextService_Impl::poll_ended(self);
    }
    fn apply_ui(&self, page_keys_open: bool, sel_open: bool, action: RowAction<PopupShow>) {
        self.page_keys_open.set(page_keys_open);
        self.sel_open.set(sel_open);
        self.apply_row_action(action);
    }
    fn key_answered(&self, pending: bool, pred_pending: bool, t_out: u64) {
        let comp_open = self.comp.borrow().is_some();
        self.poller.borrow_mut().key_answered(pending && comp_open, pred_pending && comp_open, client::now_ms(), t_out, timing::record);
    }
    fn poll_sync(&self) {
        TextService_Impl::poll_sync(self);
    }
}

#[cfg(windows)]
impl TextService_Impl {
    /// A COM method body: panics become a bare failure code, the host is told to reset and the composition object dropped (docs/spec/windows-tip.md §3.9).
    fn guarded<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        guard::com_with(f, || {
            self.clear_pending_key_meta();
            drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
            let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0, None));
            self.last_char_kind.set(LastCharKind::Unknown);
            self.cand_closed();
            modehint::hide();
            self.poll_ended();
        })
    }

    /// A key method: on a panic or any error the answer is "not eaten", never an error code (the out parameter would stay unset).
    fn guarded_key(&self, f: impl FnOnce() -> Result<bool>) -> Result<BOOL> {
        let eaten = guard::run(false, || f().unwrap_or(false), || {
            self.clear_pending_key_meta();
            client::reset_after_panic();
            drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
            let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0, None));
            self.last_char_kind.set(LastCharKind::Unknown);
            self.cand_closed();
            modehint::hide();
            self.poll_ended();
        });
        Ok(eaten.into())
    }

    fn kill_present_timer(&self) {
        let _ = PRESENT_TIMER.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                if let Some((id, _)) = slot.take() {
                    // SAFETY: a thread timer set by this thread.
                    unsafe {
                        let _ = KillTimer(None, id);
                    }
                }
            }
        });
    }

    fn kill_inertia_timer(&self) {
        let _ = INERTIA_TIMER.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                if let Some((id, _)) = slot.take() {
                    // SAFETY: a thread timer set by this thread.
                    unsafe {
                        let _ = KillTimer(None, id);
                    }
                }
            }
        });
    }

    fn arm_inertia_timer(&self, delay_ms: u32) {
        let _ = INERTIA_TIMER.try_with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else { return };
            let existing = slot.as_ref().map_or(0, |(id, _)| *id);
            let delay = delay_ms.max(USER_TIMER_MINIMUM);
            // SAFETY: thread timer; procedure is guarded and DLL stays loaded once a connection existed.
            let id = unsafe { SetTimer(None, existing, delay, Some(inertia_timer)) };
            if id != 0 {
                *slot = Some((id, self.to_object()));
            }
        });
    }

    fn invalidate_presentation(&self) {
        self.kill_present_timer();
        if let Ok(mut pr) = self.presentation.try_borrow_mut() {
            pr.invalidate();
        }
    }

    fn schedule_poll_action(&self, expected_gen: u64, action: RowAction<PopupShow>) {
        let scheduled = self.presentation.try_borrow_mut().is_ok_and(|mut pr| pr.schedule(expected_gen, action));
        if !scheduled {
            return;
        }
        let _ = PRESENT_TIMER.try_with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else { return };
            let existing = slot.as_ref().map_or(0, |(id, _)| *id);
            // SAFETY: thread timer (`SetTimer(None, ...)` works even before any popup `HWND` exists).
            let id = unsafe { SetTimer(None, existing, USER_TIMER_MINIMUM, Some(present_timer)) };
            if id != 0 {
                *slot = Some((id, self.to_object()));
            }
        });
    }

    fn flush_presentation(&self) {
        let due = self.presentation.try_borrow_mut().ok().and_then(|mut pr| pr.take_due());
        if let Some(action) = due {
            // WIN-POLL-1: a passive prediction row that came by `Poll` (`Show.selected` is `None`) is visible once `present_ui` has returned.
            let row_from = match &action {
                RowAction::Replace(Some(PopupShow::Cand(show))) if show.selected.is_none() => Some(show.t_out),
                _ => None,
            };
            self.apply_row_action(action);
            if let Some(t) = row_from {
                timing::record(timing::EV_PRED_SHOWN, t, timing::now_us().max(t));
            }
        }
    }

    fn check_inertia(&self) {
        let check = match self.presentation.try_borrow_mut() {
            Ok(mut pr) => pr.inertia_check(client::now_ms()),
            Err(_) => return,
        };
        match check {
            poll::InertiaCheck::Expired => cand::hide(),
            poll::InertiaCheck::Remaining(rem) => self.arm_inertia_timer(rem.min(poll::INERTIA_MS) as u32),
            poll::InertiaCheck::Inactive => {}
        }
    }

    fn atoms(&self) -> doc::Atoms {
        doc::Atoms { composing: self.atom.get(), active: self.atom_active.get() }
    }

    fn ui_elem_mgr(&self) -> Option<ITfUIElementMgr> {
        self.thread_mgr.borrow().as_ref().and_then(|m| m.cast::<ITfUIElementMgr>().ok())
    }

    fn apply_row_action(&self, action: RowAction<PopupShow>) {
        let effect = match self.presentation.try_borrow_mut() {
            Ok(mut pr) => pr.resolve(action, cand::is_passive_shown(), client::now_ms()),
            Err(_) => return,
        };
        match effect {
            ApplyEffect::Show(PopupShow::Cand(show)) => {
                self.kill_inertia_timer();
                let svc = self.to_object();
                let cb: cand::ActionCb = Rc::new(move |act| {
                    svc.handle_cand_action(act);
                });
                let mgr = self.ui_elem_mgr();
                cand::present_ui(mgr.as_ref(), show, Some(cb));
            }
            ApplyEffect::Show(PopupShow::Hint(hint)) => {
                self.kill_inertia_timer();
                cand::show_hint(hint);
            }
            ApplyEffect::RetainInert => {
                cand::set_waiting(true);
                self.arm_inertia_timer(poll::INERTIA_MS as u32);
            }
            ApplyEffect::Hide => {
                self.kill_inertia_timer();
                cand::hide();
            }
        }
    }

    /// The composition ended or the focus left: no more polls, and a session already asked for will do nothing.
    fn poll_ended(&self) {
        if let Ok(mut p) = self.poller.try_borrow_mut() {
            p.ended();
        }
        self.poll_sync();
    }

    /// Starts or stops this thread's poll timer to match the poller. Not from inside an edit session's poll (the poller is borrowed there): the next tick does it.
    fn poll_sync(&self) {
        let Ok(armed) = self.poller.try_borrow().map(|p| p.armed()) else { return };
        let _ = POLLING.try_with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else { return };
            if armed && slot.is_none() {
                // SAFETY: a thread timer; its procedure is guarded, and this DLL never unloads once a connection existed (the flag comes from one).
                let id = unsafe { SetTimer(None, 0, poll::TICK_MS, Some(poll_timer)) };
                if id != 0 {
                    *slot = Some((id, self.to_object()));
                }
            } else if !armed {
                if let Some((id, _svc)) = slot.take() {
                    // SAFETY: a timer this thread set.
                    unsafe {
                        let _ = KillTimer(None, id);
                    }
                }
            }
        });
    }

    /// The poll timer fired: when the poller says so, ask for an asynchronous edit session on the context the composition lives in; the poll and the write
    /// happen inside it (`poll_session`), now if the app grants it at once, else when it runs it.
    fn poll_tick(&self) {
        if self.poller.borrow().in_pending_key() {
            match client::peek_pending_key() {
                PeekPending::None => {
                    self.clear_pending_key_meta();
                    if let Ok(mut p) = self.poller.try_borrow_mut() {
                        p.clear_pending_key();
                    }
                    self.poll_sync();
                    return;
                }
                PeekPending::Waiting => return,
                PeekPending::Ready | PeekPending::Expired | PeekPending::Broken => {
                    let comp = self.comp.borrow().clone();
                    let ctx = comp.as_ref().map(|c| c.ctx.clone()).or_else(|| self.pending_ctx.borrow().clone());
                    let Some(ctx) = ctx else {
                        self.clear_pending_key_meta();
                        client::transfer_pending_to_late();
                        self.poll_ended();
                        return;
                    };
                    let comp_id = comp.as_ref().map(|c| c.composition.as_raw() as usize);
                    let req = match self.poller.try_borrow_mut() {
                        Ok(mut p) => p.tick_pending_key(client::now_ms(), comp_id),
                        Err(_) => None,
                    };
                    if let Some(req) = req {
                        let expected_ui_gen = self.presentation.borrow().generation();
                        let svc = self.to_object();
                        let asked = doc::request(&ctx, self.tid.get(), doc::ASYNC_WRITE, move |ec| {
                            svc.pending_key_session(ec, req, expected_ui_gen);
                            Ok(())
                        });
                        if asked.is_err() {
                            if let Ok(mut p) = self.poller.try_borrow_mut() {
                                p.refused();
                            }
                        }
                    }
                    self.poll_sync();
                    return;
                }
            }
        }
        let comp = self.comp.borrow().clone();
        let req = match self.poller.try_borrow_mut() {
            Ok(mut p) => p.tick(client::now_ms(), comp.as_ref().map(|c| c.composition.as_raw() as usize), self.sel_open.get()),
            Err(_) => None,
        };
        if let (Some(req), Some(c)) = (req, comp) {
            let expected_ui_gen = self.presentation.borrow().generation();
            let svc = self.to_object();
            let asked = doc::request(&c.ctx, self.tid.get(), doc::ASYNC_WRITE, move |ec| {
                svc.poll_session(ec, req, expected_ui_gen);
                Ok(())
            });
            if asked.is_err() {
                // The app refused the session: the next tick may ask again.
                if let Ok(mut p) = self.poller.try_borrow_mut() {
                    p.refused();
                }
            }
        }
        self.poll_sync();
    }

    fn pending_key_session(&self, ec: u32, req: poll::Req, expected_ui_gen: u64) {
        let comp = self.comp.borrow().clone();
        let comp_id = comp.as_ref().map(|c| c.composition.as_raw() as usize);
        let ok = self.poller.try_borrow_mut().is_ok_and(|mut p| p.begin_pending_key_session(&req, comp_id));
        if !ok {
            return;
        }
        let Some(ctx) = comp.as_ref().map(|c| c.ctx.clone()).or_else(|| self.pending_ctx.borrow().clone()) else {
            self.clear_pending_key_meta();
            client::transfer_pending_to_late();
            self.poll_ended();
            return;
        };
        let sink: ITfCompositionSink = self.to_interface();
        let mut port = RealPendingKeyPort::new(
            self,
            ec,
            &ctx,
            self.tid.get(),
            ctx_id(&ctx),
            self.atoms(),
            &sink,
            self.cjk_spacing_active(),
        );
        match process_pending_timer_reap(&mut port) {
            TimerReapOutcome::Applied(applied) => {
                self.page_keys_open.set(applied.page_keys_open);
                self.sel_open.set(applied.sel_open);
                self.schedule_poll_action(expected_ui_gen, applied.action);
                let comp_open = self.comp.borrow().is_some();
                if let Ok(mut p) = self.poller.try_borrow_mut() {
                    p.key_answered(applied.pending && comp_open, applied.pred_pending && comp_open, client::now_ms(), applied.t_out, timing::record);
                }
                self.poll_sync();
            }
            TimerReapOutcome::StillPending => {
                self.poll_sync();
            }
            TimerReapOutcome::Failed | TimerReapOutcome::ApplyFailed => {
                self.page_keys_open.set(false);
                self.sel_open.set(false);
                self.invalidate_presentation();
                self.kill_inertia_timer();
                if let Ok(mut pr) = self.presentation.try_borrow_mut() {
                    pr.clear_inertia();
                }
                cand::hide_later();
                self.poll_ended();
            }
            TimerReapOutcome::NoPending => {
                if let Ok(mut p) = self.poller.try_borrow_mut() {
                    p.clear_pending_key();
                }
                self.poll_sync();
            }
        }
    }

    fn poll_session(&self, ec: u32, req: poll::Req, expected_ui_gen: u64) {
        if let Ok(mut p) = self.poller.try_borrow_mut() {
            p.session(req, &mut PollSession { ec, svc: self, expected_ui_gen, t_out: Cell::new(0) });
        }
    }

    /// The core's candidate window / prediction row is gone, or the composition it belonged to ended.
    fn cand_closed(&self) {
        self.page_keys_open.set(false);
        self.sel_open.set(false);
        self.invalidate_presentation();
        self.kill_inertia_timer();
        if let Ok(mut pr) = self.presentation.try_borrow_mut() {
            pr.clear_inertia();
        }
        cand::hide();
    }

    fn cjk_spacing_active(&self) -> bool {
        self.active.get()
            && client::last_config().is_some_and(|c| c.cjk_spacing)
            && !cjk_spacing::host_excluded()
            && appinfo::process_info().is_some_and(|i| !i.privacy_blocked)
    }

    fn ascii_on_cfg(&self) -> bool {
        client::last_config().is_none_or(|c| c.layout == 0 && !c.abbreviation)
    }

    fn doc_mgr_for(&self, ctx: &ITfContext) -> Option<ITfDocumentMgr> {
        // SAFETY: live interface.
        unsafe { ctx.GetDocumentMgr() }.ok().or_else(|| {
            let mgr = self.thread_mgr.borrow().clone()?;
            // SAFETY: live interface; `thread_mgr` borrow dropped before COM call.
            unsafe { mgr.GetFocus() }.ok()
        })
    }

    fn focused_dim(&self) -> Option<ITfDocumentMgr> {
        let mgr = self.thread_mgr.borrow().clone();
        if let Some(m) = mgr {
            // SAFETY: live interface; `thread_mgr` borrow dropped before COM call.
            if let Ok(d) = unsafe { m.GetFocus() } {
                return Some(d);
            }
        }
        self.last_focus_dim.borrow().clone()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Returns the focused document's active view window if it is a live `HWND` on this UI thread.
    pub(crate) fn popup_owner_hwnd(&self) -> Option<HWND> {
        let dim = self.focused_dim()?;
        // SAFETY: live `ITfDocumentMgr` / `ITfContext` / `ITfContextView`; zero `RefCell` borrow held across COM calls.
        unsafe {
            let ctx = dim.GetTop().ok()?;
            let view = ctx.GetActiveView().ok()?;
            let hwnd = view.GetWnd().ok()?;
            if !hwnd.is_invalid() && IsWindow(Some(hwnd)).as_bool() && GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() {
                Some(hwnd)
            } else {
                None
            }
        }
    }

    fn is_ascii_dim(&self, dim: &ITfDocumentMgr) -> bool {
        self.ascii_dims.borrow().iter().any(|x| same_com_identity(x, dim))
    }

    /// Per-document English mode toggled via the taskbar button.
    fn is_ascii_mode(&self, ctx: &ITfContext) -> bool {
        let Some(dim) = self.doc_mgr_for(ctx) else {
            return false;
        };
        self.is_ascii_dim(&dim)
    }

    fn toggle_ascii_dim(&self, dim: &ITfDocumentMgr) -> bool {
        let mut dims = self.ascii_dims.borrow_mut();
        if let Some(pos) = dims.iter().position(|x| same_com_identity(x, dim)) {
            dims.remove(pos);
            false
        } else {
            dims.push(dim.clone());
            true
        }
    }

    fn current_ascii_mode(&self) -> bool {
        self.focused_dim().is_some_and(|d| self.is_ascii_dim(&d))
    }

    /// Registers the taskbar mode indicator button (`GUID_LBI_INPUTMODE`) when permitted by `S6`.
    /// Must be called ONLY after `TF_TMAE_SECUREMODE` early-exit and after `self.advise()` succeeds.
    fn register_langbar(&self, mgr: &ITfThreadMgr) {
        if !langbar::process_may_register_langbar() {
            return;
        }
        let Ok(lbm) = mgr.cast::<ITfLangBarItemMgr>() else {
            return;
        };
        let initial_ascii = self.current_ascii_mode();
        let btn = ComObject::new(LangBarButton::new(self.to_object(), initial_ascii));
        let item: ITfLangBarItem = btn.to_interface::<ITfLangBarItemButton>().into();
        // Zero `RefCell` borrows held across `AddItem`, because TSF synchronously calls `GetInfo`/`GetStatus`/`GetIcon`/`AdviseSink`.
        // SAFETY: live `ITfLangBarItemMgr` and live COM `ITfLangBarItem`.
        let added = unsafe { lbm.AddItem(&item) };
        if added.is_ok() {
            btn.register_thread_active();
            *self.langbar.borrow_mut() = Some(btn);
        } else {
            // Rollback on failure: break reference cycle back to `TextService` immediately (S9).
            btn.detach();
        }
    }

    /// Synchronizes the taskbar icon and tooltip with the focused document's current mode (zero borrow across `OnUpdate`).
    pub(crate) fn sync_langbar_icon(&self, force_notify: bool) {
        let btn = self.langbar.try_borrow().ok().and_then(|slot| slot.clone());
        if let Some(btn) = btn {
            btn.sync_state(self.current_ascii_mode(), force_notify);
        }
    }

    /// Left-click handler from `LangBarButton::OnClick` (WIN-W12 §1.1, S10).
    /// Toggles Chinese/English for the focused document across Win32/MSIX/Elevated/AppContainer apps.
    pub(crate) fn toggle_ascii_from_langbar(&self) {
        if should_ignore_langbar_ascii_toggle(self.active.get(), client::blocked(), self.keyboard_open(), client::has_pending_key()) {
            return;
        }
        let Some(dim) = self.focused_dim() else {
            return;
        };
        // SAFETY: live `ITfDocumentMgr`; zero `RefCell` borrow held.
        let top_ctx = unsafe { dim.GetTop() }.ok();
        if let Some(ctx) = top_ctx.as_ref() {
            if !Self::context_usable(ctx) {
                return;
            }
        }
        let new_on = self.toggle_ascii_dim(&dim);
        let tid = self.tid.get();
        let comp_ctx = self.comp.borrow().as_ref().map(|c| c.ctx.clone());
        let Some(ctx) = comp_ctx else {
            // Empty composition: do NOT send `T_SET_ASCII`; show floating mode hint when a context is available.
            if let Some(ctx) = top_ctx {
                let target = Rc::new(Cell::new(None));
                let (t2, ctx2) = (target.clone(), ctx.clone());
                let granted = doc::request(&ctx, tid, doc::SYNC_READ, move |ec| {
                    t2.set(modehint::capture_from_context(ec, &ctx2, None));
                    Ok(())
                });
                if granted.is_ok() {
                    if let Some(hint_target) = target.take() {
                        modehint::show(hint_target, new_on);
                    }
                }
            }
            self.sync_langbar_icon(false);
            return;
        };

        // Composition is open: send `T_SET_ASCII` inside a synchronous write edit session.
        self.poller.borrow_mut().key();
        self.invalidate_presentation();
        let me = ctx_id(&ctx);
        let atoms = self.atoms();
        let sink: ITfCompositionSink = self.to_interface();
        let svc = self.to_object();
        let spacing_on = self.cjk_spacing_active();
        let outcome = Rc::new(Cell::new(Outcome::default()));
        let (o2, ctx2) = (outcome.clone(), ctx.clone());
        let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
            let svc = svc.get();
            let reply = client::set_ascii(me, new_on);
            let t_out = timing::now_us();
            let mut port = RealSetAsciiPort { svc, ec, ctx: &ctx2, tid, me, atoms, sink: &sink, spacing_on };
            o2.set(process_set_ascii_reply(&mut port, reply, t_out));
            Ok(())
        });
        if granted.is_err() {
            // Edit session refused: revert local per-document toggle so TIP and host do not diverge.
            let _ = self.toggle_ascii_dim(&dim);
            if let Err(e) = &granted {
                timing::diag_value(timing::EV_KEY_SESSION_REFUSED, e.code().0 as u32 as u64);
            }
            return;
        }
        let o = outcome.take();
        if o.ran {
            cand::prewarm();
        }
        if let Some(hint_target) = finish_set_ascii(self, granted.is_ok(), o) {
            modehint::show(hint_target, new_on);
        }
        self.sync_langbar_icon(false);
    }

    /// Samples whether personal learning is paused for the active field or host process (`InitMenu` Item 1, WIN-W12 §1.2).
    pub(crate) fn sample_learning_pause_for_menu(&self) -> LearningPause {
        let mut field_sensitive = self.last_field_sensitive.get();
        if let Some(dim) = self.focused_dim() {
            // SAFETY: live `ITfDocumentMgr`; zero `RefCell` borrows held.
            if let Ok(ctx) = unsafe { dim.GetTop() } {
                // SAFETY: live `ITfContext`; read-only TSF view/window query (zero `SendMessage`).
                if unsafe { crate::privacy_gate::classify_context_edit(&ctx) }
                    == crate::privacy_gate::HwndEditKind::Password
                {
                    self.last_field_sensitive.set(true);
                    return LearningPause::SecureInput;
                }
                let sampled = Rc::new(Cell::new(None));
                let (s2, ctx2) = (sampled.clone(), ctx.clone());
                let svc = self.to_object();
                let granted = doc::request(&ctx, self.tid.get(), doc::SYNC_READ, move |ec| {
                    let svc = svc.get();
                    let comp_range = svc.comp.borrow().as_ref().and_then(|c| {
                        if c.ctx.as_raw() != ctx2.as_raw() {
                            return None;
                        }
                        // SAFETY: live composition verified to belong to `ctx2` in `ec`.
                        unsafe { c.composition.GetRange().ok() }
                    });
                    // SAFETY: `ec` is the active read edit session for `ctx2`.
                    let verdict = unsafe { crate::privacy_gate::sample_context(ec, &ctx2, comp_range.as_ref()) };
                    s2.set(Some(!verdict.allow_learning));
                    Ok(())
                });
                if granted.is_ok() {
                    if let Some(sens) = sampled.get() {
                        self.last_field_sensitive.set(sens);
                        field_sensitive = sens;
                    }
                }
            }
        }
        if field_sensitive {
            LearningPause::SecureInput
        } else if !client::allow_learning_process() {
            LearningPause::ThisApp
        } else {
            LearningPause::None
        }
    }

    fn activate(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32, flags: u32) -> Result<()> {
        self.guarded(|| {
            let t0 = timing::now_us();
            let mgr = ptim.ok()?.clone();
            self.tid.set(tid);
            *self.thread_mgr.borrow_mut() = Some(mgr.clone());
            // The timing file first (it opens once per process; its own Medium-integrity gate decides), so 49 and 48 are recorded
            // on the first activation too.
            timing::init("timing");
            // SAFETY: no preconditions.
            let os_tid = unsafe { GetCurrentThreadId() } as u64;
            timing::record(timing::EV_ACTIVATE_THREAD, os_tid, os_tid);
            if flags & TF_TMAE_SECUREMODE != 0 {
                self.active.set(false);
                timing::diag(timing::EV_ACTIVATE_SECURE);
                return Ok(());
            }
            // No connection here: the first key opens it (docs/spec/windows-tip.md §5.4).
            if let Err(e) = self.advise(&mgr, tid) {
                self.unadvise();
                timing::diag(timing::EV_ACTIVATE_ADVISE_FAILED);
                return Err(e);
            }
            self.active.set(true);
            // advise() opened the keyboard for the document that has focus now: count it as seen, so a later visit keeps its state.
            // SAFETY: live interface.
            if let Ok(d) = unsafe { mgr.GetFocus() } {
                *self.last_focus_dim.borrow_mut() = Some(d.clone());
                self.seen_dims.borrow_mut().push(d);
            }
            // Register taskbar input-indicator button AFTER `TF_TMAE_SECUREMODE`, `advise()`, and `active.set(true)` (S6/S9).
            self.register_langbar(&mgr);
            timing::record(timing::EV_ACTIVATE, t0, timing::now_us());
            Ok(())
        })
    }

    fn advise(&self, mgr: &ITfThreadMgr, tid: u32) -> Result<()> {
        // SAFETY: live interfaces; the sinks are this object's own interfaces.
        unsafe {
            let ks: ITfKeystrokeMgr = mgr.cast()?;
            ks.AdviseKeyEventSink(tid, &self.to_interface::<ITfKeyEventSink>(), true)?;
            self.key_sink_on.set(true);
            let src: ITfSource = mgr.cast()?;
            let a: IUnknown = self.to_interface::<ITfThreadMgrEventSink>().cast()?;
            self.mgr_cookie.set(Some(src.AdviseSink(&ITfThreadMgrEventSink::IID, &a)?));
            let b: IUnknown = self.to_interface::<ITfThreadFocusSink>().cast()?;
            self.focus_cookie.set(Some(src.AdviseSink(&ITfThreadFocusSink::IID, &b)?));
            let cats: ITfCategoryMgr = CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
            self.atom.set(cats.RegisterGUID(&DISPLAY_ATTR_COMPOSING)?);
            self.atom_active.set(cats.RegisterGUID(&DISPLAY_ATTR_ACTIVE)?);
            // The keyboard is "open"; while this compartment reads closed, the key sinks pass keys through.
            Self::set_open(mgr, tid);
        }
        Ok(())
    }

    /// Sets the thread's keyboard compartment to open (docs/spec/windows-tip.md §3.5: this slice is always in Chinese mode). Windows keeps the open state per
    /// window, so a newly focused window can read closed: called on ActivateEx and on every focus change to this thread or document.
    /// Returns whether it read closed before.
    fn set_open(mgr: &ITfThreadMgr, tid: u32) -> bool {
        let Ok(cm) = mgr.cast::<ITfCompartmentMgr>() else { return false };
        let was_closed = flag(&cm, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE) == Some(false);
        // SAFETY: live interfaces; a failure leaves the compartment as it was.
        unsafe {
            if let Ok(c) = cm.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE) {
                let _ = c.SetValue(tid, &VARIANT::from(1i32));
            }
        }
        was_closed
    }

    /// On a focus change to this thread or to a document: the first time a document manager gets focus, open the keyboard (see
    /// `set_open`); later visits keep whatever state it has (the open state follows the window, as Microsoft Zhuyin's does, W0).
    /// `dim` None means "the thread's current focus".
    fn open_if_new(&self, dim: Option<&ITfDocumentMgr>) {
        if !self.active.get() {
            return;
        }
        let Some(m) = self.thread_mgr.borrow().clone() else { return };
        // SAFETY: live interface.
        let focus = match dim {
            Some(d) => Some(d.clone()),
            None => unsafe { m.GetFocus() }.ok(),
        };
        let Some(d) = focus else { return };
        let new = !self.seen_dims.borrow().iter().any(|x| same_com_identity(x, &d));
        if new {
            self.seen_dims.borrow_mut().push(d);
            if Self::set_open(&m, self.tid.get()) {
                timing::diag(timing::EV_REOPENED);
            }
        }
    }

    fn unadvise(&self) {
        let mgr = self.thread_mgr.borrow().clone();
        // Take `langbar` out of `RefCell` BEFORE calling `RemoveItem` or `detach()` (S8/S9).
        let old_langbar = self.langbar.borrow_mut().take();
        if let Some(btn) = old_langbar {
            if let Some(mgr_ref) = mgr.as_ref() {
                if let Ok(lbm) = mgr_ref.cast::<ITfLangBarItemMgr>() {
                    let item: ITfLangBarItem = btn.to_interface::<ITfLangBarItemButton>().into();
                    // SAFETY: live `ITfLangBarItemMgr` and live COM `ITfLangBarItem`; zero `RefCell` borrows held.
                    unsafe {
                        let _ = lbm.RemoveItem(&item);
                    }
                }
            }
            btn.detach();
        }
        let Some(mgr) = mgr else { return };
        // SAFETY: live interfaces; failures at teardown are ignored.
        unsafe {
            if let Ok(src) = mgr.cast::<ITfSource>() {
                if let Some(c) = self.focus_cookie.take() {
                    let _ = src.UnadviseSink(c);
                }
                if let Some(c) = self.mgr_cookie.take() {
                    let _ = src.UnadviseSink(c);
                }
            }
            if self.key_sink_on.replace(false) {
                if let Ok(ks) = mgr.cast::<ITfKeystrokeMgr>() {
                    let _ = ks.UnadviseKeyEventSink(self.tid.get());
                }
            }
        }
    }

    /// Ends this instance's own composition in its own context (underline off, text stays) and tells the host to let go of it.
    fn end_own_composition(&self) {
        let open = self.comp.borrow_mut().take();
        let pending_ctx = self.pending_ctx.borrow_mut().take();
        *self.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        let release_ctx = open.as_ref().map(|c| ctx_id(&c.ctx)).or_else(|| pending_ctx.as_ref().map(ctx_id));
        process_focus_transfer(&mut WinFocusPort(self), release_ctx);
        if let Some(c) = open {
            doc::end_composition_later(self.tid.get(), c);
        }
        self.cand_closed();
        self.poll_ended();
    }

    fn deactivate(&self) -> Result<()> {
        self.guarded(|| {
            self.end_own_composition();
            self.last_char_kind.set(LastCharKind::Unknown);
            self.last_field_sensitive.set(false);
            cand::destroy();
            self.kill_present_timer();
            self.kill_inertia_timer();
            modehint::destroy();
            self.unadvise();
            client::close();
            self.seen_dims.borrow_mut().clear();
            self.ascii_dims.borrow_mut().clear();
            *self.last_focus_dim.borrow_mut() = None;
            *self.thread_mgr.borrow_mut() = None;
            self.active.set(false);
            Ok(())
        })
    }

    /// Whether this thread's keyboard is open (default: yes when the compartment is empty).
    fn keyboard_open(&self) -> bool {
        self.thread_mgr.borrow().as_ref().and_then(|m| m.cast::<ITfCompartmentMgr>().ok()).and_then(|cm| flag(&cm, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)).unwrap_or(true)
    }

    /// Whether the context takes input (not disabled, not an empty context).
    fn context_usable(ctx: &ITfContext) -> bool {
        match ctx.cast::<ITfCompartmentMgr>() {
            Ok(cm) => flag(&cm, &GUID_COMPARTMENT_KEYBOARD_DISABLED) != Some(true) && flag(&cm, &GUID_COMPARTMENT_EMPTYCONTEXT) != Some(true),
            Err(_) => true,
        }
    }

    /// Pure Shift key-down never eats, never bumps the poller, and must not overwrite
    /// `last_char_kind` before `Shift+A..Z` arrives (preserving `CjkSpacing` across Han -> Shift+A).
    fn is_shift_vk(vk: u32) -> bool {
        matches!(vk, 0x10 | 0xA0 | 0xA1)
    }

    fn test_key_down(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, _lparam: LPARAM) -> Result<bool> {
        let vk = wparam.0 as u32;
        if Self::is_shift_vk(vk) {
            return Ok(false);
        }

        if !self.active.get() {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_TEST_INACTIVE);
            return Ok(false);
        }
        // §5.4: the three blocks pass every key. With an empty composition the connection is checked further down (and the host
        // started from here when it is missing: explorer asks this first).
        if client::blocked() {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_TEST_UNUSABLE);
            return Ok(false);
        }
        let ctx = pic.ok()?;
        if !self.keyboard_open() {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_TEST_CLOSED);
            return Ok(false);
        }
        if !Self::context_usable(ctx) {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_TEST_CONTEXT);
            return Ok(false);
        }
        let mods = read_mods();
        let has_pending = client::has_pending_key();
        let has_comp = self.comp.borrow().is_some();
        let ascii_mode = self.is_ascii_mode(ctx);
        let cjk_spacing_han = self.cjk_spacing_active() && self.last_char_kind.get() == LastCharKind::Han;
        let live_cfg = if has_pending { None } else { client::config() };
        match decide_test_key_down(
            vk,
            mods,
            has_comp,
            self.sel_open.get(),
            self.page_keys_open.get(),
            has_pending,
            ascii_mode,
            cjk_spacing_han,
            live_cfg,
        ) {
            TestKeyDecision::Eat => {
                // SAFETY: no preconditions.
                timing::diag_value(timing::EV_TEST_TRUE_THREAD, unsafe { GetCurrentThreadId() } as u64);
                Ok(true)
            }
            TestKeyDecision::NeedReadyCheck(k) => {
                // §5.4, §5.6: a key that would only pass through must be refused here, not let go in OnKeyDown (an IMM32 host loses it).
                if !client::ready() {
                    timing::diag(timing::EV_TEST_UNUSABLE);
                    self.last_char_kind.set(cjk_spacing::passthrough_next_kind(vk, mods));
                    return Ok(false);
                }
                // A connection made or replaced just now may belong to a host with another ClientConfig: decide again with the live one.
                let eat = client::config().is_some_and(|cfg| may_eat(&cfg, false, false, k));
                if eat {
                    // SAFETY: no preconditions.
                    timing::diag_value(timing::EV_TEST_TRUE_THREAD, unsafe { GetCurrentThreadId() } as u64);
                } else {
                    self.last_char_kind.set(cjk_spacing::passthrough_next_kind(vk, mods));
                }
                Ok(eat)
            }
            TestKeyDecision::PassKeepKind => Ok(false),
            TestKeyDecision::PassUpdateKind => {
                self.last_char_kind.set(cjk_spacing::passthrough_next_kind(vk, mods));
                Ok(false)
            }
        }
    }

    fn test_key_up(&self, _pic: Ref<'_, ITfContext>, _wparam: WPARAM, _lparam: LPARAM) -> Result<bool> {
        Ok(false)
    }

    fn key_up(&self, _pic: Ref<'_, ITfContext>, _wparam: WPARAM, _lparam: LPARAM) -> Result<bool> {
        Ok(false)
    }

    fn key_down(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, _lparam: LPARAM) -> Result<bool> {
        let vk = wparam.0 as u32;
        if Self::is_shift_vk(vk) {
            return Ok(false);
        }
        let t0 = timing::now_us();
        // Every key: an edit session the poll timer asked for before it must not ask or write after it,
        // and any deferred poll presentation is invalidated.
        self.poller.borrow_mut().key();
        self.invalidate_presentation();
        // SAFETY: no preconditions.
        timing::diag_value(timing::EV_KEYDOWN_THREAD, unsafe { GetCurrentThreadId() } as u64);
        if !self.active.get() {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_KD_INACTIVE);
            return Ok(false);
        }
        if client::blocked() {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_KD_UNUSABLE);
            return Ok(false);
        }
        let ctx = pic.ok()?.clone();
        if !self.keyboard_open() {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_KD_CLOSED);
            return Ok(false);
        }
        if !Self::context_usable(&ctx) {
            self.last_char_kind.set(LastCharKind::Unknown);
            timing::diag(timing::EV_KD_CONTEXT);
            return Ok(false);
        }
        let mods = read_mods();
        let ascii_mode = self.is_ascii_mode(&ctx);
        if client::has_pending_key() && vk == 0x1B && !mods.alt && !mods.win && !mods.ctrl {
            let me = ctx_id(&ctx);
            let tid = self.tid.get();
            let atoms = self.atoms();
            let sink: ITfCompositionSink = self.to_interface();
            let svc = self.to_object();
            let spacing_on = self.cjk_spacing_active();
            let ctx2 = ctx.clone();
            let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
                let svc = svc.get();
                let mut port = RealPendingKeyPort::new(svc, ec, &ctx2, tid, me, atoms, &sink, spacing_on);
                let _ = process_pending_escape(&mut port);
                Ok(())
            });
            if granted.is_err() {
                client::escape_pending_key();
                self.clear_pending_key_meta();
                self.end_own_composition();
                if let Err(e) = &granted {
                    timing::diag_value(timing::EV_KEY_SESSION_REFUSED, e.code().0 as u32 as u64);
                }
                return Ok(false);
            }
            self.cand_closed();
            self.poll_ended();
            return Ok(true);
        }
        if client::has_pending_key() {
            let me = ctx_id(&ctx);
            let tid = self.tid.get();
            let atoms = self.atoms();
            let sink: ITfCompositionSink = self.to_interface();
            let svc = self.to_object();
            let spacing_on = self.cjk_spacing_active();
            let outcome = Rc::new(Cell::new(Outcome::default()));
            let (o2, ctx2) = (outcome.clone(), ctx.clone());
            let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
                let svc = svc.get();
                let mut port = RealPendingKeyPort::new(svc, ec, &ctx2, tid, me, atoms, &sink, spacing_on);
                let res = process_next_key_during_pending(&mut port, vk, mods, ascii_mode, t0);
                let out = match res {
                    NextKeyOutcome::Applied { applied, emit_ev_key } => Outcome {
                        ran: applied.ran,
                        eaten: applied.eaten,
                        page_keys_open: applied.page_keys_open,
                        sel_open: applied.sel_open,
                        action: applied.action,
                        pending: applied.pending,
                        pred_pending: applied.pred_pending,
                        emit_ev_key,
                        t_out: applied.t_out,
                        ..Default::default()
                    },
                    NextKeyOutcome::EnteredPendingWithUi(applied_n) => Outcome {
                        ran: false,
                        eaten: true,
                        page_keys_open: applied_n.page_keys_open,
                        sel_open: applied_n.sel_open,
                        action: applied_n.action,
                        keep_ui: false,
                        entered_pending: true,
                        ..Default::default()
                    },
                    NextKeyOutcome::EnteredPendingKeepUi => Outcome {
                        eaten: true,
                        keep_ui: true,
                        entered_pending: true,
                        ..Default::default()
                    },
                    NextKeyOutcome::KeepStillPending => Outcome {
                        eaten: true,
                        keep_ui: true,
                        still_pending: true,
                        ..Default::default()
                    },
                    NextKeyOutcome::Aborted { eaten } => Outcome {
                        eaten,
                        pass: true,
                        ..Default::default()
                    },
                    NextKeyOutcome::Passthrough => Outcome::default(),
                };
                o2.set(out);
                Ok(())
            });
            if let Err(e) = &granted {
                timing::diag_value(timing::EV_KEY_SESSION_REFUSED, e.code().0 as u32 as u64);
                self.poll_sync();
                return Ok(false);
            }
            let o = outcome.take();
            if o.still_pending {
                cand::prewarm();
                self.poll_sync();
                return Ok(true);
            }
            if o.entered_pending {
                cand::prewarm();
                if !o.keep_ui {
                    self.page_keys_open.set(o.page_keys_open);
                    self.sel_open.set(o.sel_open);
                    self.apply_row_action(o.action);
                }
                self.poller.borrow_mut().enter_pending_key(client::now_ms());
                self.poll_sync();
                return Ok(true);
            }
            if o.pass {
                self.cand_closed();
                self.poll_ended();
                return Ok(o.eaten);
            }
            if o.ran || o.eaten {
                if o.eaten {
                    cand::prewarm();
                }
                self.page_keys_open.set(o.page_keys_open);
                self.sel_open.set(o.sel_open);
                self.apply_row_action(o.action);
            }
            if o.ran {
                if o.emit_ev_key {
                    timing::record(timing::EV_KEY, t0, timing::now_us());
                }
                let comp_open = self.comp.borrow().is_some();
                self.poller.borrow_mut().key_answered(o.pending && comp_open, o.pred_pending && comp_open, client::now_ms(), o.t_out, timing::record);
                self.poll_sync();
            } else if o.eaten {
                self.poll_ended();
            }
            return Ok(o.eaten);
        }
        let window = self.sel_open.get();
        let composing_now = self.comp.borrow().is_some() || window;
        if ascii_mode && !composing_now {
            if self.cjk_spacing_active() && self.last_char_kind.get() == LastCharKind::Han {
                if let Some(ch) = cjk_spacing::strict_ascii_alnum(vk, mods) {
                    let tid = self.tid.get();
                    let svc = self.to_object();
                    let ctx2 = ctx.clone();
                    let ok = Rc::new(Cell::new(false));
                    let ok2 = ok.clone();
                    let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
                        let svc = svc.get();
                        let mut kind = svc.last_char_kind.get();
                        let r = doc::insert_spaced_ascii(ec, &ctx2, ch, &mut kind);
                        svc.last_char_kind.set(if r.is_ok() { kind } else { LastCharKind::Unknown });
                        ok2.set(r.is_ok());
                        r
                    });
                    if let Err(e) = &granted {
                        self.last_char_kind.set(LastCharKind::Unknown);
                        timing::diag_value(timing::EV_KEY_SESSION_REFUSED, e.code().0 as u32 as u64);
                    }
                    return Ok(granted.is_ok() && ok.get());
                }
            }
            self.last_char_kind.set(cjk_spacing::passthrough_next_kind(vk, mods));
            return Ok(false);
        }
        let Some(raw_k) = map_key(vk, mods, self.page_keys_open.get()) else {
            if !composing_now {
                self.last_char_kind.set(cjk_spacing::passthrough_next_kind(vk, mods));
            }
            timing::diag(timing::EV_KD_UNMAPPED);
            return Ok(false);
        };
        let k = if ascii_mode && composing_now && self.ascii_on_cfg() {
            keys::translate_ascii_composing(raw_k)
        } else {
            raw_k
        };
        let me = ctx_id(&ctx);
        let tid = self.tid.get();
        let atoms = self.atoms();
        let sink: ITfCompositionSink = self.to_interface();
        let svc = self.to_object();
        let spacing_on = self.cjk_spacing_active();
        let outcome = Rc::new(Cell::new(Outcome::default()));
        let (o2, ctx2) = (outcome.clone(), ctx.clone());
        // Step 2: everything happens inside the edit session. If the app refuses the synchronous request nothing is sent to the host.
        let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
            let svc = svc.get();
            let comp_range = svc.comp.borrow().as_ref().and_then(|c| {
                if c.ctx.as_raw() != ctx2.as_raw() {
                    return None;
                }
                // SAFETY: live composition verified to belong to `ctx2` in `ec`.
                unsafe { c.composition.GetRange().ok() }
            });
            let composing = svc.comp.borrow().is_some();
            let composing_before = composing || svc.sel_open.get();
            // WIN-W4 §1.3 (F8): sample `GUID_PROP_INPUTSCOPE` & Win32 Edit/RichEdit `ES_PASSWORD` before every `ClientMsg::Key` inside the sync edit session.
            // SAFETY: `ec` is the active edit session cookie for `ctx2`.
            let privacy = unsafe { crate::privacy_gate::sample_context(ec, &ctx2, comp_range.as_ref()) };
            svc.last_field_sensitive.set(!privacy.allow_learning);
            let allow_learning = svc.active.get() && privacy.allow_learning;
            // WIN-W5 §1.1, §1.2: read left context ONLY at composition start on a character key (no mod or Shift),
            // when active (not TF_TMAE_SECUREMODE), token-allowed, and not a privacy-blocked / unknown app.
            let left_context = if svc.active.get()
                && !composing
                && !svc.sel_open.get()
                && leftctx::should_read_for_key(k)
                && client::allows_left_context()
            {
                match appinfo::process_info() {
                    Some(info) if !info.privacy_blocked => doc::read_left_context(ec, &ctx2, info.is_terminal),
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            let reply = client::key(me, k, composing, allow_learning, left_context);
            // Event 66 starts when the answer is in hand.
            let t_out = timing::now_us();
            let out = match reply {
                Reply::Out(o) => o,
                Reply::Pending => {
                    let _old_meta = svc.pending_key_meta.borrow_mut().replace(PendingKeyMeta {
                        vk,
                        mods: mods_to_bits(mods),
                        // Entering PendingKey returns Ok(true) (pfEaten = TRUE) from OnKeyDown, so deferred reap
                        // must treat the key as claimed when checking Rule 21 printable-ASCII passthrough.
                        composing_before: true,
                        t_start_us: t0,
                    });
                    let _old_ctx = svc.pending_ctx.borrow_mut().replace(ctx2.clone());
                    o2.set(Outcome {
                        eaten: true,
                        keep_ui: true,
                        entered_pending: true,
                        ..Default::default()
                    });
                    return Ok(());
                }
                Reply::Pass => {
                    // docs/spec/windows-tip.md §5.6, first row: with a composition open, the host's state for it is gone or out of reach.
                    // The composition ends here (underline off, the text stays) and the key is eaten. Without one the key goes to the app.
                    svc.last_char_kind.set(LastCharKind::Unknown);
                    let open = svc.comp.borrow_mut().take();
                    *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                    if let Some(c) = open {
                        end_stale(ec, &ctx2, tid, c);
                        o2.set(Outcome { eaten: true, ..Default::default() });
                    }
                    return Ok(());
                }
            };
            o2.set(Outcome { ran: true, ..Default::default() });
            // A composition this instance left open while another owner took the engine is stale: end it before anything else.
            if out.took_over {
                svc.last_char_kind.set(LastCharKind::Unknown);
                let stale = svc.comp.borrow_mut().take();
                *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                if let Some(s) = stale {
                    end_stale(ec, &ctx2, tid, s);
                }
            }
            // The core returned non-zero: not handled, the document is not touched (shanjie.h).
            if out.core_error {
                return Ok(());
            }
            let mut kind = svc.last_char_kind.get();
            match doc::apply(ec, &ctx2, &svc.comp, &sink, atoms, &out, spacing_on, &mut kind) {
                Ok(()) => {
                    let eaten = if let Some(ch) = passthrough_commit_char(composing_before, &out, vk, mods) {
                        let res = if spacing_on && kind == LastCharKind::Han && cjk_spacing::strict_ascii_alnum(vk, mods).is_some() {
                            doc::insert_spaced_ascii(ec, &ctx2, ch, &mut kind)
                        } else {
                            let r = doc::insert_plain_ascii(ec, &ctx2, ch);
                            if r.is_ok() {
                                kind = cjk_spacing::passthrough_next_kind(vk, mods);
                            }
                            r
                        };
                        if res.is_ok() {
                            true
                        } else {
                            kind = LastCharKind::Unknown;
                            false
                        }
                    } else {
                        if !out.handled {
                            kind = cjk_spacing::passthrough_next_kind(vk, mods);
                        }
                        out.handled
                    };
                    svc.last_char_kind.set(kind);
                    if out.preedit.is_empty() && out.candidate_selected < 0 {
                        *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                    } else {
                        *svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, doc::highlight_span(&out));
                    }
                    // The text rectangle can only be read inside this session; the window itself is touched after it (docs/spec/windows-tip.md §3.15).
                    let page_keys_open = keys::page_keys_open(&out);
                    let sel_open = out.candidate_selected >= 0;
                    let action = capture_action(ec, &ctx2, &svc.comp, &out, t_out, privacy.suppress_cand);
                    o2.set(Outcome {
                        ran: true,
                        eaten,
                        page_keys_open,
                        sel_open,
                        action,
                        pending: out.pending,
                        pred_pending: out.pred_pending,
                        keep_ui: false,
                        t_out,
                        ..Default::default()
                    });
                }
                Err(e) => {
                    // The document and the engine disagree now: drop both sides.
                    timing::record(timing::EV_DOC_APPLY_FAILED, timing::doc_apply_site::KEY_DOWN, e.code().0 as u32 as u64);
                    svc.last_char_kind.set(LastCharKind::Unknown);
                    let open = svc.comp.borrow_mut().take();
                    *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                    if let Some(c) = open {
                        let _ = doc::end_composition(ec, &c);
                    }
                    client::release(me);
                }
            }
            Ok(())
        });
        if let Err(e) = &granted {
            timing::diag_value(timing::EV_KEY_SESSION_REFUSED, e.code().0 as u32 as u64);
        }
        let o = outcome.take();
        if o.entered_pending {
            if granted.is_ok() {
                cand::prewarm();
                self.poller.borrow_mut().enter_pending_key(client::now_ms());
                self.poll_sync();
                return Ok(true);
            }
            self.clear_pending_key_meta();
            client::transfer_pending_to_late();
            self.cand_closed();
            self.poll_ended();
            return Ok(false);
        }
        // The candidate window / prediction bar follows the answer, outside the edit session.
        if o.ran || o.eaten {
            if o.eaten {
                cand::prewarm();
            }
            if granted.is_ok() {
                self.page_keys_open.set(o.page_keys_open);
                self.sel_open.set(o.sel_open);
                self.apply_row_action(o.action);
            } else {
                self.cand_closed();
            }
        }
        if o.ran {
            // Event 3 ends after the window is updated: the DLL's whole share of one key.
            timing::record(timing::EV_KEY, t0, timing::now_us());
            if granted.is_err() {
                // The job did not finish (a panic in it): same cleanup.
                self.comp.borrow_mut().take();
                *self.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                self.last_char_kind.set(LastCharKind::Unknown);
                client::release(me);
            }
            let comp_open = granted.is_ok() && self.comp.borrow().is_some();
            self.poller.borrow_mut().key_answered(o.pending && comp_open, o.pred_pending && comp_open, client::now_ms(), o.t_out, timing::record);
            self.poll_sync();
        } else if o.eaten {
            // The composition was ended because the host was out of reach (§5.6).
            self.poll_ended();
        }
        Ok(o.eaten && granted.is_ok())
    }

    /// Mouse click / wheel / footer button action from `cand.rs` (WIN-W2 §1.3, WIN-W8 §1.2, §1.3, W8-01, W8-02).
    fn handle_cand_action(&self, action: cand::CandAction) {
        guard::run(
            (),
            || {
                if !self.active.get() {
                    return;
                }
                if matches!(action, cand::CandAction::Settings) {
                    // Shares the exact single W8-01 `launch_settings()` gate with `ITfFnConfigure::Show`.
                    let _ = launch_settings();
                    return;
                }
                if client::blocked() {
                    return;
                }
                if client::has_pending_key() {
                    match classify_cand_action_pending(client::peek_pending_key()) {
                        CandPendingAction::WaitingDiscard => {
                            timing::record(timing::EV_PENDING_KEY, timing::pending_key_ev::PICK_DISCARD, 0);
                            return;
                        }
                        CandPendingAction::NeedReapSession => {
                            self.poller.borrow_mut().key();
                            self.invalidate_presentation();
                            let ctx = self.comp.borrow().as_ref().map(|c| c.ctx.clone()).or_else(|| self.pending_ctx.borrow().clone());
                            let Some(ctx) = ctx else {
                                self.clear_pending_key_meta();
                                client::transfer_pending_to_late();
                                self.cand_closed();
                                self.poll_ended();
                                timing::record(timing::EV_PENDING_KEY, timing::pending_key_ev::PICK_DISCARD, 1);
                                return;
                            };
                            let me = ctx_id(&ctx);
                            let tid = self.tid.get();
                            let atoms = self.atoms();
                            let sink: ITfCompositionSink = self.to_interface();
                            let svc = self.to_object();
                            let spacing_on = self.cjk_spacing_active();
                            let outcome = Rc::new(Cell::new(Outcome::default()));
                            let (o2, ctx2) = (outcome.clone(), ctx.clone());
                            let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
                                let svc = svc.get();
                                let mut port = RealPendingKeyPort::new(svc, ec, &ctx2, tid, me, atoms, &sink, spacing_on);
                                match process_pending_timer_reap(&mut port) {
                                    TimerReapOutcome::Applied(applied) => o2.set(Outcome {
                                        ran: applied.ran,
                                        eaten: applied.eaten,
                                        page_keys_open: applied.page_keys_open,
                                        sel_open: applied.sel_open,
                                        action: applied.action,
                                        pending: applied.pending,
                                        pred_pending: applied.pred_pending,
                                        t_out: applied.t_out,
                                        ..Default::default()
                                    }),
                                    TimerReapOutcome::StillPending => o2.set(Outcome {
                                        still_pending: true,
                                        keep_ui: true,
                                        ..Default::default()
                                    }),
                                    TimerReapOutcome::Failed | TimerReapOutcome::ApplyFailed => o2.set(Outcome {
                                        pass: true,
                                        ..Default::default()
                                    }),
                                    TimerReapOutcome::NoPending => {}
                                }
                                Ok(())
                            });
                            timing::record(timing::EV_PENDING_KEY, timing::pending_key_ev::PICK_DISCARD, 1);
                            if granted.is_ok() {
                                let o = outcome.take();
                                if o.still_pending {
                                    self.poll_sync();
                                } else if o.ran {
                                    self.page_keys_open.set(o.page_keys_open);
                                    self.sel_open.set(o.sel_open);
                                    self.apply_row_action(o.action);
                                    let comp_open = self.comp.borrow().is_some();
                                    self.poller.borrow_mut().key_answered(o.pending && comp_open, o.pred_pending && comp_open, client::now_ms(), o.t_out, timing::record);
                                    self.poll_sync();
                                } else if o.pass {
                                    self.cand_closed();
                                    self.poll_ended();
                                } else {
                                    if let Ok(mut p) = self.poller.try_borrow_mut() {
                                        p.clear_pending_key();
                                    }
                                    self.poll_sync();
                                }
                            }
                            return;
                        }
                        CandPendingAction::Proceed => {}
                    }
                }
                if let cand::CandAction::Expand { vertical: true } = action {
                    // Strict §1.2 safety guard: NEVER send Tab to expand vertical window under key_scheme != 1.
                    if client::config().is_none_or(|c| c.key_scheme != 1) {
                        return;
                    }
                }
                self.poller.borrow_mut().key();
                self.invalidate_presentation();
                let Some(ctx) = self.comp.borrow().as_ref().map(|c| c.ctx.clone()) else {
                    self.cand_closed();
                    self.poll_ended();
                    return;
                };
                let me = ctx_id(&ctx);
                let tid = self.tid.get();
                let atoms = self.atoms();
                let sink: ITfCompositionSink = self.to_interface();
                let svc = self.to_object();
                let spacing_on = self.cjk_spacing_active();
                let outcome = Rc::new(Cell::new(Outcome::default()));
                let (o2, ctx2) = (outcome.clone(), ctx.clone());
                let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
                    let svc = svc.get();
                    if !svc.comp.borrow().as_ref().is_some_and(|c| c.ctx.as_raw() == ctx2.as_raw()) {
                        return Ok(());
                    }
                    let comp_range = svc.comp.borrow().as_ref().and_then(|c| {
                        // SAFETY: live composition verified above to belong to `ctx2` in `ec`.
                        unsafe { c.composition.GetRange().ok() }
                    });
                    // WIN-W4 §1.3 (F8): sample `GUID_PROP_INPUTSCOPE` & Win32 Edit/RichEdit `ES_PASSWORD` inside the sync edit session.
                    // SAFETY: `ec` is the active edit session cookie for `ctx2`.
                    let privacy = unsafe { crate::privacy_gate::sample_context(ec, &ctx2, comp_range.as_ref()) };
                    svc.last_field_sensitive.set(!privacy.allow_learning);
                    let reply = match action {
                        cand::CandAction::Pick(index) => client::pick(me, index),
                        cand::CandAction::Page(delta) => client::page(me, delta),
                        cand::CandAction::Expand { vertical } => {
                            let kind = if vertical { 13 /* TAB */ } else { 10 /* DOWN */ };
                            let allow_learning = svc.active.get() && privacy.allow_learning;
                            client::key(me, Key { kind, ch: 0, modifiers: 0 }, true, allow_learning, Vec::new())
                        }
                        cand::CandAction::Settings => return Ok(()),
                    };
                    let t_out = timing::now_us();
                    let out = match reply {
                        Reply::Out(o) => o,
                        Reply::Pending => {
                            let vk = match action {
                                cand::CandAction::Expand { vertical: true } => 0x09,
                                cand::CandAction::Expand { vertical: false } => 0x28,
                                _ => 0,
                            };
                            let _old_meta = svc.pending_key_meta.borrow_mut().replace(PendingKeyMeta {
                                vk,
                                mods: 0,
                                composing_before: true,
                                t_start_us: t_out,
                            });
                            let _old_ctx = svc.pending_ctx.borrow_mut().replace(ctx2.clone());
                            o2.set(Outcome {
                                eaten: true,
                                keep_ui: true,
                                entered_pending: true,
                                ..Default::default()
                            });
                            return Ok(());
                        }
                        Reply::Pass => {
                            svc.last_char_kind.set(LastCharKind::Unknown);
                            let open = svc.comp.borrow_mut().take();
                            *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                            if let Some(c) = open {
                                end_stale(ec, &ctx2, tid, c);
                            }
                            o2.set(Outcome { eaten: true, ..Default::default() });
                            return Ok(());
                        }
                    };
                    if out.took_over {
                        svc.last_char_kind.set(LastCharKind::Unknown);
                        let stale = svc.comp.borrow_mut().take();
                        *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                        if let Some(s) = stale {
                            end_stale(ec, &ctx2, tid, s);
                        }
                    }
                    // On `core_error && !took_over` (`rc == 2`), preserve document, UI, last_char_kind, and in-flight poll flags!
                    if out.core_error {
                        o2.set(Outcome {
                            ran: true,
                            keep_ui: !out.took_over,
                            pending: out.pending,
                            pred_pending: out.pred_pending,
                            t_out,
                            ..Default::default()
                        });
                        return Ok(());
                    }
                    if matches!(action, cand::CandAction::Page(_)) && !out.handled {
                        o2.set(Outcome {
                            ran: true,
                            keep_ui: true,
                            pending: out.pending,
                            pred_pending: out.pred_pending,
                            t_out,
                            ..Default::default()
                        });
                        return Ok(());
                    }
                    let mut kind = svc.last_char_kind.get();
                    match doc::apply(ec, &ctx2, &svc.comp, &sink, atoms, &out, spacing_on, &mut kind) {
                        Ok(()) => {
                            svc.last_char_kind.set(kind);
                            if out.preedit.is_empty() && out.candidate_selected < 0 {
                                *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                            } else {
                                *svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, doc::highlight_span(&out));
                            }
                            let page_keys_open = keys::page_keys_open(&out);
                            let sel_open = out.candidate_selected >= 0;
                            let action = capture_action(ec, &ctx2, &svc.comp, &out, t_out, privacy.suppress_cand);
                            o2.set(Outcome {
                                ran: true,
                                eaten: out.handled,
                                page_keys_open,
                                sel_open,
                                action,
                                pending: out.pending,
                                pred_pending: out.pred_pending,
                                keep_ui: false,
                                t_out,
                                ..Default::default()
                            });
                        }
                        Err(e) => {
                            timing::record(timing::EV_DOC_APPLY_FAILED, timing::doc_apply_site::CAND_ACTION, e.code().0 as u32 as u64);
                            svc.last_char_kind.set(LastCharKind::Unknown);
                            let open = svc.comp.borrow_mut().take();
                            *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                            if let Some(c) = open {
                                let _ = doc::end_composition(ec, &c);
                            }
                            client::release(me);
                        }
                    }
                    Ok(())
                });
                let o = outcome.take();
                if o.entered_pending {
                    if granted.is_ok() {
                        self.poller.borrow_mut().enter_pending_key(client::now_ms());
                        self.poll_sync();
                        return;
                    }
                    self.clear_pending_key_meta();
                    client::transfer_pending_to_late();
                    self.cand_closed();
                    self.poll_ended();
                    return;
                }
                if o.ran || o.eaten {
                    if granted.is_ok() {
                        if !o.keep_ui {
                            self.page_keys_open.set(o.page_keys_open);
                            self.sel_open.set(o.sel_open);
                            self.apply_row_action(o.action);
                        }
                    } else {
                        self.cand_closed();
                    }
                }
                if o.ran {
                    if granted.is_err() {
                        self.comp.borrow_mut().take();
                        *self.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                        self.last_char_kind.set(LastCharKind::Unknown);
                        client::release(me);
                    }
                    let comp_open = granted.is_ok() && self.comp.borrow().is_some();
                    self.poller.borrow_mut().key_answered(o.pending && comp_open, o.pred_pending && comp_open, client::now_ms(), o.t_out, timing::record);
                    self.poll_sync();
                } else if o.eaten {
                    self.poll_ended();
                }
            },
            || {
                self.clear_pending_key_meta();
                client::reset_after_panic();
                drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
                let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0, None));
                self.last_char_kind.set(LastCharKind::Unknown);
                self.cand_closed();
                modehint::hide();
                self.poll_ended();
            },
        );
    }

    fn composition_terminated(&self, ecwrite: u32, pcomposition: Ref<'_, ITfComposition>) -> Result<()> {
        self.guarded(|| {
            self.last_char_kind.set(LastCharKind::Unknown);
            // Only the composition this instance holds (the same interface pointer) is cleared; any other one is not ours to touch.
            let Ok(done) = pcomposition.ok() else { return Ok(()) };
            let open = {
                let mut slot = self.comp.borrow_mut();
                if slot.as_ref().is_some_and(|c| same_com_identity(&c.composition, done)) {
                    slot.take()
                } else {
                    None
                }
            };
            if let Some(c) = open {
                *self.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                // The window goes with the composition; this runs inside an edit session, so the window hides a moment later from its own timer (cand.rs).
                self.page_keys_open.set(false);
                self.sel_open.set(false);
                self.invalidate_presentation();
                self.kill_inertia_timer();
                if let Ok(mut pr) = self.presentation.try_borrow_mut() {
                    pr.clear_inertia();
                }
                cand::hide_later();
                self.poll_ended();
                // The app ended it; the text is already in the document as displayed. Only the underline and the host's state are left.
                // SAFETY: live interfaces; best effort.
                unsafe {
                    if let (Ok(range), Ok(p)) = (done.GetRange(), c.ctx.GetProperty(&GUID_PROP_ATTRIBUTE)) {
                        let _ = p.Clear(ecwrite, &range);
                    }
                }
                process_focus_transfer(&mut WinFocusPort(self), Some(ctx_id(&c.ctx)));
            }
            Ok(())
        })
    }
}

#[cfg(windows)]
impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32) -> Result<()> {
        self.activate(ptim, tid, 0)
    }
    fn Deactivate(&self) -> Result<()> {
        self.deactivate()
    }
}

#[cfg(windows)]
impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32, dwflags: u32) -> Result<()> {
        self.activate(ptim, tid, dwflags)
    }
}

#[cfg(windows)]
impl ITfKeyEventSink_Impl for TextService_Impl {
    fn OnSetFocus(&self, _fforeground: BOOL) -> Result<()> {
        Ok(())
    }
    fn OnTestKeyDown(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        self.guarded_key(|| self.test_key_down(pic, wparam, lparam))
    }
    fn OnTestKeyUp(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        self.guarded_key(|| self.test_key_up(pic, wparam, lparam))
    }
    fn OnKeyDown(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        self.guarded_key(|| self.key_down(pic, wparam, lparam))
    }
    fn OnKeyUp(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        self.guarded_key(|| self.key_up(pic, wparam, lparam))
    }
    fn OnPreservedKey(&self, _pic: Ref<'_, ITfContext>, _rguid: *const GUID) -> Result<BOOL> {
        Ok(FALSE)
    }
}

#[cfg(windows)]
impl ITfCompositionSink_Impl for TextService_Impl {
    fn OnCompositionTerminated(&self, ecwrite: u32, pcomposition: Ref<'_, ITfComposition>) -> Result<()> {
        self.composition_terminated(ecwrite, pcomposition)
    }
}

#[cfg(windows)]
impl ITfThreadMgrEventSink_Impl for TextService_Impl {
    fn OnInitDocumentMgr(&self, _pdim: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    /// The document manager goes away: it leaves `seen_dims`, `ascii_dims`, and `last_focus_dim` (a new one may later get the same address).
    fn OnUninitDocumentMgr(&self, pdim: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.guarded(|| {
            let mut removed_ascii = false;
            if let Ok(d) = pdim.ok() {
                self.seen_dims.borrow_mut().retain(|x| !same_com_identity(x, d));
                {
                    let mut dims = self.ascii_dims.borrow_mut();
                    let before = dims.len();
                    dims.retain(|x| !same_com_identity(x, d));
                    removed_ascii = dims.len() != before;
                }
                {
                    let mut last = self.last_focus_dim.borrow_mut();
                    if last.as_ref().is_some_and(|x| same_com_identity(x, d)) {
                        *last = None;
                    }
                }
            }
            if removed_ascii {
                self.sync_langbar_icon(false);
            }
            Ok(())
        })
    }
    /// A different document got the focus: the composition of the old one ends, its text stays.
    fn OnSetFocus(&self, pdimfocus: Ref<'_, ITfDocumentMgr>, _pdimprevfocus: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.guarded(|| {
            self.last_char_kind.set(LastCharKind::Unknown);
            self.last_field_sensitive.set(false);
            modehint::hide();
            self.end_own_composition();
            if let Ok(d) = pdimfocus.ok() {
                *self.last_focus_dim.borrow_mut() = Some(d.clone());
                self.open_if_new(Some(d));
            }
            if self.active.get() && self.comp.borrow().is_none() {
                let pending_ctx = self.pending_ctx.borrow_mut().take();
                let release_ctx = pending_ctx.as_ref().map(ctx_id);
                process_focus_transfer(&mut WinFocusPort(self), release_ctx);
                if pending_ctx.is_some() {
                    self.poll_ended();
                }
                client::get_config();
            }
            self.sync_langbar_icon(false);
            Ok(())
        })
    }
    fn OnPushContext(&self, _pic: Ref<'_, ITfContext>) -> Result<()> {
        Ok(())
    }
    fn OnPopContext(&self, _pic: Ref<'_, ITfContext>) -> Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
impl ITfThreadFocusSink_Impl for TextService_Impl {
    fn OnSetThreadFocus(&self) -> Result<()> {
        self.guarded(|| {
            self.last_char_kind.set(LastCharKind::Unknown);
            self.last_field_sensitive.set(false);
            if let Some(m) = self.thread_mgr.borrow().clone() {
                // SAFETY: live interface; `thread_mgr` borrow dropped before COM call.
                if let Ok(d) = unsafe { m.GetFocus() } {
                    *self.last_focus_dim.borrow_mut() = Some(d);
                }
            }
            self.open_if_new(None);
            if self.active.get() && self.comp.borrow().is_none() {
                let pending_ctx = self.pending_ctx.borrow_mut().take();
                let release_ctx = pending_ctx.as_ref().map(ctx_id);
                process_focus_transfer(&mut WinFocusPort(self), release_ctx);
                if pending_ctx.is_some() {
                    self.poll_ended();
                }
                client::get_config();
            }
            self.sync_langbar_icon(false);
            Ok(())
        })
    }
    /// The focus went to another thread (another window of the same process included).
    fn OnKillThreadFocus(&self) -> Result<()> {
        self.guarded(|| {
            self.last_char_kind.set(LastCharKind::Unknown);
            self.last_field_sensitive.set(false);
            modehint::hide();
            self.end_own_composition();
            Ok(())
        })
    }
}

#[cfg(windows)]
impl ITfDisplayAttributeProvider_Impl for TextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        guard::com(|| Ok(DisplayEnum::new().into()))
    }
    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        guard::com(|| {
            if guid.is_null() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            // SAFETY: checked non-null; TSF passes a valid GUID pointer.
            let g = unsafe { *guid };
            if g == DISPLAY_ATTR_COMPOSING {
                Ok(DisplayInfo::composing().into())
            } else if g == DISPLAY_ATTR_ACTIVE {
                Ok(DisplayInfo::active().into())
            } else {
                Err(Error::from_hresult(E_INVALIDARG))
            }
        })
    }
}

#[cfg(windows)]
fn configure_display_name() -> &'static str {
    if cfg!(feature = "release-ids") {
        "善解輸入法設定"
    } else {
        "善解輸入法（開發版）設定"
    }
}

/// W1-01 / W8-01 caller token allowlist for launching `shanjie-settings.exe`:
/// rejects service accounts, session 0, elevated, non-Medium integrity, AppContainer, and restricted tokens.
/// Packaged Medium callers (e.g. Windows Settings, packaged Notepad) are allowed and broken out via `DESKTOP_APP_POLICY`.
#[cfg(windows)]
pub(crate) fn token_allows_settings(f: &token::Facts) -> bool {
    !token::is_service_account(&f.user)
        && f.session != 0
        && !f.elevated
        && f.integrity == token::MEDIUM_RID
        && f.app_container.is_none()
        && !f.restricted
}

/// Cached per-process token check used to hide/disable the candidate window settings gear button (W8-01).
/// `launch_settings()` still re-enforces `token_allows_settings()` unconditionally on every call.
#[cfg(windows)]
pub(crate) fn can_launch_settings() -> bool {
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    *ALLOWED.get_or_init(|| token::process_facts().is_some_and(|f| token_allows_settings(&f)))
}

/// 2-second rate limiter shared by `ITfFnConfigure::Show` and the candidate window gear button (W8-01).
#[cfg(windows)]
fn rate_limit_allow(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_some_and(|t| now.saturating_duration_since(t) < SHOW_RATE_LIMIT) {
        return false;
    }
    *last = Some(now);
    true
}

/// Launches sibling `shanjie-settings.exe` safely (WIN-W1 §1.5, W1-01, WIN-W8 §1.2, W8-01).
/// Shared single entry point for BOTH `ITfFnConfigure::Show` AND the candidate window settings gear button.
#[cfg(windows)]
pub(crate) fn launch_settings() -> Result<()> {
    // 1. Strict caller token gate (unconditionally enforced even on spoofed clicks).
    let Some(f) = token::process_facts() else {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    };
    if !token_allows_settings(&f) {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    }

    // 2. 2-second rate limit so repeated clicks/calls cannot spawn a storm of settings processes.
    {
        let mut last = LAST_SHOW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !rate_limit_allow(&mut last, Instant::now()) {
            return Ok(());
        }
    }

    // 3. Strictly resolve `<dll_dir>\shanjie-settings.exe` from this DLL's own path.
    let dir = crate::dll::module_path().and_then(|p| p.parent().map(|d| d.to_path_buf())).ok_or_else(guard::fail)?;
    let exe = dir.join("shanjie-settings.exe");
    let app_w: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let dir_w: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();

    // 4. Build a clean user environment block (no host app env vars inherited).
    let mut htok = HANDLE::default();
    // SAFETY: pseudo handle of current process; closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut htok) }.map_err(|_| guard::fail())?;
    let mut env_block: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `htok` has TOKEN_QUERY | TOKEN_DUPLICATE; `bInherit = false`; freed with `DestroyEnvironmentBlock`.
    let env_ok = unsafe { CreateEnvironmentBlock(&mut env_block, Some(htok), false) };
    // SAFETY: token opened above.
    unsafe {
        let _ = CloseHandle(htok);
    }
    if env_ok.is_err() || env_block.is_null() {
        return Err(guard::fail());
    }

    let packaged = token::has_package();
    let mut pi = PROCESS_INFORMATION::default();
    let primary_flags = PROCESS_CREATION_FLAGS(settings_launch_flags(packaged));

    // SAFETY: NUL-terminated paths, live environment block (freed below), bInheritHandles = FALSE, no untrusted arguments.
    // Caller guarantees `startup_info` (and any referenced attribute list when `packaged`) stays valid across both attempts.
    let spawn = |startup_info: &STARTUPINFOW, pi: &mut PROCESS_INFORMATION| -> bool {
        unsafe {
            if CreateProcessW(
                PCWSTR(app_w.as_ptr()),
                None,
                None,
                None,
                false,
                primary_flags,
                Some(env_block),
                PCWSTR(dir_w.as_ptr()),
                startup_info,
                pi,
            )
            .is_ok()
            {
                return true;
            }
            // Capture last-error immediately before `DeleteProcThreadAttributeList` or `DestroyEnvironmentBlock` can clobber it.
            let last_err = GetLastError().0;
            let Some(fallback_flags) = settings_launch_fallback_flags(packaged, last_err) else {
                return false;
            };
            *pi = PROCESS_INFORMATION::default();
            CreateProcessW(
                PCWSTR(app_w.as_ptr()),
                None,
                None,
                None,
                false,
                PROCESS_CREATION_FLAGS(fallback_flags),
                Some(env_block),
                PCWSTR(dir_w.as_ptr()),
                startup_info,
                pi,
            )
            .is_ok()
        }
    };

    let started = if packaged {
        // SAFETY: attribute list is initialized, updated with live `policy`, used while live, and always deleted before returning.
        unsafe {
            let mut size = 0usize;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
            let mut list_buf = vec![0usize; size.div_ceil(std::mem::size_of::<usize>()).max(1)];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(list_buf.as_mut_ptr().cast());
            let mut policy = PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE;
            if InitializeProcThreadAttributeList(Some(list), 1, None, &mut size).is_ok() {
                let ok = UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY as usize,
                    Some((&mut policy as *mut u32).cast()),
                    std::mem::size_of::<u32>(),
                    None,
                    None,
                )
                .is_ok()
                    && {
                        let si = STARTUPINFOEXW {
                            StartupInfo: STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOEXW>() as u32, ..Default::default() },
                            lpAttributeList: list,
                        };
                        spawn(&si.StartupInfo, &mut pi)
                    };
                DeleteProcThreadAttributeList(list);
                ok
            } else {
                false
            }
        }
    } else {
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        spawn(&si, &mut pi)
    };

    // SAFETY: allocated by `CreateEnvironmentBlock` above.
    unsafe {
        let _ = DestroyEnvironmentBlock(env_block);
    }

    if !started {
        return Err(guard::fail());
    }
    // SAFETY: process/thread handles returned by `CreateProcessW`.
    unsafe {
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

#[cfg(windows)]
impl ITfFunctionProvider_Impl for TextService_Impl {
    fn GetType(&self) -> Result<GUID> {
        guard::com(|| Ok(CLSID_SHANJIE))
    }

    fn GetDescription(&self) -> Result<BSTR> {
        guard::com(|| Ok(BSTR::from(configure_display_name())))
    }

    fn GetFunction(&self, rguid: *const GUID, riid: *const GUID) -> Result<IUnknown> {
        guard::com(|| {
            if rguid.is_null() || riid.is_null() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            // SAFETY: checked non-null; TSF passes valid GUID pointers.
            let (g, iid) = unsafe { (*rguid, *riid) };
            if g != GUID::zeroed() && g != CLSID_SHANJIE {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            if iid != ITfFnConfigure::IID && iid != ITfFunction::IID && iid != IUnknown::IID {
                return Err(Error::from_hresult(E_NOINTERFACE));
            }
            let cfg: ITfFnConfigure = self.to_interface();
            Ok(cfg.into())
        })
    }
}

#[cfg(windows)]
impl ITfFunction_Impl for TextService_Impl {
    fn GetDisplayName(&self) -> Result<BSTR> {
        guard::com(|| Ok(BSTR::from(configure_display_name())))
    }
}

#[cfg(windows)]
impl ITfFnConfigure_Impl for TextService_Impl {
    fn Show(&self, _hwndparent: HWND, langid: u16, rguidprofile: *const GUID) -> Result<()> {
        guard::com(|| {
            if langid != LANGID_ZH_TW || rguidprofile.is_null() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            // SAFETY: checked non-null; TSF passes a valid GUID pointer.
            let profile = unsafe { *rguidprofile };
            if profile != PROFILE_SHANJIE && profile != GUID::zeroed() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            launch_settings()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn primary_flags_include_breakaway_and_unicode_env() {
        let unpackaged = settings_launch_flags(false);
        assert_eq!(unpackaged, FLAG_CREATE_UNICODE_ENVIRONMENT | FLAG_CREATE_BREAKAWAY_FROM_JOB);
        assert_eq!(unpackaged & FLAG_EXTENDED_STARTUPINFO_PRESENT, 0);

        let packaged = settings_launch_flags(true);
        assert_eq!(packaged, FLAG_CREATE_UNICODE_ENVIRONMENT | FLAG_CREATE_BREAKAWAY_FROM_JOB | FLAG_EXTENDED_STARTUPINFO_PRESENT);
    }

    #[test]
    fn error_access_denied_retries_without_job_breakaway_and_preserves_other_flags() {
        // Non-packaged caller in a non-breakaway Job Object: strips CREATE_BREAKAWAY_FROM_JOB, keeps CREATE_UNICODE_ENVIRONMENT.
        let fallback_unpackaged = settings_launch_fallback_flags(false, WIN32_ERROR_ACCESS_DENIED);
        assert_eq!(fallback_unpackaged, Some(FLAG_CREATE_UNICODE_ENVIRONMENT));
        assert_eq!(fallback_unpackaged.unwrap() & FLAG_CREATE_BREAKAWAY_FROM_JOB, 0);
        assert_eq!(fallback_unpackaged.unwrap() & FLAG_EXTENDED_STARTUPINFO_PRESENT, 0);

        // Packaged caller in a non-breakaway Job Object: strips CREATE_BREAKAWAY_FROM_JOB,
        // keeps BOTH CREATE_UNICODE_ENVIRONMENT and EXTENDED_STARTUPINFO_PRESENT (DESKTOP_APP_POLICY override).
        let fallback_packaged = settings_launch_fallback_flags(true, WIN32_ERROR_ACCESS_DENIED);
        assert_eq!(fallback_packaged, Some(FLAG_CREATE_UNICODE_ENVIRONMENT | FLAG_EXTENDED_STARTUPINFO_PRESENT));
        assert_eq!(fallback_packaged.unwrap() & FLAG_CREATE_BREAKAWAY_FROM_JOB, 0);
    }

    #[test]
    fn non_access_denied_errors_never_retry() {
        for &err in &[0u32, 1, 2, 3, 4, 6, 87, 193, 740, u32::MAX] {
            assert_eq!(settings_launch_fallback_flags(false, err), None, "unpackaged must not retry on error {err}");
            assert_eq!(settings_launch_fallback_flags(true, err), None, "packaged must not retry on error {err}");
        }
    }

    fn rule21_out() -> Out {
        Out {
            config_gen: 1,
            ran: true,
            core_error: false,
            took_over: false,
            handled: false,
            pending: false,
            pred_pending: false,
            commit: vec![0x300C],
            preedit: Vec::new(),
            cursor_utf16: 0,
            candidate_selected: -1,
            candidate_first: 0,
            candidate_total: 0,
            candidate_vertical: 0,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates: Vec::new(),
        }
    }

    #[test]
    fn passthrough_commit_char_inserts_only_on_composing_rule21_printable_ascii() {
        let out = rule21_out();
        let plain = Mods::default();
        let shift = Mods { shift: true, ..plain };
        let caps = Mods { caps: true, ..plain };
        let caps_shift = Mods { caps: true, shift: true, ..plain };

        // Positive Rule 21 cases: composing_before = true + !handled + empty preedit + candidate_selected == -1.
        assert_eq!(passthrough_commit_char(true, &out, 0x32, shift), Some('@'));
        assert_eq!(passthrough_commit_char(true, &out, 0x33, shift), Some('#'));
        assert_eq!(passthrough_commit_char(true, &out, 0xBD, shift), Some('_'));
        assert_eq!(passthrough_commit_char(true, &out, 0x41, shift), Some('A'));
        assert_eq!(passthrough_commit_char(true, &out, 0x35, plain), Some('5'));
        assert_eq!(passthrough_commit_char(true, &out, 0x36, plain), Some('6'));

        // Rule 1 (CapsLock): core leaves preedit non-empty (never hits Rule 21), and `may_eat` refuses
        // `MOD_CAPS` in `OnTestKeyDown` so CapsLock keys pass straight to the app; if a non-empty preedit
        // ever reaches `passthrough_commit_char`, it must return None. On stale-composition `took_over`
        // (empty preedit + !handled), `passthrough_ascii` still maps US CapsLock/Space accurately.
        let rule1_non_empty = Out { commit: Vec::new(), preedit: vec![0x4F60], ..out.clone() };
        assert_eq!(passthrough_commit_char(true, &rule1_non_empty, 0x41, caps), None);
        assert_eq!(passthrough_commit_char(true, &rule1_non_empty, 0x20, caps), None);
        let took_over_empty = Out { took_over: true, commit: Vec::new(), ..out.clone() };
        assert_eq!(passthrough_commit_char(true, &took_over_empty, 0x41, caps), Some('A'));
        assert_eq!(passthrough_commit_char(true, &took_over_empty, 0x41, caps_shift), Some('a'));
        assert_eq!(passthrough_commit_char(true, &took_over_empty, 0x20, caps), Some(' '));

        // composing_before = false -> None.
        assert_eq!(passthrough_commit_char(false, &out, 0x32, shift), None);
        assert_eq!(passthrough_commit_char(false, &out, 0x41, shift), None);

        // out.handled = true -> None.
        let handled = Out { handled: true, ..out.clone() };
        assert_eq!(passthrough_commit_char(true, &handled, 0x32, shift), None);

        // out.core_error = true -> None.
        let err = Out { core_error: true, ..out.clone() };
        assert_eq!(passthrough_commit_char(true, &err, 0x32, shift), None);

        // !out.preedit.is_empty() -> None.
        let with_preedit = Out { preedit: vec![0x4F60], ..out.clone() };
        assert_eq!(passthrough_commit_char(true, &with_preedit, 0x32, shift), None);

        // out.candidate_selected >= 0 -> None.
        let with_cand = Out { candidate_selected: 0, ..out.clone() };
        assert_eq!(passthrough_commit_char(true, &with_cand, 0x32, shift), None);

        // System modifiers -> None.
        assert_eq!(passthrough_commit_char(true, &out, 0x41, Mods { ctrl: true, ..plain }), None);
        assert_eq!(passthrough_commit_char(true, &out, 0x41, Mods { alt: true, ..plain }), None);
        assert_eq!(passthrough_commit_char(true, &out, 0x41, Mods { win: true, ..plain }), None);

        // Non-printable special / navigation keys -> None.
        for vk in [0x0D, 0x1B, 0x25, 0x09, 0x08, 0x2E, 0x21, 0x70] {
            assert_eq!(passthrough_commit_char(true, &out, vk, plain), None, "vk {vk:#x}");
        }
    }

    #[test]
    fn pending_key_meta_drop_zeroes_all_fields() {
        let mut slot = std::mem::MaybeUninit::<PendingKeyMeta>::new(PendingKeyMeta {
            vk: 0x41,
            mods: 0b1011,
            composing_before: true,
            t_start_us: 0xDEAD_BEEF_CAFE_1234,
        });
        let p = slot.as_mut_ptr();
        // SAFETY: `p` points to initialized `PendingKeyMeta` inside `slot`, whose stack allocation stays live across read_volatile.
        unsafe {
            std::ptr::drop_in_place(p);
            assert_eq!(std::ptr::read_volatile(std::ptr::addr_of!((*p).vk)), 0);
            assert_eq!(std::ptr::read_volatile(std::ptr::addr_of!((*p).mods)), 0);
            assert!(!std::ptr::read_volatile(std::ptr::addr_of!((*p).composing_before)));
            assert_eq!(std::ptr::read_volatile(std::ptr::addr_of!((*p).t_start_us)), 0);
        }
    }

    #[derive(Clone, PartialEq, Eq)]
    struct TestShow {
        candidates: Vec<Vec<u16>>,
    }

    struct MockTipPort {
        meta: Option<PendingKeyMeta>,
        has_comp: bool,
        live_page_keys_open: bool,
        live_sel_open: bool,
        preedit: Vec<u16>,
        inserted_ascii: Vec<char>,
        end_stale_calls: u32,
        end_apply_err_calls: u32,
        release_calls: u32,
        released_ctxs: Vec<u64>,
        escape_calls: u32,
        transfer_late_calls: u32,
        doc_apply_err: Option<u32>,
        reap_result: ReapResult,
        send_reply: Reply,
        sent_keys: Vec<(Key, bool, bool, Vec<u16>)>,
        read_left_calls: u32,
        left_context_value: Vec<u16>,
        ascii_on_cfg: bool,
        now_us: u64,
        timings: Vec<(u32, u64, u64)>,
        kind_reset_calls: u32,
        unhandled_passthroughs: Vec<u32>,
        empty_escape_applied: bool,
    }

    impl MockTipPort {
        fn new(meta: PendingKeyMeta) -> Self {
            Self {
                meta: Some(meta),
                has_comp: true,
                live_page_keys_open: false,
                live_sel_open: false,
                preedit: "他".encode_utf16().collect(),
                inserted_ascii: Vec::new(),
                end_stale_calls: 0,
                end_apply_err_calls: 0,
                release_calls: 0,
                released_ctxs: Vec::new(),
                escape_calls: 0,
                transfer_late_calls: 0,
                doc_apply_err: None,
                reap_result: ReapResult::NoPending,
                send_reply: Reply::Pass,
                sent_keys: Vec::new(),
                read_left_calls: 0,
                left_context_value: "前文".encode_utf16().collect(),
                ascii_on_cfg: true,
                now_us: 1_800_000,
                timings: Vec::new(),
                kind_reset_calls: 0,
                unhandled_passthroughs: Vec::new(),
                empty_escape_applied: false,
            }
        }

        fn idle(meta: PendingKeyMeta) -> Self {
            Self {
                has_comp: false,
                preedit: Vec::new(),
                ..Self::new(meta)
            }
        }
    }

    impl PendingKeySessionPort<TestShow> for MockTipPort {
        fn take_pending_meta(&mut self) -> Option<PendingKeyMeta> {
            self.meta.take()
        }
        fn set_pending_meta(&mut self, meta: PendingKeyMeta) {
            self.meta = Some(meta);
        }
        fn has_comp(&self) -> bool {
            self.has_comp
        }
        fn live_page_keys_open(&self) -> bool {
            self.live_page_keys_open
        }
        fn live_sel_open(&self) -> bool {
            self.live_sel_open
        }
        fn reset_last_char_kind(&mut self) {
            self.kind_reset_calls += 1;
        }
        fn end_stale_comp(&mut self) {
            self.end_stale_calls += 1;
            self.has_comp = false;
            self.preedit.clear();
        }
        fn end_comp_on_apply_err(&mut self) {
            self.end_apply_err_calls += 1;
            self.has_comp = false;
            self.preedit.clear();
        }
        fn release_host(&mut self) {
            self.release_calls += 1;
        }
        fn doc_apply(&mut self, out: &Out) -> std::result::Result<(), u32> {
            if let Some(hr) = self.doc_apply_err {
                return Err(hr);
            }
            self.has_comp = !out.preedit.is_empty();
            self.preedit = out.preedit.clone();
            Ok(())
        }
        fn doc_apply_empty_escape(&mut self) -> bool {
            self.empty_escape_applied = true;
            self.has_comp = false;
            self.preedit.clear();
            true
        }
        fn insert_passthrough_ascii(&mut self, ch: char, _vk: u32, _mods: Mods) -> bool {
            self.inserted_ascii.push(ch);
            true
        }
        fn note_unhandled_passthrough(&mut self, vk: u32, _mods: Mods) {
            self.unhandled_passthroughs.push(vk);
        }
        fn update_last_preedit(&mut self, _out: &Out) {}
        fn capture_ui_action(&mut self, out: &Out, _t_out: u64) -> RowAction<TestShow> {
            let show = (!out.candidates.is_empty()).then(|| TestShow { candidates: out.candidates.clone() });
            crate::poll::row_action_for(out, show)
        }
        fn now_us(&self) -> u64 {
            self.now_us
        }
        fn record_timing(&mut self, event: u32, a: u64, b: u64) {
            self.timings.push((event, a, b));
        }
        fn reap_pending_key(&mut self, _wait_ms: Option<u64>) -> ReapResult {
            self.reap_result.clone()
        }
        fn escape_pending_key(&mut self) {
            self.escape_calls += 1;
        }
        fn ascii_on_cfg(&self) -> bool {
            self.ascii_on_cfg
        }
        fn allows_left_context_for(&self, k: Key) -> bool {
            crate::leftctx::should_read_for_key(k)
        }
        fn sample_allow_learning(&mut self) -> bool {
            true
        }
        fn read_left_context(&mut self) -> Vec<u16> {
            self.read_left_calls += 1;
            self.left_context_value.clone()
        }
        fn send_key(&mut self, k: Key, composing: bool, allow_learning: bool, left_context: Vec<u16>) -> Reply {
            self.sent_keys.push((k, composing, allow_learning, left_context));
            self.send_reply.clone()
        }
    }

    fn out_with(pre: &str, commit: &str, cand_sel: i32, cand_vert: u8, cands: Vec<&str>) -> Out {
        let preedit: Vec<u16> = pre.encode_utf16().collect();
        let commit_u16: Vec<u16> = commit.encode_utf16().collect();
        let candidates: Vec<Vec<u16>> = cands.into_iter().map(|s| s.encode_utf16().collect()).collect();
        let len = candidates.len() as u32;
        Out {
            config_gen: 1,
            ran: true,
            core_error: false,
            took_over: false,
            handled: true,
            pending: false,
            pred_pending: false,
            commit: commit_u16,
            cursor_utf16: preedit.len() as u32,
            preedit,
            candidate_selected: cand_sel,
            candidate_first: 0,
            candidate_total: len,
            candidate_vertical: cand_vert,
            candidate_columns: 0,
            english_run_utf16_start: 0,
            english_run_utf16_len: 0,
            active_span_utf16_start: 0,
            active_span_utf16_len: 0,
            candidates,
        }
    }

    #[test]
    fn pending_key_row3_out_n_flips_page_keys_open_before_k1_rederivation() {
        let mut port = MockTipPort::new(PendingKeyMeta {
            vk: 0x28, // VK_DOWN
            mods: 0,
            composing_before: true,
            t_start_us: 1_000_000,
        });
        port.live_page_keys_open = false;
        // Out(N) opens vertical candidate window (page_keys_open == true).
        port.reap_result = ReapResult::Out(out_with("他", "", 0, 1, vec!["他", "她"]));
        let k1_out = out_with("他", "", 1, 1, vec!["它", "塔"]);
        port.send_reply = Reply::Out(k1_out);

        // K+1 is VK_NEXT (0x22): unmapped when page_keys_open == false, mapped to KIND_PAGE_DOWN (15) after Out(N)!
        let res = process_next_key_during_pending(&mut port, 0x22, Mods::default(), false, 1_900_000);
        assert!(matches!(res, NextKeyOutcome::Applied { emit_ev_key: true, .. }));
        assert_eq!(port.sent_keys.len(), 1);
        assert_eq!(port.sent_keys[0].0.kind, 15, "PageDown re-derived from post-Out(N) page_keys_open=true");
        assert!(port.sent_keys[0].1, "composing_after == true");
    }

    #[test]
    fn pending_key_row3_out_n_ends_comp_with_ascii_mode_true_and_false_rule21_and_left_ctx() {
        // 1. ascii_mode = true and Out(N) ends composition -> local ASCII insert, zero ClientMsg::Key!
        let mut p_ascii = MockTipPort::new(PendingKeyMeta { vk: 0x0D, mods: 0, composing_before: true, t_start_us: 500_000 });
        p_ascii.reap_result = ReapResult::Out(out_with("", "他", -1, 0, vec![]));
        let res = process_next_key_during_pending(&mut p_ascii, 0x41, Mods::default(), true, 1_000_000);
        assert!(matches!(res, NextKeyOutcome::Applied { ref applied, emit_ev_key: false } if applied.eaten));
        assert!(p_ascii.sent_keys.is_empty(), "ascii_mode && !composing_after must NOT send ClientMsg::Key");
        assert_eq!(p_ascii.inserted_ascii, vec!['a']);

        // 2. ascii_mode = false and Out(N) ends composition -> K+1 reads left_context at new comp start;
        //    also verify Out(N) Rule 21 passthrough uses N's PendingKeyMeta!
        let mut p_zh = MockTipPort::new(PendingKeyMeta {
            vk: 0x32,
            mods: mods_to_bits(Mods { shift: true, ..Mods::default() }),
            composing_before: true,
            t_start_us: 500_000,
        });
        let mut out_n_rule21 = out_with("", "他", -1, 0, vec![]);
        out_n_rule21.handled = false;
        p_zh.reap_result = ReapResult::Out(out_n_rule21);
        p_zh.send_reply = Reply::Out(out_with("ㄊ", "", -1, 0, vec![]));

        let res2 = process_next_key_during_pending(&mut p_zh, 0x57 /* 'w' */, Mods::default(), false, 1_000_000);
        assert!(matches!(res2, NextKeyOutcome::Applied { emit_ev_key: true, .. }));
        assert_eq!(p_zh.inserted_ascii, vec!['@'], "Out(N) Rule 21 inserted '@' via N's PendingKeyMeta");
        assert_eq!(p_zh.read_left_calls, 1, "K+1 read left_context at new composition start");
        assert_eq!(p_zh.sent_keys.len(), 1);
        assert!(!p_zh.sent_keys[0].1, "composing_after == false");
        assert_eq!(p_zh.sent_keys[0].3, "前文".encode_utf16().collect::<Vec<u16>>());
    }

    #[test]
    fn pending_key_row3_out_n_ends_comp_k1_s0_unhandled_printable_ascii_uses_rule21() {
        // Out(N) commits/ends composition (composing_after == false); K+1 is '[' (0xDB), which OnTestKeyDown
        // already claimed while composing. Core returns handled=false in S0 -> Rule 21 must insert '[' and eat it
        // so IMM32/CUAS never swallows VK_PROCESSKEY.
        let mut p = MockTipPort::new(PendingKeyMeta { vk: 0x0D, mods: 0, composing_before: true, t_start_us: 500_000 });
        p.reap_result = ReapResult::Out(out_with("", "他", -1, 0, vec![]));
        let mut s0_unhandled = out_with("", "", -1, 0, vec![]);
        s0_unhandled.handled = false;
        p.send_reply = Reply::Out(s0_unhandled);

        let res = process_next_key_during_pending(&mut p, 0xDB /* '[' */, Mods::default(), false, 1_000_000);
        assert!(matches!(res, NextKeyOutcome::Applied { ref applied, emit_ev_key: true } if applied.eaten));
        assert_eq!(p.inserted_ascii, vec!['['], "Rule 21 inserts S0-unhandled printable ASCII claimed during PendingKey");
    }

    #[test]
    fn pending_key_row3_ascii_mode_non_printable_passes_through_and_resets_last_char_kind() {
        // ascii_mode == true, Out(N) ends composition, and K+1 is VK_RETURN (0x0D) -> must NOT swallow Enter
        // and must notify unhandled passthrough so last_char_kind resets for CjkSpacing.
        let mut p = MockTipPort::new(PendingKeyMeta { vk: 0x0D, mods: 0, composing_before: true, t_start_us: 500_000 });
        p.reap_result = ReapResult::Out(out_with("", "他", -1, 0, vec![]));
        let res = process_next_key_during_pending(&mut p, 0x0D /* Enter */, Mods::default(), true, 1_000_000);
        assert!(matches!(res, NextKeyOutcome::Applied { ref applied, emit_ev_key: false } if applied.ran && !applied.eaten));
        assert!(p.sent_keys.is_empty());
        assert!(p.inserted_ascii.is_empty());
        assert_eq!(p.unhandled_passthroughs, vec![0x0D]);
    }

    #[test]
    fn pending_key_row3_out_n_failure_aborts_k1_without_sending() {
        // Case A: reap_pending_key fails (5s timeout or broken pipe).
        let mut p1 = MockTipPort::new(PendingKeyMeta { vk: 0x41, mods: 0, composing_before: true, t_start_us: 100 });
        p1.reap_result = ReapResult::Failed { timed_out_5s: true };
        let res1 = process_next_key_during_pending(&mut p1, 0x42, Mods::default(), false, 200);
        assert!(matches!(res1, NextKeyOutcome::Aborted { eaten: true }));
        assert!(p1.sent_keys.is_empty(), "K+1 must NOT be sent when Out(N) fails");
        assert_eq!(p1.end_stale_calls, 1);
        assert!(p1.meta.is_none());

        // Case B: Out(N) arrives, doc::apply fails -> abort without sending K+1.
        let mut p2 = MockTipPort::new(PendingKeyMeta { vk: 0x41, mods: 0, composing_before: true, t_start_us: 100 });
        p2.reap_result = ReapResult::Out(out_with("他", "", -1, 0, vec![]));
        p2.doc_apply_err = Some(0x8000_4005);
        let res2 = process_next_key_during_pending(&mut p2, 0x42, Mods::default(), false, 200);
        assert!(matches!(res2, NextKeyOutcome::Aborted { eaten: true }));
        assert!(p2.sent_keys.is_empty(), "K+1 must NOT be sent when Out(N) doc::apply fails");
        assert_eq!(p2.end_apply_err_calls, 1);
        assert_eq!(p2.release_calls, 1);
        assert!(p2.timings.contains(&(timing::EV_DOC_APPLY_FAILED, timing::doc_apply_site::PENDING_REAP, 0x8000_4005)));
    }

    #[test]
    fn pending_key_row3_out_n_succeeds_while_k1_times_out_still_publishes_out_n_ui() {
        let mut port = MockTipPort::new(PendingKeyMeta { vk: 0x28, mods: 0, composing_before: true, t_start_us: 1_000 });
        port.reap_result = ReapResult::Out(out_with("他", "", 0, 1, vec!["他", "她"]));
        port.send_reply = Reply::Pending;

        let res = process_next_key_during_pending(&mut port, 0x32, Mods::default(), false, 2_000);
        match res {
            NextKeyOutcome::EnteredPendingWithUi(applied_n) => {
                assert!(applied_n.page_keys_open && applied_n.sel_open);
                assert!(matches!(applied_n.action, RowAction::Replace(Some(ref s)) if s.candidates.len() == 2));
            }
            _ => panic!("expected EnteredPendingWithUi with Out(N)'s UI"),
        }
        assert!(port.meta.as_ref().is_some_and(|m| m.vk == 0x32 && m.composing_before), "new PendingKeyMeta stored for K+1");
    }

    #[test]
    fn pending_key_row6_cand_action_discards_stale_click_waiting_and_ready_reap() {
        assert_eq!(classify_cand_action_pending(PeekPending::None), CandPendingAction::Proceed);
        assert_eq!(classify_cand_action_pending(PeekPending::Waiting), CandPendingAction::WaitingDiscard);
        assert_eq!(classify_cand_action_pending(PeekPending::Ready), CandPendingAction::NeedReapSession);
        assert_eq!(classify_cand_action_pending(PeekPending::Expired), CandPendingAction::NeedReapSession);
        assert_eq!(classify_cand_action_pending(PeekPending::Broken), CandPendingAction::NeedReapSession);

        // Ready-reap-then-discard applies Out(N) and never dispatches Pick/Page/Expand.
        let mut port = MockTipPort::new(PendingKeyMeta { vk: 0x31, mods: 0, composing_before: true, t_start_us: 1_000 });
        port.reap_result = ReapResult::Out(out_with("她", "", 0, 1, vec!["她"]));
        match process_pending_timer_reap(&mut port) {
            TimerReapOutcome::Applied(a) => assert!(a.sel_open && a.page_keys_open),
            _ => panic!("expected Applied"),
        }
        assert!(port.sent_keys.is_empty());
        assert!(port.meta.is_none());
    }

    #[test]
    fn pending_key_row7_langbar_set_ascii_guard_blocks_before_flipping_ascii_dims() {
        assert!(!should_ignore_langbar_ascii_toggle(true, false, true, false));
        assert!(should_ignore_langbar_ascii_toggle(true, false, true, true), "PendingKey blocks SetAscii before toggle_ascii_dim");
        assert!(should_ignore_langbar_ascii_toggle(false, false, true, false));
        assert!(should_ignore_langbar_ascii_toggle(true, true, true, false));
        assert!(should_ignore_langbar_ascii_toggle(true, false, false, false));
    }

    #[test]
    fn pending_key_row4_esc_zero_io_local_escape_clears_preedit_and_underline() {
        let mut port = MockTipPort::new(PendingKeyMeta { vk: 0x41, mods: 0, composing_before: true, t_start_us: 1_000 });
        assert!(process_pending_escape(&mut port));
        assert_eq!(port.escape_calls, 1);
        assert!(port.empty_escape_applied);
        assert!(!port.has_comp && port.preedit.is_empty());
        assert!(port.meta.is_none());
        assert_eq!(port.kind_reset_calls, 1);
    }

    #[test]
    fn pending_key_row5_5s_expiry_calls_end_stale() {
        let mut port = MockTipPort::new(PendingKeyMeta { vk: 0x41, mods: 0, composing_before: true, t_start_us: 1_000 });
        port.reap_result = ReapResult::Failed { timed_out_5s: true };
        assert!(matches!(process_pending_timer_reap(&mut port), TimerReapOutcome::Failed));
        assert_eq!(port.end_stale_calls, 1);
        assert!(!port.has_comp && port.preedit.is_empty());
        assert!(port.meta.is_none());
    }

    impl FocusTransferPort for MockTipPort {
        fn clear_pending_meta(&mut self) {
            self.meta = None;
        }
        fn transfer_pending_to_late(&mut self) {
            self.transfer_late_calls += 1;
        }
        fn release_host(&mut self, ctx: u64) {
            self.release_calls += 1;
            self.released_ctxs.push(ctx);
        }
    }

    #[test]
    fn pending_key_row9_focus_transfer_moves_seq_to_late_and_clears_meta() {
        let mut port = MockTipPort::new(PendingKeyMeta { vk: 0x41, mods: 0, composing_before: true, t_start_us: 1_000 });
        process_focus_transfer(&mut port, Some(7));
        assert!(port.meta.is_none());
        assert_eq!(port.transfer_late_calls, 1);
        assert_eq!(port.release_calls, 1);
        assert_eq!(port.released_ctxs, vec![7]);
    }

    #[test]
    fn test_key_down_decision_eats_space_backspace_enter_and_zhuyin_during_idle_pending_key() {
        let plain = Mods::default();
        let ms_cfg = Some(ClientConfig { key_scheme: 1, ..ClientConfig::default() });

        // Baseline idle (no PendingKey): Space/Backspace/Enter pass through; 's' needs ready() check.
        assert!(matches!(
            decide_test_key_down(0x20, plain, false, false, false, false, false, false, ms_cfg),
            TestKeyDecision::PassUpdateKind
        ));
        assert!(matches!(
            decide_test_key_down(0x08, plain, false, false, false, false, false, false, ms_cfg),
            TestKeyDecision::PassUpdateKind
        ));
        assert!(matches!(
            decide_test_key_down(0x0D, plain, false, false, false, false, false, false, ms_cfg),
            TestKeyDecision::PassUpdateKind
        ));
        assert!(matches!(
            decide_test_key_down(0x53 /* 's' */, plain, false, false, false, false, false, false, ms_cfg),
            TestKeyDecision::NeedReadyCheck(_)
        ));

        // Idle PendingKey (has_comp=false, window=false, has_pending_key=true):
        // Space (1st tone), Backspace, Enter, arrows, Esc, Zhuyin keys, and PageUp/Down are ALL eaten immediately without NeedReadyCheck.
        for vk in [0x20u32, 0x08, 0x0D, 0x25, 0x27, 0x1B, 0x53, 0x55, 0x33, 0x21, 0x22] {
            assert!(
                matches!(
                    decide_test_key_down(vk, plain, false, false, false, true, false, false, ms_cfg),
                    TestKeyDecision::Eat
                ),
                "vk {vk:#x} must be eaten during idle PendingKey without calling client::ready()"
            );
        }
        // Even if ascii_mode is toggled, active PendingKey stays Eat (Wait/reap handles K+1 safely).
        assert!(matches!(
            decide_test_key_down(0x20, plain, false, false, false, true, true, false, ms_cfg),
            TestKeyDecision::Eat
        ));
        // CapsLock, Alt/Win shortcuts, and unmapped keys (F1) still pass through without clobbering last_char_kind.
        assert!(matches!(
            decide_test_key_down(0x41, Mods { caps: true, ..plain }, false, false, false, true, false, false, ms_cfg),
            TestKeyDecision::PassKeepKind
        ));
        assert!(matches!(
            decide_test_key_down(0x41, Mods { alt: true, ..plain }, false, false, false, true, false, false, ms_cfg),
            TestKeyDecision::PassKeepKind
        ));
        assert!(matches!(
            decide_test_key_down(0x70, plain, false, false, false, true, false, false, ms_cfg),
            TestKeyDecision::PassKeepKind
        ));
    }

    #[test]
    fn idle_pending_key_next_key_reap_opens_comp_and_sends_space_or_backspace() {
        // First key 's' (0x53) entered idle PendingKey (has_comp = false), followed by Space (0x20, 1st tone).
        let mut port = MockTipPort::idle(PendingKeyMeta {
            vk: 0x53,
            mods: 0,
            composing_before: true,
            t_start_us: 1_000_000,
        });
        port.reap_result = ReapResult::Out(out_with("ㄋ", "", -1, 0, vec![]));
        port.send_reply = Reply::Out(out_with("呢", "", -1, 0, vec![]));

        let res = process_next_key_during_pending(&mut port, 0x20, Mods::default(), false, 1_800_000);
        assert!(matches!(res, NextKeyOutcome::Applied { ref applied, emit_ev_key: true } if applied.eaten));
        assert_eq!(port.sent_keys.len(), 1);
        assert_eq!(port.sent_keys[0].0.kind, 2, "Space mapped to KIND_SPACE (2)");
        assert!(port.sent_keys[0].1, "composing_after == true because Out(N) opened composition");
        assert!(port.has_comp);
        assert_eq!(port.preedit, "呢".encode_utf16().collect::<Vec<u16>>());
        assert!(port.meta.is_none());

        // Same for Backspace (0x08 -> kind 4) arriving while idle PendingKey is active.
        let mut port2 = MockTipPort::idle(PendingKeyMeta {
            vk: 0x53,
            mods: 0,
            composing_before: true,
            t_start_us: 1_000_000,
        });
        port2.reap_result = ReapResult::Out(out_with("ㄋ", "", -1, 0, vec![]));
        port2.send_reply = Reply::Out(out_with("", "", -1, 0, vec![]));
        let res2 = process_next_key_during_pending(&mut port2, 0x08, Mods::default(), false, 1_800_000);
        assert!(matches!(res2, NextKeyOutcome::Applied { ref applied, emit_ev_key: true } if applied.eaten));
        assert_eq!(port2.sent_keys[0].0.kind, 4, "Backspace mapped to KIND_BACKSPACE (4)");
        assert!(port2.sent_keys[0].1);
        assert!(!port2.has_comp);
    }

    #[test]
    fn idle_pending_key_deferred_reap_unhandled_empty_out_inserts_passthrough_ascii() {
        // 1. Timer reap on idle PendingKey (e.g. Shift+A with english_shadow or scheme-0 symbol):
        //    OnKeyDown already returned Ok(true), so !out.handled && out.preedit.is_empty() MUST insert 'A'.
        let mut port = MockTipPort::idle(PendingKeyMeta {
            vk: 0x41,
            mods: mods_to_bits(Mods { shift: true, ..Mods::default() }),
            composing_before: true,
            t_start_us: 1_000_000,
        });
        let mut unhandled_empty = out_with("", "", -1, 0, vec![]);
        unhandled_empty.handled = false;
        port.reap_result = ReapResult::Out(unhandled_empty.clone());

        match process_pending_timer_reap(&mut port) {
            TimerReapOutcome::Applied(applied) => assert!(applied.eaten, "claimed idle PendingKey inserts passthrough ASCII and reports eaten=true"),
            _ => panic!("expected TimerReapOutcome::Applied"),
        }
        assert_eq!(port.inserted_ascii, vec!['A']);
        assert!(!port.has_comp);
        assert!(port.meta.is_none());

        // 2. Next-key reap on idle PendingKey when Out(N) is !handled && empty preedit:
        //    inserts 'A' for Out(N), then K+1 ('w') sees composing_after == false and reads left_context.
        let mut port2 = MockTipPort::idle(PendingKeyMeta {
            vk: 0x41,
            mods: mods_to_bits(Mods { shift: true, ..Mods::default() }),
            composing_before: true,
            t_start_us: 1_000_000,
        });
        port2.reap_result = ReapResult::Out(unhandled_empty);
        port2.send_reply = Reply::Out(out_with("ㄊ", "", -1, 0, vec![]));

        let res2 = process_next_key_during_pending(&mut port2, 0x57, Mods::default(), false, 1_500_000);
        assert!(matches!(res2, NextKeyOutcome::Applied { emit_ev_key: true, .. }));
        assert_eq!(port2.inserted_ascii, vec!['A']);
        assert_eq!(port2.read_left_calls, 1);
        assert!(!port2.sent_keys[0].1, "composing_after == false");
    }

    #[test]
    fn idle_pending_key_esc_5s_expiry_and_focus_transfer_with_ctx_id() {
        // 1. Esc zero-I/O local escape during idle PendingKey (has_comp == false).
        let mut p_esc = MockTipPort::idle(PendingKeyMeta { vk: 0x53, mods: 0, composing_before: true, t_start_us: 1_000 });
        assert!(process_pending_escape(&mut p_esc));
        assert_eq!(p_esc.escape_calls, 1);
        assert!(!p_esc.has_comp && p_esc.preedit.is_empty());
        assert!(p_esc.meta.is_none());
        assert_eq!(p_esc.kind_reset_calls, 1);

        // 2. 5s expiry during idle PendingKey clears meta without leaving stale comp.
        let mut p_exp = MockTipPort::idle(PendingKeyMeta { vk: 0x53, mods: 0, composing_before: true, t_start_us: 1_000 });
        p_exp.reap_result = ReapResult::Failed { timed_out_5s: true };
        assert!(matches!(process_pending_timer_reap(&mut p_exp), TimerReapOutcome::Failed));
        assert!(p_exp.meta.is_none());
        assert!(!p_exp.has_comp);

        // 3. Focus transfer during idle PendingKey (comp == None) passes Some(ctx_id) from pending_ctx:
        //    invokes release_host(ctx_id), transfer_pending_to_late(), and clears meta/pending_ctx.
        let mut p_focus = MockTipPort::idle(PendingKeyMeta { vk: 0x53, mods: 0, composing_before: true, t_start_us: 1_000 });
        process_focus_transfer(&mut p_focus, Some(0xABCD));
        assert!(p_focus.meta.is_none());
        assert_eq!(p_focus.transfer_late_calls, 1);
        assert_eq!(p_focus.release_calls, 1);
        assert_eq!(p_focus.released_ctxs, vec![0xABCD]);
    }

    #[cfg(windows)]
    fn well_known_sid_bytes(kind: windows::Win32::Security::WELL_KNOWN_SID_TYPE) -> Vec<u8> {
        use windows::Win32::Security::{CreateWellKnownSid, PSID};
        let mut buf = vec![0u8; 68];
        let mut sz = buf.len() as u32;
        // SAFETY: valid buffer for well-known SID.
        unsafe { CreateWellKnownSid(kind, None, Some(PSID(buf.as_mut_ptr().cast())), &mut sz) }.expect("CreateWellKnownSid");
        buf.truncate(sz as usize);
        buf
    }

    /// W8-01 / §3.1: verifies all 6 unauthorized caller token classes are rejected by `token_allows_settings`
    /// and that the shared 2-second rate limiter throttles rapid clicks.
    #[cfg(windows)]
    #[test]
    fn launch_settings_rejects_six_token_classes_and_throttles_2s() {
        use windows::Win32::Security::WinLocalSystemSid;
        // Use current user's real non-service SID for baseline facts.
        let own = token::process_facts().expect("process token facts");
        let base = token::Facts {
            user: own.user.clone(),
            session: 1,
            integrity: token::MEDIUM_RID,
            app_container: None,
            restricted: false,
            elevated: false,
        };
        if !token::is_service_account(&base.user) {
            assert!(token_allows_settings(&base), "plain Medium interactive token is allowed");
        }

        // 1. Service account (SYSTEM)
        let mut svc = token::Facts { user: well_known_sid_bytes(WinLocalSystemSid), ..token::Facts { user: vec![], ..base } };
        assert!(!token_allows_settings(&svc), "service account rejected");
        svc.user = own.user.clone();

        // 2. Session 0
        let s0 = token::Facts { session: 0, ..token::Facts { user: own.user.clone(), ..svc } };
        assert!(!token_allows_settings(&s0), "session 0 rejected");

        // 3. Elevated
        let elev = token::Facts { elevated: true, ..token::Facts { user: own.user.clone(), ..s0 } };
        let elev = token::Facts { session: 1, ..elev };
        assert!(!token_allows_settings(&elev), "elevated token rejected");

        // 4. Non-Medium integrity (Low 0x1000 and High 0x3000)
        let low = token::Facts { integrity: 0x1000, elevated: false, ..token::Facts { user: own.user.clone(), ..elev } };
        assert!(!token_allows_settings(&low), "Low integrity rejected");
        let high = token::Facts { integrity: 0x3000, ..token::Facts { user: own.user.clone(), ..low } };
        assert!(!token_allows_settings(&high), "High integrity rejected");

        // 5. AppContainer
        let ac = token::Facts { integrity: token::MEDIUM_RID, app_container: Some(vec![1, 2, 3]), ..token::Facts { user: own.user.clone(), ..high } };
        assert!(!token_allows_settings(&ac), "AppContainer token rejected");

        // 6. Restricted token
        let restr = token::Facts { app_container: None, restricted: true, ..token::Facts { user: own.user.clone(), ..ac } };
        assert!(!token_allows_settings(&restr), "restricted token rejected");

        // 2-second rate limit throttle check.
        let t0 = Instant::now();
        let mut slot = None;
        assert!(rate_limit_allow(&mut slot, t0), "first call allowed");
        assert!(!rate_limit_allow(&mut slot, t0 + Duration::from_millis(1999)), "call within 2s throttled");
        assert!(rate_limit_allow(&mut slot, t0 + Duration::from_secs(2)), "call at >= 2s allowed");
    }

    #[cfg(windows)]
    mod win_tests {
        use super::*;
        use std::cell::Cell;
        use windows::Win32::Foundation::{E_NOTIMPL, RECT};
        use windows::Win32::UI::TextServices::{
            IEnumTfContextViews, IEnumTfContexts, IEnumTfProperties, ITfContextView, ITfContext_Impl, ITfDocumentMgr_Impl, ITfEditSession, ITfProperty, ITfRange, ITfRangeBackup,
            ITfReadOnlyProperty, TF_CONTEXT_EDIT_CONTEXT_FLAGS, TF_SELECTION, TS_STATUS,
        };
        use windows_core::{OutRef, HRESULT};

        struct MockPort {
            has_comp: bool,
            end_stale_called: bool,
            reset_kind_called: bool,
            apply_called: bool,
            cand_closed_called: Cell<bool>,
            poll_ended_called: Cell<bool>,
            page_keys_open: Cell<bool>,
            sel_open: Cell<bool>,
            hint_shown: Cell<bool>,
            key_answered_called: Cell<bool>,
            poll_sync_called: Cell<bool>,
        }

        impl Default for MockPort {
            fn default() -> Self {
                Self {
                    has_comp: true,
                    end_stale_called: false,
                    reset_kind_called: false,
                    apply_called: false,
                    cand_closed_called: Cell::new(false),
                    poll_ended_called: Cell::new(false),
                    page_keys_open: Cell::new(true),
                    sel_open: Cell::new(true),
                    hint_shown: Cell::new(false),
                    key_answered_called: Cell::new(false),
                    poll_sync_called: Cell::new(false),
                }
            }
        }

        impl SetAsciiSessionPort for MockPort {
            fn end_stale_comp(&mut self) {
                self.end_stale_called = true;
                self.has_comp = false;
            }
            fn reset_last_char_kind(&mut self) {
                self.reset_kind_called = true;
            }
            fn apply_out(&mut self, _out: &Out) -> bool {
                self.apply_called = true;
                true
            }
            fn capture_cand(&mut self, _out: &Out, _t_out: u64) -> Option<cand::Show> {
                None
            }
            fn capture_hint(&mut self, _out: &Out, t_out: u64) -> Option<cand::HintShow> {
                Some(cand::HintShow { rect: RECT::default(), owner: HWND::default(), t_out })
            }
            fn capture_modehint(&mut self) -> Option<modehint::HintTarget> {
                Some(modehint::HintTarget { rect: RECT::default(), owner: HWND::default() })
            }
            fn has_comp(&self) -> bool {
                self.has_comp
            }
            fn on_apply_err(&mut self) {}
        }

        impl SetAsciiOuterPort for MockPort {
            fn cand_closed(&self) {
                self.page_keys_open.set(false);
                self.sel_open.set(false);
                self.cand_closed_called.set(true);
            }
            fn poll_ended(&self) {
                self.poll_ended_called.set(true);
            }
            fn apply_ui(&self, page_keys_open: bool, sel_open: bool, action: RowAction<PopupShow>) {
                self.page_keys_open.set(page_keys_open);
                self.sel_open.set(sel_open);
                match action {
                    RowAction::Replace(Some(PopupShow::Hint(_))) => {
                        self.hint_shown.set(true);
                    }
                    RowAction::Replace(Some(PopupShow::Cand(_))) => {
                        self.hint_shown.set(false);
                    }
                    RowAction::Replace(None) | RowAction::Hide | RowAction::KeepWaitingOrHide => {
                        self.hint_shown.set(false);
                        self.cand_closed_called.set(true);
                    }
                }
            }
            fn key_answered(&self, _pending: bool, _pred_pending: bool, _t_out: u64) {
                self.key_answered_called.set(true);
            }
            fn poll_sync(&self) {
                self.poll_sync_called.set(true);
            }
        }

        fn base_out() -> Out {
            Out {
                config_gen: 1,
                ran: true,
                core_error: false,
                took_over: false,
                handled: true,
                pending: false,
                pred_pending: false,
                commit: Vec::new(),
                preedit: "abc".encode_utf16().collect(),
                cursor_utf16: 3,
                candidate_selected: -1,
                candidate_first: 0,
                candidate_total: 0,
                candidate_vertical: 0,
                candidate_columns: 0,
                english_run_utf16_start: 0,
                english_run_utf16_len: 3,
                active_span_utf16_start: 0,
                active_span_utf16_len: 0,
                candidates: Vec::new(),
            }
        }

        #[test]
        fn set_ascii_reply_pass_ends_stale_composition_closes_cand_and_stops_poller() {
            let mut port = MockPort::default();
            let outcome = process_set_ascii_reply(&mut port, Reply::Pass, 42);
            assert!(port.end_stale_called && port.reset_kind_called && !port.has_comp && !port.apply_called);
            let hint = finish_set_ascii(&port, true, outcome);
            assert!(hint.is_none());
            assert!(port.cand_closed_called.get() && !port.page_keys_open.get() && !port.sel_open.get() && port.poll_ended_called.get());
        }

        #[test]
        fn set_ascii_took_over_and_core_error_skips_doc_apply_and_ends_stale() {
            let mut port = MockPort::default();
            let mut out = base_out();
            out.took_over = true;
            out.core_error = true;
            out.handled = false;
            out.preedit.clear();
            let outcome = process_set_ascii_reply(&mut port, Reply::Out(out), 99);
            assert!(port.end_stale_called && port.reset_kind_called && !port.apply_called);
            let _ = finish_set_ascii(&port, true, outcome);
            assert!(port.cand_closed_called.get() && !port.page_keys_open.get() && !port.sel_open.get());
        }

        #[test]
        fn set_ascii_english_run_shows_break_hint_while_keeping_cand_flags_false() {
            let mut port = MockPort::default();
            let out = base_out();
            let outcome = process_set_ascii_reply(&mut port, Reply::Out(out), 77);
            assert!(port.apply_called && matches!(outcome.action, RowAction::Replace(Some(PopupShow::Hint(_)))));
            let mode_hint = finish_set_ascii(&port, true, outcome);
            assert!(mode_hint.is_some());
            assert!(
                port.hint_shown.get() && !port.page_keys_open.get() && !port.sel_open.get(),
                "english break hint must keep page_keys_open == false and sel_open == false"
            );
        }

        #[implement(ITfFunction, ITfFnConfigure)]
        struct DualCom;

        impl ITfFunction_Impl for DualCom_Impl {
            fn GetDisplayName(&self) -> Result<BSTR> {
                Ok(BSTR::new())
            }
        }

        impl ITfFnConfigure_Impl for DualCom_Impl {
            fn Show(&self, _hwnd: HWND, _langid: u16, _profile: *const GUID) -> Result<()> {
                Ok(())
            }
        }

        #[test]
        fn com_identity_compares_canonical_iunknown() {
            let a = ComObject::new(DualCom);
            let b = ComObject::new(DualCom);
            let a_fn: ITfFunction = a.to_interface();
            let a_cfg: ITfFnConfigure = a.to_interface();
            let a_u1: IUnknown = a_fn.cast().unwrap();
            let a_u2: IUnknown = a_cfg.cast().unwrap();
            let b_fn: ITfFunction = b.to_interface();
            // Distinct interface vtable pointers on the same COM object have identical IUnknown.
            assert_ne!(a_fn.as_raw(), a_cfg.as_raw());
            assert!(same_com_identity(&a_u1, &a_u2));
            assert!(same_com_identity(&a_fn, &a_fn.clone()));
            assert!(!same_com_identity(&a_fn, &b_fn));
        }

        #[implement(ITfDocumentMgr)]
        struct MockDocMgr;

        impl ITfDocumentMgr_Impl for MockDocMgr_Impl {
            fn CreateContext(&self, _tidowner: u32, _dwflags: u32, _punk: Ref<'_, IUnknown>, _ppic: OutRef<'_, ITfContext>, _pectextstore: *mut u32) -> Result<()> {
                Err(Error::from(E_NOTIMPL))
            }
            fn Push(&self, _pic: Ref<'_, ITfContext>) -> Result<()> {
                Err(Error::from(E_NOTIMPL))
            }
            fn Pop(&self, _dwflags: u32) -> Result<()> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetTop(&self) -> Result<ITfContext> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetBase(&self) -> Result<ITfContext> {
                Err(Error::from(E_NOTIMPL))
            }
            fn EnumContexts(&self) -> Result<IEnumTfContexts> {
                Err(Error::from(E_NOTIMPL))
            }
        }

        #[implement(ITfContext)]
        struct MockContext {
            dim: ITfDocumentMgr,
        }

        impl ITfContext_Impl for MockContext_Impl {
            fn RequestEditSession(&self, _tid: u32, _pes: Ref<'_, ITfEditSession>, _dwflags: TF_CONTEXT_EDIT_CONTEXT_FLAGS) -> Result<HRESULT> {
                Err(Error::from(E_NOTIMPL))
            }
            fn InWriteSession(&self, _tid: u32) -> Result<BOOL> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetSelection(&self, _ec: u32, _ulindex: u32, _ulcount: u32, _pselection: *mut TF_SELECTION, _pcfetched: *mut u32) -> Result<()> {
                Err(Error::from(E_NOTIMPL))
            }
            fn SetSelection(&self, _ec: u32, _ulcount: u32, _pselection: *const TF_SELECTION) -> Result<()> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetStart(&self, _ec: u32) -> Result<ITfRange> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetEnd(&self, _ec: u32) -> Result<ITfRange> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetActiveView(&self) -> Result<ITfContextView> {
                Err(Error::from(E_NOTIMPL))
            }
            fn EnumViews(&self) -> Result<IEnumTfContextViews> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetStatus(&self) -> Result<TS_STATUS> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetProperty(&self, _guidprop: *const GUID) -> Result<ITfProperty> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetAppProperty(&self, _guidprop: *const GUID) -> Result<ITfReadOnlyProperty> {
                Err(Error::from(E_NOTIMPL))
            }
            fn TrackProperties(&self, _prgprop: *const *const GUID, _cprop: u32, _prgappprop: *const *const GUID, _cappprop: u32) -> Result<ITfReadOnlyProperty> {
                Err(Error::from(E_NOTIMPL))
            }
            fn EnumProperties(&self) -> Result<IEnumTfProperties> {
                Err(Error::from(E_NOTIMPL))
            }
            fn GetDocumentMgr(&self) -> Result<ITfDocumentMgr> {
                Ok(self.dim.clone())
            }
            fn CreateRangeBackup(&self, _ec: u32, _prange: Ref<'_, ITfRange>) -> Result<ITfRangeBackup> {
                Err(Error::from(E_NOTIMPL))
            }
        }

        #[test]
        fn on_key_down_passthrough_updates_last_char_kind_identically_to_test_key_down() {
            let dim: ITfDocumentMgr = ComObject::new(MockDocMgr).to_interface();
            let ctx: ITfContext = ComObject::new(MockContext { dim: dim.clone() }).to_interface();

            let svc_test = ComObject::new(TextService::new());
            let svc_key = ComObject::new(TextService::new());
            svc_test.active.set(true);
            svc_key.active.set(true);
            svc_test.ascii_dims.borrow_mut().push(dim.clone());
            svc_key.ascii_dims.borrow_mut().push(dim);

            // 1. ascii_mode && !composing_now passthrough exits: OnKeyDown updates last_char_kind identically to OnTestKeyDown.
            for (vk, expected) in [(0x41usize, LastCharKind::Ascii), (0x20, LastCharKind::Other), (0xBC, LastCharKind::Other), (0x25, LastCharKind::Unknown)] {
                svc_test.last_char_kind.set(LastCharKind::Han);
                svc_key.last_char_kind.set(LastCharKind::Han);
                assert_eq!(svc_test.OnTestKeyDown(Ref::from(&ctx), WPARAM(vk), LPARAM(0)).unwrap(), FALSE);
                assert_eq!(svc_key.OnKeyDown(Ref::from(&ctx), WPARAM(vk), LPARAM(0)).unwrap(), FALSE);
                assert_eq!(svc_test.last_char_kind.get(), expected, "OnTestKeyDown vk {vk:#x}");
                assert_eq!(svc_key.last_char_kind.get(), svc_test.last_char_kind.get(), "OnKeyDown parity vk {vk:#x}");
            }

            // 2. map_key == None passthrough exit (Zhuyin mode, non-composing): both invalidate to Unknown.
            // Use VKs outside `SPECIAL`/`OEM`/alnum: VK_F1 (0x70), VK_PRIOR (0x21, unmapped when !page_keys_open), VK_NUMPAD0 (0x60).
            svc_test.ascii_dims.borrow_mut().clear();
            svc_key.ascii_dims.borrow_mut().clear();
            for vk in [0x70usize, 0x21, 0x60] {
                svc_test.last_char_kind.set(LastCharKind::Han);
                svc_key.last_char_kind.set(LastCharKind::Han);
                assert_eq!(svc_test.OnTestKeyDown(Ref::from(&ctx), WPARAM(vk), LPARAM(0)).unwrap(), FALSE);
                assert_eq!(svc_key.OnKeyDown(Ref::from(&ctx), WPARAM(vk), LPARAM(0)).unwrap(), FALSE);
                assert_eq!(svc_test.last_char_kind.get(), LastCharKind::Unknown);
                assert_eq!(svc_key.last_char_kind.get(), svc_test.last_char_kind.get());
            }

            // 3. map_key == None while composing_now (sel_open == true): neither overwrites Han.
            // VK_F1 (0x70) and VK_PRIOR (0x21 when page_keys_open == false) stay unmapped even with sel_open == true.
            svc_test.sel_open.set(true);
            svc_key.sel_open.set(true);
            for vk in [0x70usize, 0x21] {
                svc_test.last_char_kind.set(LastCharKind::Han);
                svc_key.last_char_kind.set(LastCharKind::Han);
                assert_eq!(svc_test.OnTestKeyDown(Ref::from(&ctx), WPARAM(vk), LPARAM(0)).unwrap(), FALSE);
                assert_eq!(svc_key.OnKeyDown(Ref::from(&ctx), WPARAM(vk), LPARAM(0)).unwrap(), FALSE);
                assert_eq!(svc_test.last_char_kind.get(), LastCharKind::Han);
                assert_eq!(svc_key.last_char_kind.get(), svc_test.last_char_kind.get());
            }
        }

        struct MockPollPort {
            comp_id: usize,
            asked: Cell<bool>,
        }

        impl poll::Port for MockPollPort {
            fn comp(&self) -> Option<usize> {
                Some(self.comp_id)
            }
            fn now_us(&self) -> u64 {
                0
            }
            fn ask(&mut self, _acked: u64) -> Asked {
                self.asked.set(true);
                Asked::Idle { pending: false, pred_pending: false }
            }
            fn write(&mut self, _out: &Out) -> WriteOutcome {
                WriteOutcome::Changed
            }
            fn on_snapshot(&mut self, _out: &Out) {}
            fn on_idle(&mut self, _pred_pending: bool) {}
            fn give_up(&mut self) {}
            fn record(&mut self, _event: u32, _a: u64, _b: u64) {}
        }

        #[test]
        fn shift_key_down_skips_poller_bump_and_key_up_returns_false() {
            let svc = ComObject::new(TextService::new());
            svc.last_char_kind.set(LastCharKind::Han);
            let l_down = 0x002A_0001isize;
            let l_up = 0xC02A_0001u32 as i32 as isize;
            // Arm poller and take a tick request; Shift OnKeyDown must not bump poller generation
            // or overwrite `last_char_kind`, and OnTestKeyUp / OnKeyUp always return FALSE.
            svc.poller.borrow_mut().key_answered(true, false, 100, 1000, |_, _, _| {});
            let req = svc.poller.borrow_mut().tick(130, Some(7), false).expect("tick armed");
            assert_eq!(svc.OnTestKeyDown(Ref::default(), WPARAM(0x10), LPARAM(l_down)).unwrap(), FALSE);
            assert_eq!(svc.OnKeyDown(Ref::default(), WPARAM(0x10), LPARAM(l_down)).unwrap(), FALSE);
            assert_eq!(svc.last_char_kind.get(), LastCharKind::Han);
            assert_eq!(svc.OnTestKeyUp(Ref::default(), WPARAM(0x10), LPARAM(l_up)).unwrap(), FALSE);
            assert_eq!(svc.OnKeyUp(Ref::default(), WPARAM(0x10), LPARAM(l_up)).unwrap(), FALSE);
            let mut port = MockPollPort { comp_id: 7, asked: Cell::new(false) };
            svc.poller.borrow_mut().session(req, &mut port);
            assert!(port.asked.get(), "Shift OnKeyDown must not invalidate pending poll generation");
        }

        #[implement(ITfDocumentMgr)]
        struct FakeDocMgr;

        impl windows::Win32::UI::TextServices::ITfDocumentMgr_Impl for FakeDocMgr_Impl {
            fn CreateContext(
                &self,
                _tidowner: u32,
                _dwflags: u32,
                _punk: Ref<'_, IUnknown>,
                _ppic: windows_core::OutRef<'_, ITfContext>,
                _pectextstore: *mut u32,
            ) -> Result<()> {
                Err(Error::from_hresult(E_INVALIDARG))
            }
            fn Push(&self, _pic: Ref<'_, ITfContext>) -> Result<()> {
                Ok(())
            }
            fn Pop(&self, _dwflags: u32) -> Result<()> {
                Ok(())
            }
            fn GetTop(&self) -> Result<ITfContext> {
                Err(Error::from_hresult(E_INVALIDARG))
            }
            fn GetBase(&self) -> Result<ITfContext> {
                Err(Error::from_hresult(E_INVALIDARG))
            }
            fn EnumContexts(&self) -> Result<windows::Win32::UI::TextServices::IEnumTfContexts> {
                Err(Error::from_hresult(E_INVALIDARG))
            }
        }

        #[implement(windows::Win32::UI::TextServices::ITfLangBarItemSink)]
        struct CountingLangBarSink {
            flags: RefCell<Vec<u32>>,
        }

        impl windows::Win32::UI::TextServices::ITfLangBarItemSink_Impl for CountingLangBarSink_Impl {
            fn OnUpdate(&self, dwflags: u32) -> Result<()> {
                self.flags.borrow_mut().push(dwflags);
                Ok(())
            }
        }

        /// WIN-W12 §1.1: verifies that taskbar `OnClick` toggles per-document ASCII mode and fires
        /// `OnUpdate(TF_LBI_ICON | TF_LBI_TOOLTIP)`, and that `ascii_dims` survives across focus checks.
        #[test]
        fn langbar_onclick_toggles_ascii_mode_and_notifies_sink() {
            use windows::Win32::Foundation::POINT;
            use windows::Win32::UI::TextServices::{ITfLangBarItemSink, TF_LBI_CLK_LEFT, TF_LBI_ICON, TF_LBI_TOOLTIP};

            let svc = ComObject::new(TextService::new());
            svc.active.set(true);
            let dim: ITfDocumentMgr = ComObject::new(FakeDocMgr).to_interface();
            *svc.last_focus_dim.borrow_mut() = Some(dim.clone());

            let btn = ComObject::new(LangBarButton::new(svc.clone(), false));
            *svc.langbar.borrow_mut() = Some(btn.clone());

            let sink_obj = ComObject::new(CountingLangBarSink { flags: RefCell::new(Vec::new()) });
            let sink_unk: IUnknown = sink_obj.to_interface::<ITfLangBarItemSink>().cast().unwrap();
            let src: ITfSource = btn.to_interface();
            // SAFETY: live COM objects.
            let cookie = unsafe { src.AdviseSink(&ITfLangBarItemSink::IID, &sink_unk) }.expect("AdviseSink");

            assert!(!svc.is_ascii_dim(&dim));
            let btn_if: ITfLangBarItemButton = btn.to_interface();
            // SAFETY: live COM object, left click.
            unsafe { btn_if.OnClick(TF_LBI_CLK_LEFT, POINT::default(), std::ptr::null()) }.expect("OnClick 1");
            assert!(svc.is_ascii_dim(&dim), "left click must switch document to English mode");
            assert_eq!(sink_obj.flags.borrow().last().copied(), Some(TF_LBI_ICON | TF_LBI_TOOLTIP));

            // Second left click returns to Chinese mode.
            // SAFETY: live COM object, left click.
            unsafe { btn_if.OnClick(TF_LBI_CLK_LEFT, POINT::default(), std::ptr::null()) }.expect("OnClick 2");
            assert!(!svc.is_ascii_dim(&dim), "second left click must return document to Chinese mode");
            assert_eq!(sink_obj.flags.borrow().len(), 2);

            // Cleanup: unadvise and detach to break cycle cleanly.
            // SAFETY: live COM objects.
            let _ = unsafe { src.UnadviseSink(cookie) };
            btn.detach();
            *svc.langbar.borrow_mut() = None;
        }
    }
}
