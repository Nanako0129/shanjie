//! Measurement probe for the prediction row (feature `pred-probe`, off by default; contract pred-latency §3.1): at each of the
//! ten `recompute_pred` call sites (and, since `set_pred_async`, at the eleventh, the catch-up of an owed row) the engine records the call's time, how many starts it queried, each start's `predict_*_capped`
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
    /// `forget_window`, `settle_with`, `drun_boundary`, and `catch_up` (a key, a pick or a setting computing a row that `set_pred_async` left owed). With
    /// `set_pred_async` the sites `key`, `pick` and `rerank_apply` time the plan only (`nanos`, no `recs`): the queries run in `PredJob::run`.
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
        self.pred_probe_push(kind, t.elapsed().as_nanos() as u64, scan, pa);
    }

    /// One query's record from a time measured elsewhere (`PredJob::run` measures its queries on its own thread; `finish_pred` records them).
    pub(super) fn pred_probe_push(&self, kind: PredKind, nanos: u64, scan: bool, pa: bool) {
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

// ---------- the comparison of the "drop" timing (contract pred-latency-2 §3 item 3) ----------

/// Whether an event read the prediction row, for the comparison below: a key, pick or setting got past a catch-up point (`Engine::pred_catch_ups` went up
/// during it) and left the row not owed. A typing key re-plans the row and leaves it owed, and so does `apply_rerank`; their row is empty under the drop
/// timing and the synchronous run's is not, so they are not compared. Tab, the keys that open the window, a digit pick, `pick`, ⌘⌫ and every key that gives the
/// caught-up row back (`nothing(old)`) end with the row computed: those are.
pub fn reads_row(catch_ups_before: u64, catch_ups_after: u64, pending_after: bool) -> bool {
    catch_ups_after > catch_ups_before && !pending_after
}

/// What `compare_drop` found.
#[derive(Debug, PartialEq, Eq)]
pub struct DropCmp {
    /// The drop run's events that read the row (their line ends with the flag 1).
    pub compared: usize,
    /// Of those, the `pass`, `row` and `seq` of each whose line differs from the synchronous run's, or has no such line there.
    pub mismatches: Vec<(String, String, String)>,
}

/// Compares the two `arm<N>-<P>*.pred.txt` files of one arm. A line of the synchronous run is `pass row seq event selected items` (tab separated, in
/// `pred_probe.rs` of the example); a line of the drop run has the flag of `reads_row` (0 or 1) as a seventh field. Only lines flagged 1 are compared, with
/// the synchronous run's line of the same `pass row seq`, in their first six fields.
pub fn compare_drop(sync: &str, drop: &str) -> DropCmp {
    let key = |f: &[&str]| (f[0].to_string(), f[1].to_string(), f[2].to_string());
    let mut by_key = std::collections::HashMap::new();
    for l in sync.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() >= 6 {
            by_key.insert(key(&f), f[..6].join("\t"));
        }
    }
    let mut out = DropCmp { compared: 0, mismatches: Vec::new() };
    for l in drop.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() != 7 || f[6] != "1" {
            continue;
        }
        out.compared += 1;
        if by_key.get(&key(&f)) != Some(&f[..6].join("\t")) {
            out.mismatches.push(key(&f));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_events_that_read_the_row_and_left_it_computed_are_flagged() {
        assert!(reads_row(3, 4, false), "Tab: caught up, then entered the row");
        assert!(!reads_row(3, 3, false), "a key that never met an owed row");
        assert!(!reads_row(3, 4, true), "a typing key or apply_rerank: caught up, then planned again");
        assert!(!reads_row(3, 3, true), "a key that left the row owed");
    }

    #[test]
    fn compare_drop_judges_the_flagged_lines_only() {
        let sync = "1\t1\t1\tk\t-\t好嗎/ㄇㄚ/2\n1\t1\t2\tk\t0\t好嗎/ㄇㄚ/2\n1\t1\t3\tk\t-\t\n";
        // Line 1 is a typing key (the synchronous run has its row, the drop run's is still owed: not flagged), line 2 a Tab on the caught-up row, line 3 a key that cleared the row.
        let same = "1\t1\t1\tk\t-\t\t0\n1\t1\t2\tk\t0\t好嗎/ㄇㄚ/2\t1\n1\t1\t3\tk\t-\t\t1\n";
        assert_eq!(compare_drop(sync, same), DropCmp { compared: 2, mismatches: vec![] });
        // The flagged Tab line shows another row: a mismatch, reported with its place.
        let other = "1\t1\t1\tk\t-\t\t0\n1\t1\t2\tk\t0\t好嗎/ㄇㄚ/3\t1\n";
        assert_eq!(compare_drop(sync, other), DropCmp { compared: 1, mismatches: vec![("1".into(), "1".into(), "2".into())] });
        // A different row on an unflagged line is the owed (empty) row: not compared.
        let owed = "1\t1\t2\tk\t-\t\t0\n";
        assert_eq!(compare_drop(sync, owed), DropCmp { compared: 0, mismatches: vec![] });
        // A flagged line the synchronous run has no line for is a mismatch too.
        let extra = "1\t1\t9\tk\t0\t好嗎/ㄇㄚ/2\t1\n";
        assert_eq!(compare_drop(sync, extra).mismatches.len(), 1);
    }
}
