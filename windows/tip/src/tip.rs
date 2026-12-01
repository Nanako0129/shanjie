//! The text service object (docs/spec/windows-tip.md §3.5): activation, the key sink, the focus sinks and the composition sink.
//! One instance per UI thread. The core, in the resident host, decides what a key does (`client` carries it there and back,
//! docs/spec/windows-tip.md §5); this file maps keys in, applies the answer to the document (`doc`), and ends compositions in time.
//!
//! The semantic rerank (docs/spec/windows-tip.md §5.4): the host computes it off the key path and never pushes it. While an answer says something is pending, a thread timer
//! (`poll_timer`, every 30 ms, on this UI thread's message loop) asks for an asynchronous edit session on the composition's context; inside it the host is
//! asked and the snapshot written (`poll::Poller` holds the rules, `PollSession` is its view of TSF and the pipe).
use crate::cand;
use crate::client::{self, Reply};
use crate::display::{DisplayEnum, DisplayInfo};
use crate::doc::{self, Comp, CompSlot};
use crate::guard;
use crate::guids::{CLSID_SHANJIE, DISPLAY_ATTR_COMPOSING, LANGID_ZH_TW, PROFILE_SHANJIE};
use crate::keys::{self, map_key, may_eat, may_eat_either, Mods};
use crate::poll::{self, ApplyEffect, Asked, Poller, Presentation, RowAction, WriteOutcome};
use crate::timing;
use crate::token;
use shanjie_win_proto::Out;
use std::cell::{Cell, RefCell};
use std::os::windows::ffi::OsStrExt;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{BOOL, BSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, E_INVALIDARG, E_NOINTERFACE, FALSE, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetCurrentThreadId, InitializeProcThreadAttributeList, OpenProcessToken, UpdateProcThreadAttribute,
    CREATE_BREAKAWAY_FROM_JOB, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY,
    STARTUPINFOEXW, STARTUPINFOW,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, IEnumTfDisplayAttributeInfo, ITfCategoryMgr, ITfCompartmentMgr, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext, ITfDisplayAttributeInfo,
    ITfDisplayAttributeProvider, ITfDisplayAttributeProvider_Impl, ITfDocumentMgr, ITfFnConfigure, ITfFnConfigure_Impl, ITfFunction, ITfFunctionProvider, ITfFunctionProvider_Impl,
    ITfFunction_Impl, ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfSource, ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl, ITfThreadFocusSink,
    ITfThreadFocusSink_Impl, ITfThreadMgr, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl, GUID_COMPARTMENT_EMPTYCONTEXT, GUID_COMPARTMENT_KEYBOARD_DISABLED,
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, GUID_PROP_ATTRIBUTE, TF_TMAE_SECUREMODE,
};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, USER_TIMER_MINIMUM};
use windows_core::{implement, ComObject, Error, IUnknown, IUnknownImpl, Interface, Ref, Result, GUID};

/// `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE` (`WinBase.h`): breaks a packaged Medium caller's child out of the MSIX container.
const PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE: u32 = 4;
const SHOW_RATE_LIMIT: Duration = Duration::from_secs(2);
static LAST_SHOW: Mutex<Option<Instant>> = Mutex::new(None);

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
    /// `TfGuidAtom` of the composition's display attribute.
    atom: Cell<u32>,
    /// The composition this instance opened (each instance ends its own, docs/spec/windows-tip.md §3.8).
    comp: CompSlot,
    /// Last applied `(preedit, cursor_utf16)` for distinguishing rerank changes from passive prediction updates.
    last_preedit: RefCell<(Vec<u16>, u32)>,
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
struct PollSession<'a> {
    ec: u32,
    svc: &'a TextService_Impl,
    expected_ui_gen: u64,
    t_out: Cell<u64>,
}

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
        let changed = {
            let prev = self.svc.last_preedit.borrow();
            prev.0 != out.preedit || prev.1 != out.cursor_utf16
        };
        if !changed {
            return WriteOutcome::Unchanged;
        }
        if doc::apply_snapshot(self.ec, &c, self.svc.atom.get(), out).is_err() {
            return WriteOutcome::Failed;
        }
        *self.svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16);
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
                .and_then(|c| cand::capture(self.ec, &c.ctx, &c.composition, out, &cfg, self.t_out.get()))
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
        *self.svc.last_preedit.borrow_mut() = (Vec::new(), 0);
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
            comp: RefCell::new(None),
            last_preedit: RefCell::new((Vec::new(), 0)),
            page_keys_open: Cell::new(false),
            sel_open: Cell::new(false),
            seen_dims: RefCell::new(Vec::new()),
            poller: RefCell::new(Poller::default()),
            presentation: RefCell::new(Presentation::default()),
        }
    }
}

