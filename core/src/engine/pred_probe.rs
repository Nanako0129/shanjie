//! Measurement probe for the prediction row (feature `pred-probe`, off by default; contract pred-latency §3.1): at each of the
//! ten `recompute_pred` call sites the engine records the call's time, how many starts it queried, each start's `predict_*_capped`
//! time and kind, whether it ran the `PREDICT_SCAN` limit, and the unfinished symbols. The records sit on the engine; the probe
//! (`core/examples/pred_probe.rs`) reads them with `pred_probe_take`. Nothing here is in the shipping build.

use super::*;
use crate::digits::DecideProbe;
use std::cell::RefCell;
use std::time::Instant;

/// What a start's query ran: the general `predict_capped`, the English `predict_english_capped`, the digit-context
/// `predict_digits_capped`, or the `run_row` of an open English run (it returns before any `predict_*_capped`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PredKind {
    General,
    English,
    Digits,
    RunRow,
}

/// One query of one start (`PredKind::RunRow`: the `run_row` call itself).
#[derive(Clone, Copy, Debug)]
pub struct PredStart {
    pub kind: PredKind,
    pub nanos: u64,
    /// The query ran with `PREDICT_SCAN` (the learner has a record this start can match).
    pub scan: bool,
    /// Mode PA (two or more unfinished units, or a cut of the abbreviation composer).
    pub pa: bool,
}

/// One `recompute_pred` call.
#[derive(Clone, Debug)]
pub struct PredCall {
    /// The call site: `rerank_apply`, `set_prediction`, `set_candidate_length_cap`, `end_run_then`, `key`, `forget_pred`, `pick`,
    /// `forget_window`, `settle_with`, `drun_boundary`.
    pub site: &'static str,
    /// Wall time of the whole call, `clear_pred` included.
    pub nanos: u64,
    /// How many starts `query` was called for (a start that returns before `predict_*_capped` counts too).
    pub starts: usize,
    /// Symbols of the unfinished units (0 when the call returned before they were read).
    pub symbols: usize,
    pub recs: Vec<PredStart>,
}

/// One entry into the digit layer (`digit_start` or `digit_run_key`, the `drun_*` it dispatches to included), with the `Scorer::decide` calls inside it
/// (contract slowkey-0 §1.1).
#[derive(Clone, Debug)]
pub struct DigitKey {
    /// `start` (`digit_start`) or `run` (`digit_run_key`).
    pub entry: &'static str,
    /// Wall time of the whole entry.
    pub nanos: u64,
    pub decides: Vec<DecideProbe>,
}

#[derive(Default)]
pub(super) struct PredProbe {
    cur: Option<PredCall>,
    done: Vec<PredCall>,
    /// Open digit-layer entries (a stack, so a nested entry cannot take the outer one's decides) and the closed ones.
    dopen: Vec<DigitKey>,
    ddone: Vec<DigitKey>,
}

pub(super) type ProbeCell = RefCell<PredProbe>;

impl Engine {
    pub(super) fn pred_probe_begin(&mut self, site: &'static str) -> Instant {
        self.pred_probe.borrow_mut().cur = Some(PredCall { site, nanos: 0, starts: 0, symbols: 0, recs: Vec::new() });
        Instant::now()
    }

    pub(super) fn pred_probe_end(&mut self, t: Instant) {
        let nanos = t.elapsed().as_nanos() as u64;
        let mut p = self.pred_probe.borrow_mut();
        if let Some(mut c) = p.cur.take() {
            c.nanos = nanos;
            p.done.push(c);
        }
    }

    pub(super) fn pred_probe_symbols(&self, n: usize) {
        if let Some(c) = self.pred_probe.borrow_mut().cur.as_mut() {
            c.symbols = n;
        }
    }

    pub(super) fn pred_probe_query(&self) {
        if let Some(c) = self.pred_probe.borrow_mut().cur.as_mut() {
            c.starts += 1;
        }
    }

    pub(super) fn pred_probe_rec(&self, kind: PredKind, t: Instant, scan: bool, pa: bool) {
        let nanos = t.elapsed().as_nanos() as u64;
        if let Some(c) = self.pred_probe.borrow_mut().cur.as_mut() {
            c.recs.push(PredStart { kind, nanos, scan, pa });
        }
    }

    pub(super) fn pred_probe_digit_begin(&self, entry: &'static str) -> Instant {
        self.pred_probe.borrow_mut().dopen.push(DigitKey { entry, nanos: 0, decides: Vec::new() });
        Instant::now()
    }

    pub(super) fn pred_probe_digit_end(&self, t: Instant) {
        let nanos = t.elapsed().as_nanos() as u64;
        let mut p = self.pred_probe.borrow_mut();
        if let Some(mut k) = p.dopen.pop() {
            k.nanos = nanos;
            p.ddone.push(k);
        }
    }

    pub(super) fn pred_probe_decide(&self, d: &DecideProbe) {
        if let Some(k) = self.pred_probe.borrow_mut().dopen.last_mut() {
            k.decides.push(d.clone());
        }
    }

    /// The digit-layer entries since the last take, in order.
    #[doc(hidden)]
    pub fn pred_probe_take_digits(&mut self) -> Vec<DigitKey> {
        std::mem::take(&mut self.pred_probe.borrow_mut().ddone)
    }

    /// The `recompute_pred` calls since the last take, in order.
    #[doc(hidden)]
    pub fn pred_probe_take(&mut self) -> Vec<PredCall> {
        std::mem::take(&mut self.pred_probe.borrow_mut().done)
    }

    /// The prediction row as it stands: (word, reading, start syllable) of each item, in order, and the selected item.
    #[doc(hidden)]
    pub fn pred_probe_row(&self) -> (Vec<(String, Vec<String>, usize)>, Option<usize>) {
        (self.pred.iter().map(|p| (p.word.clone(), p.reading.clone(), p.start)).collect(), self.pred_sel)
    }
}
