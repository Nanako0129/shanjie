//! The text service object (docs/spec/windows-tip.md §3.5): activation, the key sink, the focus sinks and the composition sink.
//! One instance per UI thread. The core, in the resident host, decides what a key does (`client` carries it there and back,
//! docs/spec/windows-tip.md §5); this file maps keys in, applies the answer to the document (`doc`), and ends compositions in time.
//!
//! The semantic rerank (docs/spec/windows-tip.md §5.4): the host computes it off the key path and never pushes it. While an answer says something is pending, a thread timer
//! (`poll_timer`, every 30 ms, on this UI thread's message loop) asks for an asynchronous edit session on the composition's context; inside it the host is
//! asked and the snapshot written (`poll::Poller` holds the rules, `PollSession` is its view of TSF and the pipe).
#[cfg(windows)]
use crate::appinfo;
#[cfg(windows)]
use crate::cand;
#[cfg(windows)]
use crate::client::{self, Reply};
#[cfg(windows)]
use crate::display::{DisplayEnum, DisplayInfo};
#[cfg(windows)]
use crate::doc::{self, Comp, CompSlot};
#[cfg(windows)]
use crate::guard;
#[cfg(windows)]
use crate::guids::{CLSID_SHANJIE, DISPLAY_ATTR_ACTIVE, DISPLAY_ATTR_COMPOSING, LANGID_ZH_TW, PROFILE_SHANJIE};
#[cfg(windows)]
use crate::keys::{self, map_key, may_eat, may_eat_either, Key, Mods};
#[cfg(windows)]
use crate::leftctx;
#[cfg(windows)]
use crate::poll::{self, ApplyEffect, Asked, Poller, Presentation, RowAction, WriteOutcome};
#[cfg(windows)]
use crate::timing;
#[cfg(windows)]
use crate::token;
#[cfg(windows)]
use shanjie_win_proto::{ClientConfig, Out};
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
    ITfFunction_Impl, ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfSource, ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl, ITfThreadFocusSink,
    ITfThreadFocusSink_Impl, ITfThreadMgr, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl, ITfUIElementMgr, GUID_COMPARTMENT_EMPTYCONTEXT, GUID_COMPARTMENT_KEYBOARD_DISABLED,
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, GUID_PROP_ATTRIBUTE, TF_TMAE_SECUREMODE,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, USER_TIMER_MINIMUM};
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
    /// When to ask the host for the rerank / prediction of the open composition (docs/spec/windows-tip.md §5.4).
    poller: RefCell<Poller>,
    /// Generation-guarded UI presentation queue + 100 ms inertia state (WIN-W2 §1.3).
    presentation: RefCell<Presentation<cand::Show>>,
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
        if doc::apply_snapshot(self.ec, &c, self.svc.atoms(), out).is_err() {
            return WriteOutcome::Failed;
        }
        *self.svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, hl);
        WriteOutcome::Changed
    }
    fn on_snapshot(&mut self, out: &Out) {
        self.svc.page_keys_open.set(keys::page_keys_open(out));
        self.svc.sel_open.set(out.candidate_selected >= 0);
        let cfg = client::config().unwrap_or_default();
        let show = if out.candidates.is_empty() {
            None
        } else {
            self.svc
                .comp
                .borrow()
                .as_ref()
                .and_then(|c| cand::capture(self.ec, &c.ctx, &c.composition, out, &cfg, self.t_out.get(), false))
        };
        let action = poll::row_action_for(out, show);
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
            poller: RefCell::new(Poller::default()),
            presentation: RefCell::new(Presentation::default()),
        }
    }
}

