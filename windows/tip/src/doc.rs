//! Everything that touches the TSF document (docs/spec/windows-tip.md §3.7): edit sessions, the composition range, the underline
//! attribute, the selection. The functions take the edit cookie `ec` of a session that is already running.
use crate::cjk_spacing::{self, LastCharKind};
use crate::guard;
use crate::leftctx;
use crate::privacy_gate;
use shanjie_win_proto::Out;
use std::borrow::Cow;
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::ptr;
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfCompositionSink, ITfContext, ITfContextComposition, ITfEditSession, ITfEditSession_Impl, ITfInsertAtSelection, ITfRange, GUID_PROP_ATTRIBUTE,
    INSERT_TEXT_AT_SELECTION_FLAGS, TF_AE_NONE, TF_ANCHOR_END, TF_ANCHOR_START, TF_CONTEXT_EDIT_CONTEXT_FLAGS, TF_DEFAULT_SELECTION, TF_ES_ASYNCDONTCARE, TF_ES_READ, TF_ES_READWRITE, TF_ES_SYNC,
    TF_IAS_QUERYONLY, TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows::Win32::System::Variant::VARIANT;
use windows_core::{implement, Interface, Result};

/// The composition this TIP instance opened, with the context it lives in.
#[derive(Clone)]
pub struct Comp {
    pub composition: ITfComposition,
    pub ctx: ITfContext,
}

pub type CompSlot = RefCell<Option<Comp>>;

/// The flags of a request made outside a key handler: write access, run at once if the host allows, else later.
pub const ASYNC_WRITE: TF_CONTEXT_EDIT_CONTEXT_FLAGS = TF_CONTEXT_EDIT_CONTEXT_FLAGS(TF_ES_ASYNCDONTCARE.0 | TF_ES_READWRITE.0);
/// `OnKeyDown`: the host must grant the write lock now or refuse.
pub const SYNC_WRITE: TF_CONTEXT_EDIT_CONTEXT_FLAGS = TF_CONTEXT_EDIT_CONTEXT_FLAGS(TF_ES_SYNC.0 | TF_ES_READWRITE.0);
/// Read-only synchronous edit session (e.g. empty-composition cursor rectangle capture for `modehint`).
pub const SYNC_READ: TF_CONTEXT_EDIT_CONTEXT_FLAGS = TF_CONTEXT_EDIT_CONTEXT_FLAGS(TF_ES_SYNC.0 | TF_ES_READ.0);

type Job = Box<dyn FnOnce(u32) -> Result<()>>;

#[implement(ITfEditSession)]
struct EditSession {
    job: RefCell<Option<Job>>,
}

impl ITfEditSession_Impl for EditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        guard::com(|| {
            let job = self.job.borrow_mut().take();
            match job {
                Some(f) => f(ec),
                None => Ok(()),
            }
        })
    }
}

/// Requests an edit session on `ctx`; `Ok` only when the request was granted and the job succeeded (for an async request: queued).
pub fn request(ctx: &ITfContext, tid: u32, flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS, job: impl FnOnce(u32) -> Result<()> + 'static) -> Result<()> {
    let es: ITfEditSession = EditSession { job: RefCell::new(Some(Box::new(job))) }.into();
    // SAFETY: `es` is a live COM object.
    let session_hr = unsafe { ctx.RequestEditSession(tid, &es, flags) }?;
    session_hr.ok()
}

/// docs/spec/windows-tip.md §3.8: the underline attribute goes before `EndComposition`, on every path that ends a composition.
fn clear_attr(ec: u32, ctx: &ITfContext, range: &ITfRange) {
    // SAFETY: live interfaces; failures are ignored (the text is what matters).
    unsafe {
        if let Ok(p) = ctx.GetProperty(&GUID_PROP_ATTRIBUTE) {
            let _ = p.Clear(ec, range);
        }
    }
}

/// Clears the underline, then ends the composition; the text stays in the document.
pub fn end_composition(ec: u32, c: &Comp) -> Result<()> {
    // SAFETY: live interfaces.
    unsafe {
        if let Ok(range) = c.composition.GetRange() {
            clear_attr(ec, &c.ctx, &range);
        }
        c.composition.EndComposition(ec)
    }
}

/// Ends `c` from outside an edit session (focus changes, `Deactivate`, a composition left behind by another owner).
pub fn end_composition_later(tid: u32, c: Comp) {
    let ctx = c.ctx.clone();
    let _ = request(&ctx, tid, ASYNC_WRITE, move |ec| end_composition(ec, &c));
}