/// `Drop` runs inside `Release`: it only frees (the COM fields drop by themselves).
impl Drop for TextService {
    fn drop(&mut self) {
        crate::dll::OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The context as this connection names it to the host: its pointer value. The host pairs it with the connection (docs/spec/windows-tip.md
/// §5.3), so it needs no thread id and means nothing on any other connection.
fn ctx_id(ctx: &ITfContext) -> u64 {
    ctx.as_raw() as usize as u64
}

/// Ends a composition the host no longer backs: in this edit session when it lives in `ctx`, else in its own context later.
fn end_stale(ec: u32, ctx: &ITfContext, tid: u32, c: Comp) {
    if c.ctx.as_raw() == ctx.as_raw() {
        let _ = doc::end_composition(ec, &c);
    } else {
        doc::end_composition_later(tid, c);
    }
}

/// `GetKeyState` high bit: down.
fn down(vk: i32) -> bool {
    // SAFETY: plain query.
    unsafe { GetKeyState(vk) < 0 }
}

fn read_mods() -> Mods {
    // SAFETY: plain query; the low bit of VK_CAPITAL is the toggle.
    let caps = unsafe { GetKeyState(0x14) } & 1 != 0;
    Mods { shift: down(0x10), ctrl: down(0x11), alt: down(0x12), win: down(0x5B) || down(0x5C), caps }
}

/// A compartment holding a non-zero number.
fn flag(mgr: &ITfCompartmentMgr, guid: &GUID) -> Option<bool> {
    // SAFETY: live interfaces.
    let v: VARIANT = unsafe { mgr.GetCompartment(guid).ok()?.GetValue().ok()? };
    i32::try_from(&v).ok().map(|n| n != 0)
}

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

fn capture_action(ec: u32, ctx: &ITfContext, comp_slot: &CompSlot, out: &Out, t_out: u64) -> RowAction<cand::Show> {
    let cfg = client::config().unwrap_or_default();
    let show = if out.candidates.is_empty() {
        None
    } else {
        comp_slot
            .borrow()
            .as_ref()
            .and_then(|c| cand::capture(ec, ctx, &c.composition, out, &cfg, t_out))
    };
    poll::row_action_for(out, show)
}

impl TextService_Impl {
    /// A COM method body: panics become a bare failure code, the host is told to reset and the composition object dropped (docs/spec/windows-tip.md §3.9).
    fn guarded<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        guard::com_with(f, || {
            drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
            let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0));
            self.cand_closed();
            self.poll_ended();
        })
    }