/// `Drop` runs inside `Release`: it only frees (the COM fields drop by themselves).
#[cfg(windows)]
impl Drop for TextService {
    fn drop(&mut self) {
        crate::dll::OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The context as this connection names it to the host: its pointer value. The host pairs it with the connection (docs/spec/windows-tip.md
/// §5.3), so it needs no thread id and means nothing on any other connection.
#[cfg(windows)]
fn ctx_id(ctx: &ITfContext) -> u64 {
    ctx.as_raw() as usize as u64
}

/// Ends a composition the host no longer backs: in this edit session when it lives in `ctx`, else in its own context later.
#[cfg(windows)]
fn end_stale(ec: u32, ctx: &ITfContext, tid: u32, c: Comp) {
    if c.ctx.as_raw() == ctx.as_raw() {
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

#[cfg(windows)]
struct Outcome {
    /// The host answered with an `Out`.
    ran: bool,
    eaten: bool,
    /// `out.candidate_vertical == 1 && out.candidate_selected >= 0`.
    page_keys_open: bool,
    /// `out.candidate_selected >= 0`.
    sel_open: bool,
    /// Unified 3-way `(candidates.is_empty(), pred_pending)` presentation action captured inside the edit session.
    action: RowAction<cand::Show>,
    /// The answer carried the rerank pending flag, and when it arrived (µs).
    pending: bool,
    /// The answer carried the prediction pending flag.
    pred_pending: bool,
    /// `core_error && !took_over` (`rc == 2`): leave document, flags and open UI unchanged while keeping poll alive.
    keep_ui: bool,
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
            pending: false,
            pred_pending: false,
            keep_ui: false,
            t_out: 0,
        }
    }
}

#[cfg(windows)]
fn capture_action(ec: u32, ctx: &ITfContext, comp_slot: &CompSlot, out: &Out, t_out: u64, suppress_cand: bool) -> RowAction<cand::Show> {
    if suppress_cand {
        return RowAction::Hide;
    }
    let cfg = client::config().unwrap_or_default();
    let show = if out.candidates.is_empty() {
        None
    } else {
        comp_slot
            .borrow()
            .as_ref()
            .and_then(|c| cand::capture(ec, ctx, &c.composition, out, &cfg, t_out, false))
    };
    poll::row_action_for(out, show)
}

#[cfg(windows)]
impl TextService_Impl {
    /// A COM method body: panics become a bare failure code, the host is told to reset and the composition object dropped (docs/spec/windows-tip.md §3.9).
    fn guarded<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        guard::com_with(f, || {
            drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
            let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0, None));
            self.cand_closed();
            self.poll_ended();
        })
    }