fn set_selection(ec: u32, ctx: &ITfContext, r: &ITfRange) -> Result<()> {
    let mut sel = TF_SELECTION { range: ManuallyDrop::new(Some(r.clone())), style: TF_SELECTIONSTYLE { ase: TF_AE_NONE, fInterimChar: false.into() } };
    // SAFETY: `sel` holds one reference, released right after the call.
    let r = unsafe { ctx.SetSelection(ec, std::slice::from_ref(&sel)) };
    // SAFETY: dropped exactly once.
    unsafe { ManuallyDrop::drop(&mut sel.range) };
    r
}

/// The caret at the end of `range`.
fn caret_after(ec: u32, ctx: &ITfContext, range: &ITfRange) -> Result<()> {
    // SAFETY: live interfaces.
    unsafe {
        let r = range.Clone()?;
        r.Collapse(ec, TF_ANCHOR_END)?;
        set_selection(ec, ctx, &r)
    }
}

/// The caret `cursor` UTF-16 units into `range` (`cursor_utf16` of the core, which counts the same units as a TSF range).
fn caret_at(ec: u32, ctx: &ITfContext, range: &ITfRange, cursor: u32) -> Result<()> {
    // SAFETY: live interfaces; `moved` is a valid out pointer, no halt condition.
    unsafe {
        let r = range.Clone()?;
        r.Collapse(ec, TF_ANCHOR_START)?;
        let mut moved = 0i32;
        r.ShiftEnd(ec, i32::try_from(cursor).unwrap_or(i32::MAX), &mut moved, ptr::null())?;
        r.Collapse(ec, TF_ANCHOR_END)?;
        set_selection(ec, ctx, &r)
    }
}

fn start_composition(ec: u32, ctx: &ITfContext, sink: &ITfCompositionSink) -> Result<Comp> {
    // SAFETY: live interfaces. QUERYONLY with no text returns the range at the selection without inserting anything.
    unsafe {
        let ins: ITfInsertAtSelection = ctx.cast()?;
        let at = ins.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])?;
        let cc: ITfContextComposition = ctx.cast()?;
        let composition = cc.StartComposition(ec, &at, sink)?;
        Ok(Comp { composition, ctx: ctx.clone() })
    }
}

/// Runs `f`, which ends `c`. A composition taken out of its slot is ended on every path: when `f` fails part way, `c` is still ended
/// (underline off, the text as it is) before the error goes up, so no composition stays open with nothing tracking it.
fn ending(ec: u32, c: &Comp, f: impl FnOnce() -> Result<()>) -> Result<()> {
    let r = f();
    if r.is_err() {
        let _ = end_composition(ec, c);
    }
    r
}

/// The two `TfGuidAtom`s registered for our composition display attributes (WIN-W8 §1.5).
#[derive(Clone, Copy, Default)]
pub struct Atoms {
    /// Dashed underline (`DISPLAY_ATTR_COMPOSING`) applied to the entire composition.
    pub composing: u32,
    /// Solid underline + system highlight (`DISPLAY_ATTR_ACTIVE`) applied to the active word/span or open English run.
    pub active: u32,
}

/// Computes the valid UTF-16 `(start, len)` subrange to highlight with `DISPLAY_ATTR_ACTIVE`, if any.
/// Prefers an open English run (`english_run_utf16_*`) when present, else `active_span_utf16_*`.
pub(crate) fn highlight_span(out: &Out) -> Option<(u32, u32)> {
    let pre_len = out.preedit.len() as u64;
    let valid = |start: u32, len: u32| -> Option<(u32, u32)> {
        (len > 0 && u64::from(start) + u64::from(len) <= pre_len).then_some((start, len))
    };
    valid(out.english_run_utf16_start, out.english_run_utf16_len)
        .or_else(|| valid(out.active_span_utf16_start, out.active_span_utf16_len))
}

/// Clones `range` and slices it to the `[start .. start + len)` UTF-16 sub-range if valid and non-empty.
///
/// # Safety
/// `ec` is the running edit cookie and `range` is a live `ITfRange` inside that edit session.
pub(crate) unsafe fn sub_range(ec: u32, range: &ITfRange, start: u32, len: u32) -> Option<ITfRange> {
    if len == 0 {
        return None;
    }
    // SAFETY: caller contract; `moved` is a valid out pointer and `sub` is owned locally.
    unsafe {
        let sub = range.Clone().ok()?;
        sub.Collapse(ec, TF_ANCHOR_START).ok()?;
        let end_off = i32::try_from(start.saturating_add(len)).unwrap_or(i32::MAX);
        let start_off = i32::try_from(start).unwrap_or(i32::MAX);
        let mut moved = 0i32;
        sub.ShiftEnd(ec, end_off, &mut moved, ptr::null()).ok()?;
        sub.ShiftStart(ec, start_off, &mut moved, ptr::null()).ok()?;
        if sub.IsEmpty(ec).is_ok_and(|empty| !empty.as_bool()) {
            Some(sub)
        } else {
            None
        }
    }
}