    /// A key method: on a panic or any error the answer is "not eaten", never an error code (the out parameter would stay unset).
    fn guarded_key(&self, f: impl FnOnce() -> Result<bool>) -> Result<BOOL> {
        let eaten = guard::run(false, || f().unwrap_or(false), || {
            client::reset_after_panic();
            drop(self.comp.try_borrow_mut().map(|mut c| c.take()));
            let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0));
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

    fn apply_row_action(&self, action: RowAction<cand::Show>) {
        let effect = match self.presentation.try_borrow_mut() {
            Ok(mut pr) => pr.resolve(action, cand::is_passive_shown(), client::now_ms()),
            Err(_) => return,
        };
        match effect {
            ApplyEffect::Show(show) => {
                self.kill_inertia_timer();
                let svc = self.to_object();
                let cb: cand::PickCb = Rc::new(move |idx| {
                    svc.pick(idx);
                });
                cand::show_with_pick(show, Some(cb));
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
        *self.last_preedit.borrow_mut() = (Vec::new(), 0);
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
        // §3.6: with a composition or a window every mapped key may be eaten. With none, the core's key scheme decides, and the scheme is only what this
        // connection's `Welcome` said (this DLL never reads the registry). A thread that has no connection yet refuses, without connecting, the keys
        // both schemes pass on; for any other it connects first and decides with the scheme it then learns.
        let mut eat = if composing {
            may_eat(0, true, window, &k)
        } else {
            match client::scheme() {
                Some(s) => may_eat(s, false, false, &k),
                None => may_eat_either(&k),
            }
        };
        // §5.4, §5.6: a key that would only pass through must be refused here, not let go in OnKeyDown (an IMM32 host loses it).
        if eat && !composing {
            if !client::ready() {
                timing::diag(timing::EV_TEST_UNUSABLE);
                eat = false;
            } else {
                // A connection made or replaced just now may belong to a host with another scheme: decide again with the live one.
                eat = may_eat(client::scheme().unwrap_or(0), false, false, &k);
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
        let atom = self.atom.get();
        let sink: ITfCompositionSink = self.to_interface();
        let svc = self.to_object();
        let outcome = Rc::new(Cell::new(Outcome::default()));
        let (o2, ctx2) = (outcome.clone(), ctx.clone());
        // Step 2: everything happens inside the edit session. If the app refuses the synchronous request nothing is sent to the host.
        let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
            let svc = svc.get();
            let composing = svc.comp.borrow().is_some();
            let reply = client::key(me, k, composing);
            // Event 66 starts when the answer is in hand.
            let t_out = timing::now_us();
            let out = match reply {
                Reply::Out(o) => o,
                Reply::Pass => {
                    // docs/spec/windows-tip.md §5.6, first row: with a composition open, the host's state for it is gone or out of reach.
                    // The composition ends here (underline off, the text stays) and the key is eaten. Without one the key goes to the app.
                    let open = svc.comp.borrow_mut().take();
                    *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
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
                *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
                if let Some(s) = stale {
                    end_stale(ec, &ctx2, tid, s);
                }
            }
            // The core returned non-zero: not handled, the document is not touched (shanjie.h).
            if out.core_error {
                return Ok(());
            }
            match doc::apply(ec, &ctx2, &svc.comp, &sink, atom, &out) {
                Ok(()) => {
                    if out.preedit.is_empty() && out.candidate_selected < 0 {
                        *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
                    } else {
                        *svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16);
                    }
                    // The text rectangle can only be read inside this session; the window itself is touched after it (docs/spec/windows-tip.md §3.15).
                    let page_keys_open = keys::page_keys_open(&out);
                    let sel_open = out.candidate_selected >= 0;
                    let action = capture_action(ec, &ctx2, &svc.comp, &out, t_out);
                    o2.set(Outcome { ran: true, eaten: out.handled, page_keys_open, sel_open, action, pending: out.pending, pred_pending: out.pred_pending, keep_ui: false, t_out });
                }
                Err(_) => {
                    // The document and the engine disagree now: drop both sides.
                    let open = svc.comp.borrow_mut().take();
                    *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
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
                *self.last_preedit.borrow_mut() = (Vec::new(), 0);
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

    /// Mouse click on prediction cell `index` -> synchronous TSF edit session -> `ClientMsg::Pick` (WIN-W2 §1.3).
    fn pick(&self, index: u32) {
        guard::run(
            (),
            || {
                if !self.active.get() || client::blocked() {
                    return;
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
                let atom = self.atom.get();
                let sink: ITfCompositionSink = self.to_interface();
                let svc = self.to_object();
                let outcome = Rc::new(Cell::new(Outcome::default()));
                let (o2, ctx2) = (outcome.clone(), ctx.clone());
                let granted = doc::request(&ctx, tid, doc::SYNC_WRITE, move |ec| {
                    let svc = svc.get();
                    if !svc.comp.borrow().as_ref().is_some_and(|c| c.ctx.as_raw() == ctx2.as_raw()) {
                        return Ok(());
                    }
                    let reply = client::pick(me, index);
                    let t_out = timing::now_us();
                    let out = match reply {
                        Reply::Out(o) => o,
                        Reply::Pass => {
                            let open = svc.comp.borrow_mut().take();
                            *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
                            if let Some(c) = open {
                                end_stale(ec, &ctx2, tid, c);
                            }
                            o2.set(Outcome { eaten: true, ..Default::default() });
                            return Ok(());
                        }
                    };
                    if out.took_over {
                        let stale = svc.comp.borrow_mut().take();
                        *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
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
                    match doc::apply(ec, &ctx2, &svc.comp, &sink, atom, &out) {
                        Ok(()) => {
                            if out.preedit.is_empty() && out.candidate_selected < 0 {
                                *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
                            } else {
                                *svc.last_preedit.borrow_mut() = (out.preedit.clone(), out.cursor_utf16);
                            }
                            let page_keys_open = keys::page_keys_open(&out);
                            let sel_open = out.candidate_selected >= 0;
                            let action = capture_action(ec, &ctx2, &svc.comp, &out, t_out);
                            o2.set(Outcome { ran: true, eaten: out.handled, page_keys_open, sel_open, action, pending: out.pending, pred_pending: out.pred_pending, keep_ui: false, t_out });
                        }
                        Err(_) => {
                            let open = svc.comp.borrow_mut().take();
                            *svc.last_preedit.borrow_mut() = (Vec::new(), 0);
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
                        *self.last_preedit.borrow_mut() = (Vec::new(), 0);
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
                let _ = self.last_preedit.try_borrow_mut().map(|mut p| *p = (Vec::new(), 0));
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
                *self.last_preedit.borrow_mut() = (Vec::new(), 0);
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

impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32) -> Result<()> {
        self.activate(ptim, tid, 0)
    }
    fn Deactivate(&self) -> Result<()> {
        self.deactivate()
    }
}

impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32, dwflags: u32) -> Result<()> {
        self.activate(ptim, tid, dwflags)
    }
}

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

impl ITfCompositionSink_Impl for TextService_Impl {
    fn OnCompositionTerminated(&self, ecwrite: u32, pcomposition: Ref<'_, ITfComposition>) -> Result<()> {
        self.composition_terminated(ecwrite, pcomposition)
    }
}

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

impl ITfDisplayAttributeProvider_Impl for TextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        guard::com(|| Ok(DisplayEnum::new().into()))
    }
    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        guard::com(|| {
            // SAFETY: TSF passes a valid GUID pointer; null is refused.
            if guid.is_null() || unsafe { *guid } != DISPLAY_ATTR_COMPOSING {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            Ok(DisplayInfo.into())
        })
    }
}

fn configure_display_name() -> &'static str {
    if cfg!(feature = "release-ids") {
        "善解輸入法設定"
    } else {
        "善解輸入法（開發版）設定"
    }
}

/// Launches sibling `shanjie-settings.exe` safely (WIN-W1 §1.5, W1-01).
fn launch_settings() -> Result<()> {
    // 1. Strict caller token gate: reject service account, session 0, elevated, non-Medium, AppContainer, or restricted.
    // Packaged Medium callers (such as Windows 11 Settings) are permitted and broken out via DESKTOP_APP_POLICY below.
    let Some(f) = token::process_facts() else {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    };
    if token::is_service_account(&f.user) || f.session == 0 || f.elevated || f.integrity != token::MEDIUM_RID || f.app_container.is_some() || f.restricted {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    }

    // 2. 2-second rate limit so repeated clicks/calls cannot spawn a storm of settings processes.
    {
        let mut last = LAST_SHOW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some_and(|t| t.elapsed() < SHOW_RATE_LIMIT) {
            return Ok(());
        }
        *last = Some(Instant::now());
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
    let base_flags = CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB;

    // SAFETY: NUL-terminated paths, live environment block (freed below), bInheritHandles = FALSE, no untrusted arguments.
    let started = unsafe {
        if packaged {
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
                        CreateProcessW(
                            PCWSTR(app_w.as_ptr()),
                            None,
                            None,
                            None,
                            false,
                            base_flags | EXTENDED_STARTUPINFO_PRESENT,
                            Some(env_block),
                            PCWSTR(dir_w.as_ptr()),
                            &si.StartupInfo,
                            &mut pi,
                        )
                        .is_ok()
                    };
                DeleteProcThreadAttributeList(list);
                ok
            } else {
                false
            }
        } else {
            let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
            CreateProcessW(PCWSTR(app_w.as_ptr()), None, None, None, false, base_flags, Some(env_block), PCWSTR(dir_w.as_ptr()), &si, &mut pi).is_ok()
        }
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

impl ITfFunction_Impl for TextService_Impl {
    fn GetDisplayName(&self) -> Result<BSTR> {
        guard::com(|| Ok(BSTR::from(configure_display_name())))
    }
}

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