    /// A key method: on a panic or any error the answer is "not eaten", never an error code (the out parameter would stay unset).
    fn guarded_key(&self, f: impl FnOnce() -> Result<bool>) -> Result<BOOL> {
        let eaten = guard::run(false, || f().unwrap_or(false), || {
            client::reset_after_panic();
            drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
            let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0, None));
            self.cand_closed();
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

    fn schedule_poll_action(&self, expected_gen: u64, action: RowAction<cand::Show>) {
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
            self.apply_row_action(action);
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

    fn apply_row_action(&self, action: RowAction<cand::Show>) {
        let effect = match self.presentation.try_borrow_mut() {
            Ok(mut pr) => pr.resolve(action, cand::is_passive_shown(), client::now_ms()),
            Err(_) => return,
        };
        match effect {
            ApplyEffect::Show(show) => {
                self.kill_inertia_timer();
                let svc = self.to_object();
                let cb: cand::ActionCb = Rc::new(move |act| {
                    svc.handle_cand_action(act);
                });
                let mgr = self.ui_elem_mgr();
                cand::present_ui(mgr.as_ref(), show, Some(cb));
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
                self.seen_dims.borrow_mut().push(d);
            }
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
        let new = !self.seen_dims.borrow().iter().any(|x| x.as_raw() == d.as_raw());
        if new {
            self.seen_dims.borrow_mut().push(d);
            if Self::set_open(&m, self.tid.get()) {
                timing::diag(timing::EV_REOPENED);
            }
        }
    }

    fn unadvise(&self) {
        let mgr = self.thread_mgr.borrow().clone();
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
        *self.last_preedit.borrow_mut() = (Vec::new(), 0, None);
        if let Some(c) = open {
            client::release(ctx_id(&c.ctx));
            doc::end_composition_later(self.tid.get(), c);
        }
        self.cand_closed();
        self.poll_ended();
    }

    fn deactivate(&self) -> Result<()> {
        self.guarded(|| {
            self.end_own_composition();
            cand::destroy();
            self.kill_present_timer();
            self.kill_inertia_timer();
            self.unadvise();
            client::close();
            self.seen_dims.borrow_mut().clear();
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

    fn test_key_down(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM) -> Result<bool> {
        if !self.active.get() {
            timing::diag(timing::EV_TEST_INACTIVE);
            return Ok(false);
        }
        // §5.4: the three blocks pass every key. With an empty composition the connection is checked further down (and the host
        // started from here when it is missing: explorer asks this first).
        if client::blocked() {
            timing::diag(timing::EV_TEST_UNUSABLE);
            return Ok(false);
        }
        let ctx = pic.ok()?;
        if !self.keyboard_open() {
            timing::diag(timing::EV_TEST_CLOSED);
            return Ok(false);
        }
        if !Self::context_usable(ctx) {
            timing::diag(timing::EV_TEST_CONTEXT);
            return Ok(false);
        }
        let Some(k) = map_key(wparam.0 as u32, read_mods(), self.page_keys_open.get()) else { return Ok(false) };
        let window = self.sel_open.get();
        let composing = self.comp.borrow().is_some() || window;
        // §3.6: with a composition or a window every mapped key may be eaten. With none, the live `ClientConfig` decides (this DLL never reads the
        // registry). A thread that has no connection yet refuses, without connecting, only the keys no valid config eats; for any other it connects first
        // and decides with the `ClientConfig` it then learns.
        let mut eat = if composing {
            may_eat(&ClientConfig::default(), true, window, k)
        } else {
            match client::config() {
                Some(cfg) => may_eat(&cfg, false, false, k),
                None => may_eat_either(k),
            }
        };
        // §5.4, §5.6: a key that would only pass through must be refused here, not let go in OnKeyDown (an IMM32 host loses it).
        if eat && !composing {
            if !client::ready() {
                timing::diag(timing::EV_TEST_UNUSABLE);
                eat = false;
            } else {
                // A connection made or replaced just now may belong to a host with another ClientConfig: decide again with the live one.
                eat = client::config().is_some_and(|cfg| may_eat(&cfg, false, false, k));
            }
        }
        if eat {
            // SAFETY: no preconditions.
            timing::diag_value(timing::EV_TEST_TRUE_THREAD, unsafe { GetCurrentThreadId() } as u64);
        }
        Ok(eat)
    }

    fn key_down(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM) -> Result<bool> {
        let t0 = timing::now_us();
        // Every key: an edit session the poll timer asked for before it must not ask or write after it,
        // and any deferred poll presentation is invalidated.
        self.poller.borrow_mut().key();
        self.invalidate_presentation();
        // SAFETY: no preconditions.
        timing::diag_value(timing::EV_KEYDOWN_THREAD, unsafe { GetCurrentThreadId() } as u64);
        if !self.active.get() {
            timing::diag(timing::EV_KD_INACTIVE);
            return Ok(false);
        }
        if client::blocked() {
            timing::diag(timing::EV_KD_UNUSABLE);
            return Ok(false);
        }
        let ctx = pic.ok()?.clone();
        if !self.keyboard_open() {
            timing::diag(timing::EV_KD_CLOSED);
            return Ok(false);
        }
        if !Self::context_usable(&ctx) {
            timing::diag(timing::EV_KD_CONTEXT);
            return Ok(false);
        }
        let Some(k) = map_key(wparam.0 as u32, read_mods(), self.page_keys_open.get()) else {
            timing::diag(timing::EV_KD_UNMAPPED);
            return Ok(false);
        };
        let me = ctx_id(&ctx);
        let tid = self.tid.get();
        let atoms = self.atoms();
        let sink: ITfCompositionSink = self.to_interface();
        let svc = self.to_object();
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
            // WIN-W4 §1.3 (F8): sample `GUID_PROP_INPUTSCOPE` & Win32 Edit/RichEdit `ES_PASSWORD` before every `ClientMsg::Key` inside the sync edit session.
            // SAFETY: `ec` is the active edit session cookie for `ctx2`.
            let privacy = unsafe { crate::privacy_gate::sample_context(ec, &ctx2, comp_range.as_ref()) };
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
                Reply::Pass => {
                    // docs/spec/windows-tip.md §5.6, first row: with a composition open, the host's state for it is gone or out of reach.
                    // The composition ends here (underline off, the text stays) and the key is eaten. Without one the key goes to the app.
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
            match doc::apply(ec, &ctx2, &svc.comp, &sink, atoms, &out) {
                Ok(()) => {
                    if out.preedit.is_empty() && out.candidate_selected < 0 {
                        *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                    } else {
                        *svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, doc::highlight_span(&out));
                    }
                    // The text rectangle can only be read inside this session; the window itself is touched after it (docs/spec/windows-tip.md §3.15).
                    let page_keys_open = keys::page_keys_open(&out);
                    let sel_open = out.candidate_selected >= 0;
                    let action = capture_action(ec, &ctx2, &svc.comp, &out, t_out, privacy.suppress_cand);
                    o2.set(Outcome { ran: true, eaten: out.handled, page_keys_open, sel_open, action, pending: out.pending, pred_pending: out.pred_pending, keep_ui: false, t_out });
                }
                Err(_) => {
                    // The document and the engine disagree now: drop both sides.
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
                        Reply::Pass => {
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
                        let stale = svc.comp.borrow_mut().take();
                        *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                        if let Some(s) = stale {
                            end_stale(ec, &ctx2, tid, s);
                        }
                    }
                    // On `core_error && !took_over` (`rc == 2`), preserve document, UI and in-flight poll flags!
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
                    match doc::apply(ec, &ctx2, &svc.comp, &sink, atoms, &out) {
                        Ok(()) => {
                            if out.preedit.is_empty() && out.candidate_selected < 0 {
                                *svc.last_preedit.borrow_mut() = (Vec::new(), 0, None);
                            } else {
                                *svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16, doc::highlight_span(&out));
                            }
                            let page_keys_open = keys::page_keys_open(&out);
                            let sel_open = out.candidate_selected >= 0;
                            let action = capture_action(ec, &ctx2, &svc.comp, &out, t_out, privacy.suppress_cand);
                            o2.set(Outcome { ran: true, eaten: out.handled, page_keys_open, sel_open, action, pending: out.pending, pred_pending: out.pred_pending, keep_ui: false, t_out });
                        }
                        Err(_) => {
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
                client::reset_after_panic();
                drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
                let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0, None));
                self.cand_closed();
                self.poll_ended();
            },
        );
    }

    fn composition_terminated(&self, ecwrite: u32, pcomposition: Ref<'_, ITfComposition>) -> Result<()> {
        self.guarded(|| {
            // Only the composition this instance holds (the same interface pointer) is cleared; any other one is not ours to touch.
            let Ok(done) = pcomposition.ok() else { return Ok(()) };
            let open = {
                let mut slot = self.comp.borrow_mut();
                if slot.as_ref().is_some_and(|c| c.composition.as_raw() == done.as_raw()) {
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
                client::release(ctx_id(&c.ctx));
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
    fn OnTestKeyDown(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, _lparam: LPARAM) -> Result<BOOL> {
        self.guarded_key(|| self.test_key_down(pic, wparam))
    }
    fn OnTestKeyUp(&self, _pic: Ref<'_, ITfContext>, _wparam: WPARAM, _lparam: LPARAM) -> Result<BOOL> {
        Ok(FALSE)
    }
    fn OnKeyDown(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, _lparam: LPARAM) -> Result<BOOL> {
        self.guarded_key(|| self.key_down(pic, wparam))
    }
    fn OnKeyUp(&self, _pic: Ref<'_, ITfContext>, _wparam: WPARAM, _lparam: LPARAM) -> Result<BOOL> {
        Ok(FALSE)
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
    /// The document manager goes away: it leaves `seen_dims` (a new one may later get the same address).
    fn OnUninitDocumentMgr(&self, pdim: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.guarded(|| {
            if let Ok(d) = pdim.ok() {
                self.seen_dims.borrow_mut().retain(|x| x.as_raw() != d.as_raw());
            }
            Ok(())
        })
    }
    /// A different document got the focus: the composition of the old one ends, its text stays.
    fn OnSetFocus(&self, pdimfocus: Ref<'_, ITfDocumentMgr>, _pdimprevfocus: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.guarded(|| {
            self.end_own_composition();
            if let Ok(d) = pdimfocus.ok() {
                self.open_if_new(Some(d));
            }
            if self.active.get() && self.comp.borrow().is_none() {
                client::get_config();
            }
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
            self.open_if_new(None);
            if self.active.get() && self.comp.borrow().is_none() {
                client::get_config();
            }
            Ok(())
        })
    }
    /// The focus went to another thread (another window of the same process included).
    fn OnKillThreadFocus(&self) -> Result<()> {
        self.guarded(|| {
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
}