/// Applies `DISPLAY_ATTR_COMPOSING` across the whole composition `range`, then overlays `DISPLAY_ATTR_ACTIVE`
/// on the valid `[start .. start + len)` subrange when `highlight_span(out)` is `Some`.
///
/// # Safety
/// `ec` is the running edit cookie; `ctx` and `range` are live TSF interfaces.
unsafe fn apply_attrs(ec: u32, ctx: &ITfContext, range: &ITfRange, atoms: Atoms, out: &Out) -> Result<()> {
    // SAFETY: caller contract; `TfGuidAtom` is passed as `VT_I4`.
    unsafe {
        let prop = ctx.GetProperty(&GUID_PROP_ATTRIBUTE)?;
        prop.SetValue(ec, range, &VARIANT::from(atoms.composing as i32))?;
        if let Some((start, len)) = highlight_span(out) {
            if atoms.active != 0 {
                if let Some(sub) = sub_range(ec, range, start, len) {
                    let _ = prop.SetValue(ec, &sub, &VARIANT::from(atoms.active as i32));
                }
            }
        }
        Ok(())
    }
}

/// Ensures the `ManuallyDrop<Option<ITfRange>>` inside a `TF_SELECTION` filled by `GetSelection` is always released.
struct SelGuard([TF_SELECTION; 1]);

impl Drop for SelGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0[0].range` was initialized by `Default` or filled by `GetSelection` and is dropped exactly once here.
        unsafe { ManuallyDrop::drop(&mut self.0[0].range) };
    }
}

/// Reads and sanitizes up to 64 scalars (<= 256 UTF-16 units) before the caret inside a synchronous edit session
/// (WIN-W5 §1.1, §1.2, F3, F5).
///
/// Privacy & safety invariants:
/// - Classifies the active view HWND once (`privacy_gate::classify_context_edit`): rejects Win32 `Edit`/`RichEdit`
///   controls with `ES_PASSWORD` immediately (style query only; never `SendMessage`), and only allows initial
///   `GetValue` `E_FAIL` on confirmed non-password RichEdit controls (`HwndEditKind::RichEditNonPassword`, `style != 0`).
/// - Rejects any selection whose `GetAppProperty(&GUID_PROP_INPUTSCOPE)` matches the 10 sensitive `InputScope` values,
///   fails property/scope lookup, fails collapsed re-query (unconditionally fail-closed), or reports `n > 256` (fail-closed).
/// - Clones and collapses to `TF_ANCHOR_START` so highlighted/selected text is NEVER read.
/// - Performs a single fixed-buffer `GetText` (257 UTF-16 units, no loop, no `TF_TF_MOVESTART`), clamps `fetched`,
///   sanitizes via `leftctx::sanitize_left_context`, and zeroes the stack buffer before returning.
/// - Any TSF failure silently degrades to empty left context.
pub fn read_left_context(ec: u32, ctx: &ITfContext, is_terminal: bool) -> Vec<u16> {
    // SAFETY: live TSF context and edit cookie `ec` of the active synchronous edit session.
    unsafe {
        let allow_e_fail = match privacy_gate::classify_context_edit(ctx) {
            privacy_gate::HwndEditKind::Password => return Vec::new(),
            privacy_gate::HwndEditKind::RichEditNonPassword => true,
            privacy_gate::HwndEditKind::Other => false,
        };
        let mut sel = SelGuard([TF_SELECTION::default()]);
        let mut fetched = 0u32;
        if ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel.0, &mut fetched).is_err() || fetched == 0 {
            return Vec::new();
        }
        let Some(range) = sel.0[0].range.as_ref() else {
            return Vec::new();
        };
        if privacy_gate::range_is_sensitive(ec, ctx, range, allow_e_fail) {
            return Vec::new();
        }
        let Ok(cloned) = range.Clone() else {
            return Vec::new();
        };
        if cloned.Collapse(ec, TF_ANCHOR_START).is_err() {
            return Vec::new();
        }
        let mut moved = 0i32;
        if cloned.ShiftStart(ec, -(leftctx::FETCH_UTF16 as i32), &mut moved, ptr::null()).is_err() || moved == 0 {
            return Vec::new();
        }
        let mut buf = [0u16; leftctx::FETCH_UTF16];
        let mut got = 0u32;
        if cloned.GetText(ec, 0, &mut buf, &mut got).is_err() {
            buf.fill(0);
            std::hint::black_box(&buf);
            return Vec::new();
        }
        let n = (got as usize).min(buf.len());
        let cleaned = leftctx::sanitize_left_context(&buf[..n], is_terminal);
        buf.fill(0);
        std::hint::black_box(&buf);
        cleaned
    }
}
/// The composition after a rerank (docs/spec/windows-tip.md §5.4), in an edit session on `c`'s own context: the text of the open composition `c`, its underline and the
/// caret, nothing else. It never starts a composition, never inserts at the selection and never ends anything: the caller has checked that `out` commits
/// nothing and has a composition (`proto::snapshot_ok`) and that `c` is the composition it asked about.
pub fn apply_snapshot(ec: u32, c: &Comp, atoms: Atoms, out: &Out) -> Result<()> {
    // SAFETY: live interfaces; the attribute values are TfGuidAtoms as VT_I4.
    unsafe {
        let range = c.composition.GetRange()?;
        range.SetText(ec, 0, &out.preedit)?;
        apply_attrs(ec, &c.ctx, &range, atoms, out)?;
        caret_at(ec, &c.ctx, &range, out.cursor_utf16)
    }
}

/// Checks whether the current selection or composition range blocks `CjkSpacing`
/// (`PASSWORD_OR_PIN`, `PRIVATE_ONLY`, `ES_PASSWORD`, or `FAIL_CLOSED`) via the unified
/// `privacy_gate::sample_context` (zero `GetText` calls).
unsafe fn context_blocks_cjk_spacing(ec: u32, ctx: &ITfContext, comp_range: Option<&ITfRange>) -> bool {
    // SAFETY: caller contract; `ec` is the running edit session cookie on `ctx`.
    unsafe { privacy_gate::sample_context(ec, ctx, comp_range).blocks_cjk_spacing() }
}

/// Pure spacing helper for `insert_spaced_ascii`: when `blocked` (including `FAIL_CLOSED`,
/// `PRIVATE_ONLY`, `PASSWORD_OR_PIN`, `ES_PASSWORD`), never injects a leading space and resets
/// `*last_kind = LastCharKind::Unknown`.
fn spaced_ascii_units(ch: char, blocked: bool, last_kind: &mut LastCharKind) -> ([u16; 2], usize) {
    if blocked {
        *last_kind = LastCharKind::Unknown;
        ([ch as u16, 0], 1)
    } else {
        *last_kind = LastCharKind::Ascii;
        ([u16::from(b' '), ch as u16], 2)
    }
}

/// Pure spacing helper for `doc::apply`: when `!spacing_on || blocked` (including `FAIL_CLOSED`,
/// `PRIVATE_ONLY`, `PASSWORD_OR_PIN`, `ES_PASSWORD`, or `GetRange()` failure), never injects
/// spaces and always resets `*last_kind = LastCharKind::Unknown`.
fn spaced_commit_or_reset<'a>(commit: &'a [u16], spacing_on: bool, blocked: bool, last_kind: &mut LastCharKind) -> Cow<'a, [u16]> {
    if !spacing_on || blocked {
        *last_kind = LastCharKind::Unknown;
        Cow::Borrowed(commit)
    } else {
        let (spaced, next) = cjk_spacing::apply(*last_kind, commit);
        *last_kind = next;
        Cow::Owned(spaced)
    }
}

/// Inserts `units` at the current selection and moves the caret after the inserted range.
/// Once `InsertTextAtSelection` has mutated the document, a trailing `caret_after` failure is ignored
/// so callers never treat an already-inserted character as un-eaten (which would duplicate it in TSF-native apps).
///
/// # Safety
/// `ctx` is a live `ITfContext` inside synchronous write edit session `ec`.
unsafe fn insert_units_at_selection(ec: u32, ctx: &ITfContext, units: &[u16]) -> Result<()> {
    // SAFETY: caller contract.
    unsafe {
        let ins: ITfInsertAtSelection = ctx.cast()?;
        let range = ins.InsertTextAtSelection(ec, INSERT_TEXT_AT_SELECTION_FLAGS(0), units)?;
        let _ = caret_after(ec, ctx, &range);
        Ok(())
    }
}

/// Inserts a single ASCII character `ch` at the selection and moves the caret after it.
pub fn insert_plain_ascii(ec: u32, ctx: &ITfContext, ch: char) -> Result<()> {
    let units = [ch as u16];
    // SAFETY: live `ctx` inside synchronous write edit session `ec`.
    unsafe { insert_units_at_selection(ec, ctx, &units) }
}

/// Inserts `" " + ch` (or `ch` alone when privacy-blocked) at the selection for `CjkSpacing`
/// after `LastCharKind::Han` on a strict `A-Za-z0-9` key (both in `ascii_mode && !composing`
/// and when `key_down` inserts a Rule 21 composing passthrough character).
pub fn insert_spaced_ascii(ec: u32, ctx: &ITfContext, ch: char, last_kind: &mut LastCharKind) -> Result<()> {
    // SAFETY: live interfaces inside synchronous write edit session `ec`.
    let blocked = unsafe { context_blocks_cjk_spacing(ec, ctx, None) };
    let (units, len) = spaced_ascii_units(ch, blocked, last_kind);
    let slice = &units[..len];
    // SAFETY: live `ctx` inside synchronous write edit session `ec`.
    unsafe { insert_units_at_selection(ec, ctx, slice) }
}

/// `OnKeyDown` step 3 (docs/spec/windows-tip.md §3.7), in this order: `commit` replaces the composition range (or goes in at the selection) and ends the
/// composition (applying `cjk_spacing::apply` when `spacing_on` and not blocked by `privacy_gate::ScopeVerdict::blocks_cjk_spacing`, with zero `GetText` calls); `preedit` starts or continues one,
/// with the underline + active-span highlight and the caret; nothing at all with a composition open empties the range first and then ends it.
/// A composition that stays in `slot` when this fails is ended by the caller.
#[allow(clippy::too_many_arguments)]
pub fn apply(ec: u32, ctx: &ITfContext, slot: &CompSlot, sink: &ITfCompositionSink, atoms: Atoms, out: &Out, spacing_on: bool, last_kind: &mut LastCharKind) -> Result<()> {
    if !out.commit.is_empty() {
        let open = slot.borrow_mut().take();
        let text: Cow<'_, [u16]> = if spacing_on {
            let blocked = match open.as_ref() {
                // SAFETY: live composition interface inside edit session `ec`.
                Some(c) => match unsafe { c.composition.GetRange() } {
                    // SAFETY: live interfaces inside edit session `ec`.
                    Ok(r) => unsafe { context_blocks_cjk_spacing(ec, &c.ctx, Some(&r)) },
                    Err(_) => true, // Fail-closed when open composition range cannot be read.
                },
                // SAFETY: live interfaces inside edit session `ec`.
                None => unsafe { context_blocks_cjk_spacing(ec, ctx, None) },
            };
            spaced_commit_or_reset(&out.commit, true, blocked, last_kind)
        } else {
            spaced_commit_or_reset(&out.commit, false, false, last_kind)
        };
        match open {
            // SAFETY: live interfaces.
            Some(c) => ending(ec, &c, || unsafe {
                let range = c.composition.GetRange()?;
                clear_attr(ec, &c.ctx, &range);
                range.SetText(ec, 0, &text)?;
                caret_after(ec, ctx, &range)?;
                c.composition.EndComposition(ec)
            })?,
            // SAFETY: live interfaces.
            None => unsafe {
                let ins: ITfInsertAtSelection = ctx.cast()?;
                let range = ins.InsertTextAtSelection(ec, INSERT_TEXT_AT_SELECTION_FLAGS(0), &text)?;
                caret_after(ec, ctx, &range)?;
            },
        }
    }
    if !out.preedit.is_empty() {
        let existing = slot.borrow().clone();
        let c = match existing {
            Some(c) => c,
            None => {
                let c = start_composition(ec, ctx, sink)?;
                *slot.borrow_mut() = Some(c.clone());
                c
            }
        };
        // SAFETY: live interfaces; the attribute values are TfGuidAtoms as VT_I4.
        unsafe {
            let range = c.composition.GetRange()?;
            range.SetText(ec, 0, &out.preedit)?;
            apply_attrs(ec, ctx, &range, atoms, out)?;
            caret_at(ec, ctx, &range, out.cursor_utf16)?;
        }
    } else {
        let open = slot.borrow_mut().take();
        if let Some(c) = open {
            // SAFETY: live interfaces.
            ending(ec, &c, || unsafe {
                let range = c.composition.GetRange()?;
                clear_attr(ec, &c.ctx, &range);
                range.SetText(ec, 0, &[])?;
                c.composition.EndComposition(ec)
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_out(preedit: &[u16]) -> Out {
        Out {
            config_gen: 1,
            ran: true,
            core_error: false,
            took_over: false,
            handled: true,
            pending: false,
            pred_pending: false,
            commit: vec![],
            preedit: preedit.to_vec(),
            cursor_utf16: preedit.len() as u32,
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

    #[test]
    fn highlight_span_validates_bounds_and_prefers_english_run() {
        let pre: Vec<u16> = "你好世界".encode_utf16().collect();
        let mut o = base_out(&pre);
        assert_eq!(highlight_span(&o), None);

        o.active_span_utf16_start = 2;
        o.active_span_utf16_len = 2;
        assert_eq!(highlight_span(&o), Some((2, 2)));

        // Out-of-bounds span (including u32 overflow) is safely rejected.
        o.active_span_utf16_start = u32::MAX;
        o.active_span_utf16_len = 2;
        assert_eq!(highlight_span(&o), None);

        // English run overrides when valid.
        o.active_span_utf16_start = 0;
        o.active_span_utf16_len = 2;
        o.english_run_utf16_start = 1;
        o.english_run_utf16_len = 3;
        assert_eq!(highlight_span(&o), Some((1, 3)));
    }

    #[test]
    fn cjk_spacing_gate_blocks_fail_closed_private_and_password_and_resets_last_kind() {
        let commit: Vec<u16> = "GPT中文".encode_utf16().collect();

        // FAIL_CLOSED, PRIVATE_ONLY, and PASSWORD_OR_PIN must NEVER inject spaces and MUST reset LastCharKind::Unknown.
        for verdict in [
            privacy_gate::ScopeVerdict::FAIL_CLOSED,
            privacy_gate::ScopeVerdict::PRIVATE_ONLY,
            privacy_gate::ScopeVerdict::PASSWORD_OR_PIN,
        ] {
            let blocked = verdict.blocks_cjk_spacing();
            assert!(blocked, "{verdict:?} must block CjkSpacing");

            let mut kind = LastCharKind::Han;
            let out = spaced_commit_or_reset(&commit, true, blocked, &mut kind);
            assert_eq!(out.as_ref(), commit.as_slice(), "{verdict:?} must not inject spaces on commit");
            assert_eq!(kind, LastCharKind::Unknown, "{verdict:?} must reset last_kind on commit");

            let mut ascii_kind = LastCharKind::Han;
            let (units, len) = spaced_ascii_units('a', blocked, &mut ascii_kind);
            assert_eq!(&units[..len], &[u16::from(b'a')], "{verdict:?} must not inject leading space on ASCII");
            assert_eq!(ascii_kind, LastCharKind::Unknown, "{verdict:?} must reset last_kind on ASCII");
        }

        // Composition GetRange() failure (`blocked = true`) also suppresses spacing and resets to Unknown.
        let mut err_kind = LastCharKind::Han;
        let out_err = spaced_commit_or_reset(&commit, true, true, &mut err_kind);
        assert_eq!(out_err.as_ref(), commit.as_slice());
        assert_eq!(err_kind, LastCharKind::Unknown);

        // NORMAL verdict allows spacing and updates LastCharKind.
        let normal_blocked = privacy_gate::ScopeVerdict::NORMAL.blocks_cjk_spacing();
        assert!(!normal_blocked);

        let mut kind = LastCharKind::Han;
        let spaced = spaced_commit_or_reset(&commit, true, normal_blocked, &mut kind);
        assert_eq!(String::from_utf16_lossy(&spaced), " GPT 中文");
        assert_eq!(kind, LastCharKind::Han);

        let mut ascii_kind = LastCharKind::Han;
        let (units, len) = spaced_ascii_units('a', normal_blocked, &mut ascii_kind);
        assert_eq!(&units[..len], &[u16::from(b' '), u16::from(b'a')]);
        assert_eq!(ascii_kind, LastCharKind::Ascii);

        // spacing_on == false suppresses spacing and resets LastCharKind even on NORMAL.
        let mut off_kind = LastCharKind::Han;
        let out_off = spaced_commit_or_reset(&commit, false, normal_blocked, &mut off_kind);
        assert_eq!(out_off.as_ref(), commit.as_slice());
        assert_eq!(off_kind, LastCharKind::Unknown);
    }
}
