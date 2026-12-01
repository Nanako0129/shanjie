//! pred_probe: where the time of the prediction row goes (contract docs/contracts/pred-latency.md §3.2). The engine is built as the App builds it (the
//! four default packs, bigram, small model, colloquial table, left context), the prediction row on or off, and every key goes through
//! `Engine::key` with the rerank job taken, run and applied after it (`shanjie-replay --rerank each`). With the `pred-probe` feature the engine
//! records each `recompute_pred` call (core/src/engine/pred_probe.rs); this program writes those records and the prediction rows.
//!
//!   cargo build --release -p core --example pred_probe --features pred-probe
//!   OUT=$(mktemp -d)
//!   B=target/release/examples/pred_probe
//!   $B run --arm 1|2|3 --profile chat|formal --pred on|off --out $OUT   one arm, one setting, one process; run on and off alternately
//!   $B run --arm 1|2|3 --profile chat|formal --pred on --pred-async now|drop --out $OUT   the same with `Engine::set_pred_async` on (contract pred-latency-2)
//!   $B report $OUT                                                      p50/p95 per class (on, off, difference), the stop statistic, the shares; the async runs against off,
//!                                                                       and the SLOWKEY-0 tables of the digit layer (contract slowkey-0 §1.2, §4)
//!   $B compare-drop $OUT arm1-chat                                      the "drop" run's rows after the events that read the row against the synchronous run's
//!
//! `--pred-async now`: after every call that may plan a row (key, rerank apply, pick) and before it is logged, the job is taken, run and applied, each timed on its own
//! (events `j` for `PredJob::run`, `u` for `apply_pred_job`; the event of the call itself times only the call). The background thread is always in time. `--pred-async drop`: the job is
//! taken and never applied, so only the catch-ups of the keys that read the row remain. Both write `arm<N>-<P>-<now|drop>.{rows.tsv,pred.txt,sent.txt}`; the synchronous run writes
//! `arm<N>-<P>.sent.txt` too (every commit with its place), which the async runs must equal byte for byte, and `arm<N>-<P>-now.pred.txt` equals `arm<N>-<P>.pred.txt`. The
//! `drop` prediction file has a flag as its seventh column (`pred_probe::reads_row`) and `compare-drop` judges the flagged lines only.
//!
//! Arms: 1 the public rows `eval/dev/user-typing.txt` then dev302, typed key by key (the context from the rows file); 2 the same rows with learning on, a
//! first pass that re-picks like `shanjie-replay --correct` (space opens the window, space pages, the right item is chosen with `Engine::pick`, then Enter), a second
//! pass that types them as they are (the first pass ends with the `@pick` lines of the keys file, see `run_script`); 3 the synthetic sequences of `core/tests/data/pred_probe_keys.txt` (format at its top).
//! Output in `--out`: `arm<N>-<profile>-<on|off>.rows.tsv` (the records) and, with the row on, `arm<N>-<profile>.pred.txt` (every prediction row, items and
//! readings; byte-identical for two runs of the same commit). Only public rows and the synthetic file are typed. Single thread, one engine.
use core::engine::pred_probe::{compare_drop, reads_row};
use core::engine::*;
use core::lm::Profile;
use core::tinylm::RerankLevel;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[allow(dead_code)]
#[path = "../../cli/src/common.rs"]
mod common;
#[allow(dead_code)]
#[path = "../../cli/src/replay.rs"]
mod replay;

type R<T> = Result<T, String>;

/// A fixed day for the learner, so two runs learn and decay the same.
const DAY: i64 = 20_000;
/// The ten call sites and the contract's numbers for them on the main of 2026-11-28 (`git grep -n 'recompute_pred()' -- core/src`).
const SITES: [(&str, &str); 11] = [
    ("rerank_apply", "1839"),
    ("set_prediction", "2399"),
    ("set_candidate_length_cap", "2470"),
    ("end_run_then", "3400"),
    ("key", "3628"),
    ("forget_pred", "4510"),
    ("pick", "5105"),
    ("forget_window", "5747"),
    ("settle_with", "308"),
    ("drun_boundary", "568"),
    // Not a call site of the synchronous engine: a key, pick or setting computing a row `set_pred_async` left owed (never in a synchronous run).
    ("catch_up", "-"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A zhuyin symbol key that does not close the syllable.
    Mid,
    /// The key that closes a syllable (a tone key or Space).
    Done,
    Other,
}

impl Class {
    fn name(self) -> &'static str {
        match self {
            Class::Mid => "mid",
            Class::Done => "done",
            Class::Other => "other",
        }
    }
}

/// How the prediction row's job is handled (`--pred-async`): not at all (the engine computes the row in the call), taken, run and applied at once, or taken and dropped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pa {
    Sync,
    Now,
    Drop,
}

impl Pa {
    /// The file name part after `arm<N>-<profile>` for the records of the run: `on` and `off` as before, `now` and `drop` for the async runs.
    fn tag(self, pred_on: bool) -> &'static str {
        match (self, pred_on) {
            (Pa::Sync, true) => "on",
            (Pa::Sync, false) => "off",
            (Pa::Now, _) => "now",
            (Pa::Drop, _) => "drop",
        }
    }
}

/// One thing the probe did to the engine: a key (`k`), a rerank apply (`a`), a pick (`p`), a setting call (`s`), and with `--pred-async now` the job's run (`j`)
/// and apply (`u`) after the call before them.
struct Ev {
    pass: u8,
    row: usize,
    seq: usize,
    ev: char,
    class: Class,
    nanos: u64,
    /// The prediction row's length after the event.
    row_len: usize,
    units: String,
    calls: Vec<core::engine::pred_probe::PredCall>,
    /// The digit-layer entries of the event (contract slowkey-0 §1.1).
    digits: Vec<core::engine::pred_probe::DigitKey>,
}

struct Probe {
    e: Engine,
    pred_on: bool,
    pa: Pa,
    pass: u8,
    row: usize,
    seq: usize,
    cur: Option<Output>,
    evs: Vec<Ev>,
    pred_txt: String,
    /// What the engine committed, with its place (`pass row seq`): the text the row would have sent. One line per call that committed something.
    sent_txt: String,
    /// The commit of the call being logged (`log` writes it into `sent_txt` with the sequence number and clears it).
    commit: String,
    /// `Engine::pred_catch_ups` before the call being logged.
    cu0: u64,
}

fn kind_name(k: core::engine::pred_probe::PredKind) -> &'static str {
    use core::engine::pred_probe::PredKind::*;
    match k {
        General => "general",
        English => "english",
        Digits => "digits",
        RunRow => "run_row",
    }
}

impl Probe {
    fn log(&mut self, ev: char, class: Class, nanos: u64) {
        let calls = self.e.pred_probe_take();
        let digits = self.e.pred_probe_take_digits();
        let (row, sel) = self.e.pred_probe_row();
        self.seq += 1;
        if self.pred_on {
            let items: Vec<String> = row.iter().map(|(w, r, s)| format!("{w}/{}/{s}", r.join("-"))).collect();
            let sel = sel.map_or("-".to_string(), |s| s.to_string());
            // The drop run's lines carry the flag the comparison judges by (`pred_probe::reads_row`); the others are as they always were.
            let flag = if self.pa == Pa::Drop { format!("\t{}", reads_row(self.cu0, self.e.pred_catch_ups(), self.e.pred_pending()) as u8) } else { String::new() };
            let _ = writeln!(self.pred_txt, "{}\t{}\t{}\t{ev}\t{sel}\t{}{flag}", self.pass, self.row, self.seq, items.join(" "));
        }
        let commit = std::mem::take(&mut self.commit);
        if !commit.is_empty() {
            let _ = writeln!(self.sent_txt, "{}\t{}\t{}\t{commit}", self.pass, self.row, self.seq);
        }
        self.evs.push(Ev { pass: self.pass, row: self.row, seq: self.seq, ev, class, nanos, row_len: row.len(), units: self.e.pending_units().join("+"), calls, digits });
    }

    /// `--pred-async`: the job the call just planned. `now` takes it, runs it and applies it, each timed (events `j` and `u`, with the same pass, row and sequence number as
    /// the call, not logged to the prediction file), and puts the row the apply brought into `o` as `Engine::key` puts a row into its output (candidates, selected, total,
    /// vertical); `drop` takes it and never applies it; the synchronous run has none.
    fn settle(&mut self, class: Class, o: Option<&mut Output>) -> R<()> {
        match self.pa {
            Pa::Sync => {}
            Pa::Drop => drop(self.e.take_pred_job()),
            Pa::Now => {
                let Some(job) = self.e.take_pred_job() else { return Ok(()) };
                let t = Instant::now();
                let result = job.run();
                let run_nanos = t.elapsed().as_nanos() as u64;
                let t = Instant::now();
                let done = self.e.apply_pred_job(result).map_err(|_| "engine error on apply_pred_job")?;
                let apply_nanos = t.elapsed().as_nanos() as u64;
                if let (Some(done), Some(o)) = (done, o) {
                    (o.candidates, o.selected, o.total, o.vertical) = (done.candidates, done.selected, done.total, done.vertical);
                }
                for (ev, nanos) in [('j', run_nanos), ('u', apply_nanos)] {
                    self.evs.push(Ev { pass: self.pass, row: self.row, seq: self.seq + 1, ev, class, nanos, row_len: 0, units: String::new(), calls: Vec::new(), digits: Vec::new() });
                }
            }
        }
        Ok(())
    }

    fn key(&mut self, k: Key, class: Class) -> R<()> {
        self.cu0 = self.e.pred_catch_ups();
        let t = Instant::now();
        let o = self.e.key(k);
        let nanos = t.elapsed().as_nanos() as u64;
        let mut o = o.map_err(|_| "engine error on a key")?;
        self.commit = o.commit.clone();
        self.settle(class, Some(&mut o))?;
        self.cur = Some(o);
        self.log('k', class, nanos);
        Ok(())
    }

    /// take, run, apply (`shanjie-replay --rerank each`); the apply is its own record, with the row after it.
    fn rerank(&mut self, class: Class) -> R<()> {
        let Some(job) = self.e.take_rerank_job() else { return Ok(()) };
        let result = job.run();
        self.cu0 = self.e.pred_catch_ups();
        let t = Instant::now();
        let mut o = self.e.apply_rerank(result).map_err(|_| "engine error on apply_rerank")?;
        let nanos = t.elapsed().as_nanos() as u64;
        self.settle(class, o.as_mut())?;
        if let Some(o) = o {
            self.cur = Some(o);
        }
        self.log('a', class, nanos);
        Ok(())
    }

    /// `Engine::pick`; whether it did something.
    fn pick(&mut self, index: usize) -> R<bool> {
        self.cu0 = self.e.pred_catch_ups();
        let t = Instant::now();
        let mut o = self.e.pick(index).map_err(|_| "engine error on pick")?;
        let nanos = t.elapsed().as_nanos() as u64;
        let did = o.is_some();
        self.commit = o.as_ref().map_or_else(String::new, |o| o.commit.clone());
        self.settle(Class::Other, o.as_mut())?;
        if let Some(o) = o {
            self.cur = Some(o);
        }
        self.log('p', Class::Other, nanos);
        Ok(did)
    }

    fn cur(&self) -> &Output {
        self.cur.as_ref().expect("a key was pressed")
    }

    /// One row: the left context, the reading key by key with the rerank after each (the same keys as `shanjie-replay`), then, with `correct`, the re-picks, then Enter.
    fn type_row(&mut self, ctx: &str, syls: &[String], gold: &str, len: &core::eval::Lenient, correct: bool) -> R<()> {
        let per: Vec<Vec<Key>> = syls.iter().map(|s| replay::keys_of(s).ok_or("a reading symbol has no key")).collect::<Result<_, _>>()?;
        let ends: Vec<usize> = per.iter().scan(0, |t, v| Some({ *t += v.len(); *t })).collect();
        let typed: Vec<(Key, Class)> = per
            .iter()
            .zip(syls)
            .flat_map(|(keys, s)| {
                let mark = s.chars().count() == 1 && replay::is_mark(s.chars().next().unwrap());
                let n = keys.len();
                keys.iter().enumerate().map(move |(i, &k)| (k, if mark { Class::Other } else if i + 1 == n { Class::Done } else { Class::Mid }))
            })
            .collect();
        self.row += 1;
        self.e.set_left_context(ctx);
        let (mut committed, mut committed_syls) = (String::new(), 0);
        for (k, (key, class)) in typed.into_iter().enumerate() {
            let before = committed.len();
            self.key(key, class)?;
            committed.push_str(&self.cur().commit);
            if committed.len() > before {
                committed_syls = ends.iter().filter(|&&end| end <= k + 1).count();
            }
            self.rerank(class)?;
        }
        if correct && committed.chars().count() == committed_syls {
            let n = syls.len() - committed_syls;
            let rest: String = gold.chars().skip(committed_syls).collect();
            self.correct(&rest, len, n)?;
        }
        self.key(Key::new(KeyKind::Enter), Class::Other)
    }

    fn move_to(&mut self, cursor: &mut usize, j: usize) -> R<()> {
        while *cursor < j {
            self.key(Key::new(KeyKind::Right), Class::Other)?;
            *cursor += 1;
        }
        while *cursor > j {
            self.key(Key::new(KeyKind::Left), Class::Other)?;
            *cursor -= 1;
        }
        Ok(())
    }

    /// `Session::find` of the replay (docs/spec/evaluation.md §4.5).
    fn find(&mut self, cursor: &mut usize, n: usize, max_len: usize, i: usize, gold: &[char], len: &core::eval::Lenient) -> R<Option<(usize, usize)>> {
        for j in i + 1..=n.min(i + max_len) {
            self.move_to(cursor, j)?;
            self.key(Key::new(KeyKind::Space), Class::Other)?;
            if self.cur().selected.is_none() {
                continue;
            }
            let (total, mut hit) = (self.cur().total as usize, None);
            loop {
                let (first, page) = (self.cur().first as usize, &self.cur().candidates);
                hit = hit.or_else(|| {
                    page.iter()
                        .position(|w| {
                            let l = w.chars().count();
                            l >= j - i && l <= j && len.apply(w) == len.apply(&gold[j - l..j].iter().collect::<String>())
                        })
                        .map(|k| first + k)
                });
                if hit.is_some() || first + page.len() >= total {
                    break;
                }
                self.key(Key::new(KeyKind::Space), Class::Other)?;
            }
            self.key(Key::new(KeyKind::Esc), Class::Other)?;
            if let Some(idx) = hit {
                return Ok(Some((j, idx)));
            }
        }
        Ok(None)
    }

    /// `Session::correct` of the replay, with the one difference that the right item is chosen with `Engine::pick` on its page position, not with its digit key (the
    /// digit key reaches the engine through `Engine::key`, which is the call site `key`; `pick` is the site `pick`, which only this call reaches).
    fn correct(&mut self, gold: &str, len: &core::eval::Lenient, n: usize) -> R<()> {
        let (graw, gl): (Vec<char>, Vec<char>) = (gold.chars().collect(), len.apply(gold).chars().collect());
        let (max_len, mut cursor) = (self.e.max_window_len(), n);
        for _ in 0..2 * graw.len() {
            let shown: Vec<char> = len.apply(&self.cur().preedit).chars().collect();
            if shown == gl || shown.len() != gl.len() || gl.len() != n {
                break;
            }
            let i = (0..gl.len()).find(|&i| shown[i] != gl[i]).expect("the texts differ");
            let before = self.cur().preedit.clone();
            let Some((j, idx)) = self.find(&mut cursor, n, max_len, i, &graw, len)? else { break };
            self.key(Key::new(KeyKind::Space), Class::Other)?;
            for _ in 0..idx / PAGE_SIZE {
                self.key(Key::new(KeyKind::Space), Class::Other)?;
            }
            let _ = j;
            if !self.pick(idx % PAGE_SIZE)? {
                break;
            }
            self.rerank(Class::Other)?;
            if self.cur().preedit == before {
                break;
            }
        }
        Ok(())
    }
}

fn root() -> PathBuf {
    common::root()
}

fn build(profile: Profile, learn: bool, pred_on: bool, pa: Pa) -> R<Probe> {
    let root = root();
    let lm = root.join("data/lm/bigram.sjlm");
    let tl = root.join("data/lm/tinylm.sjtl");
    let co = root.join("data/lm/colloquial.sjlm");
    for f in [&lm, &tl, &co] {
        if !f.is_file() {
            return Err("a model file is missing (data/lm)".into());
        }
    }
    let mut e = replay::build_engine_packs(&root, &lm, Some(tl.as_path()), Some(co.as_path()), profile, learn, false, replay::PACKS)?;
    // What the App's `Shell.setUp` sends beyond what the replay's builder sets: the English mixing on, its three switches at their defaults.
    let f = |_| "a setting failed".to_string();
    e.set_english(true).map_err(f)?;
    e.set_english_overwrite(false).map_err(f)?;
    e.set_english_key_order(true).map_err(f)?;
    e.set_english_reversal_guard(true).map_err(f)?;
    e.set_tone3(true).map_err(f)?;
    e.set_rerank_level(RerankLevel::Standard).map_err(f)?;
    e.set_today(Some(DAY));
    let _ = e.pred_probe_take_digits();
    let _ = e.pred_probe_take(); // the builder's `set_prediction(false)` is not a measurement
    // Before the first `set_prediction(true)`, so no row is ever planned by a synchronous engine and left owed by the other.
    e.set_pred_async(pa != Pa::Sync);
    let mut p = Probe { e, pred_on, pa, pass: 1, row: 0, seq: 0, cur: None, evs: Vec::new(), pred_txt: String::new(), sent_txt: String::new(), commit: String::new(), cu0: 0 };
    p.setting(|e| e.set_prediction(pred_on))?;
    Ok(p)
}

impl Probe {
    /// A setting call that recomputes the row (`set_prediction`, `set_candidate_length_cap`), recorded as an event.
    fn setting(&mut self, f: impl FnOnce(&mut Engine) -> Result<Output, EngineError>) -> R<()> {
        self.cu0 = self.e.pred_catch_ups();
        let t = Instant::now();
        let o = f(&mut self.e).map_err(|_| "a setting failed")?;
        let nanos = t.elapsed().as_nanos() as u64;
        self.commit = o.commit.clone();
        self.cur = Some(o);
        self.log('s', Class::Other, nanos);
        Ok(())
    }
}

fn rows_of_arm1() -> R<Vec<(String, core::Syls, String)>> {
    let mut rows = common::read_rows(root().join("eval/dev/user-typing.txt").to_str().ok_or("path")?)?;
    rows.extend(common::dev_rows(302)?);
    Ok(rows)
}

// ---------- arm 3: the synthetic keys file ----------

/// Token to key: a zhuyin syllable is typed as `shanjie-replay` types it, `z:` and symbols are the symbols alone (no closing tone key), the rest are the key
/// names of the engine tests (`S-x` Shift, `_` Space, `Cmd-BS`, `Down`, ...).
fn key_of(tok: &str) -> Key {
    let with = |kind, modifiers| Key { kind, ch: '\0', modifiers };
    match tok {
        "_" => Key::new(KeyKind::Space),
        "Enter" => Key::new(KeyKind::Enter),
        "Esc" => Key::new(KeyKind::Esc),
        "BS" => Key::new(KeyKind::Backspace),
        "Left" => Key::new(KeyKind::Left),
        "Right" => Key::new(KeyKind::Right),
        "Down" => Key::new(KeyKind::Down),
        "Up" => Key::new(KeyKind::Up),
        "Tab" => Key::new(KeyKind::Tab),
        "Home" => Key::new(KeyKind::Home),
        "End" => Key::new(KeyKind::End),
        "Cmd-BS" => with(KeyKind::Backspace, MOD_COMMAND),
        t if t.starts_with("S-") => Key::ch(t[2..].chars().next().unwrap(), MOD_SHIFT),
        t => {
            assert!(t.chars().count() == 1, "unknown token {t}");
            Key::ch(t.chars().next().unwrap(), 0)
        }
    }
}

fn is_zhuyin(c: char) -> bool {
    ('\u{3105}'..='\u{3129}').contains(&c) || "ˊˇˋ˙".contains(c)
}

/// The English table of arm 3 (synthetic): the App ships none, so `predict_english_capped` is only reachable with one; two rows are enough.
fn synthetic_english_table(text: &str) -> R<std::sync::Arc<core::english_next::EnglishTable>> {
    core::english_next::EnglishTable::parse(text).map(std::sync::Arc::new).map_err(|e| e.to_string())
}

/// Arm 3 loads the English table and sends every line; arm 2 sends the `@pick` lines only (`pick_only`), after its public rows: re-picks of ordinary window items never
/// recompute the row (`Engine::pick` recomputes only after a short word's English item, a digits item or a mixed word), so the call site `pick` is reached there only this way.
fn run_script(p: &mut Probe, file: &Path, pick_only: bool) -> R<()> {
    let text = std::fs::read_to_string(file).map_err(|_| "cannot read the keys file")?;
    if !pick_only {
        let mut table = String::new();
        for l in text.lines().filter(|l| l.starts_with('%')) {
            table.push_str(&l[1..]);
            table.push('\n');
        }
        p.e.set_english_next(Some(synthetic_english_table(&table)?));
        let _ = p.e.pred_probe_take();
    }
    let layout = Layout::Standard;
    for l in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('%') && (!pick_only || l.contains("@pick:"))) {
        p.row += 1;
        for tok in l.split_whitespace() {
            if let Some(v) = tok.strip_prefix("@left:") {
                p.e.set_left_context(v);
            } else if let Some(v) = tok.strip_prefix("@pick:") {
                // `last`: the last item on the page the window shows (the short word's English item, the digits item: only these recompute the row).
                let at = if v == "last" { p.cur().candidates.len().saturating_sub(1) } else { v.parse().map_err(|_| "bad @pick")? };
                if !p.pick(at)? {
                    // With the row off the window has no row items in front (docs/spec/prediction.md §5), so a `@pick` meant for them can find
                    // nothing: the off run is only the timing baseline, so it goes on and says so; with the row on it is an error.
                    if !p.pred_on {
                        eprintln!("line {}: @pick found nothing to pick (row off): skipped", p.row);
                        continue;
                    }
                    return Err(format!("line {}: @pick found nothing to pick", p.row));
                }
            } else if let Some(v) = tok.strip_prefix("@cap:") {
                p.setting(|e| e.set_candidate_length_cap(v == "on"))?;
            } else if let Some(v) = tok.strip_prefix("@english:") {
                p.setting(|e| e.set_english(v == "on"))?;
            } else if let Some(v) = tok.strip_prefix("@abbr:") {
                p.setting(|e| e.set_abbreviation(v == "on"))?;
            } else if let Some(v) = tok.strip_prefix("z:") {
                // The symbols alone: an unfinished unit.
                for c in v.chars() {
                    p.key(Key::ch(layout.key_of_symbol(c).ok_or("a symbol without a key")?, 0), Class::Mid)?;
                    p.rerank(Class::Mid)?;
                }
            } else if tok.chars().next().is_some_and(is_zhuyin) {
                let keys = replay::keys_of(tok).ok_or("a reading symbol has no key")?;
                let n = keys.len();
                for (i, k) in keys.into_iter().enumerate() {
                    let class = if i + 1 == n { Class::Done } else { Class::Mid };
                    p.key(k, class)?;
                    p.rerank(class)?;
                }
            } else {
                // `Right*30`: the key 30 times.
                let (name, n) = tok.split_once('*').map_or((tok, 1), |(k, n)| (k, n.parse().unwrap_or(1)));
                for _ in 0..n {
                    p.key(key_of(name), Class::Other)?;
                    p.rerank(Class::Other)?;
                }
            }
        }
        // Every line starts from an empty composition and the settings of the start.
        let _ = p.e.reset(ResetMode::Commit);
        p.setting(|e| e.set_english(true))?;
        p.setting(|e| e.set_abbreviation(false))?;
        p.setting(|e| e.set_candidate_length_cap(false))?;
    }
    Ok(())
}

// ---------- the files ----------

fn write_rows(evs: &[Ev]) -> String {
    let mut s = String::new();
    for (i, v) in evs.iter().enumerate() {
        let _ = writeln!(s, "E\t{i}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", v.pass, v.row, v.seq, v.ev, v.class.name(), v.nanos, v.row_len, v.units);
        for c in &v.calls {
            let _ = writeln!(s, "C\t{}\t{}\t{}\t{}", c.site, c.nanos, c.starts, c.symbols);
            for r in &c.recs {
                let _ = writeln!(s, "S\t{}\t{}\t{}\t{}", kind_name(r.kind), r.nanos, r.scan as u8, r.pa as u8);
            }
        }
        // The digit layer (slowkey-0): D one entry, X one `decide` call in it, Z one split of that call.
        for d in &v.digits {
            let _ = writeln!(s, "D\t{}\t{}", d.entry, d.nanos);
            for x in &d.decides {
                let _ = writeln!(s, "X\t{}\t{}\t{}", x.total_ns, x.tail_units_ns, x.splits.len());
                for z in &x.splits {
                    let _ = writeln!(
                        s,
                        "Z\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                        z.m, z.tail_syms, z.closed as u8, z.lpd_ns, z.lpz_run as u8, z.lpz_ns, z.digit_branch as u8, z.bucket, z.compat, z.scan_ns, z.score_ns, z.tail
                    );
                }
            }
        }
    }
    s
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn site_count(evs: &[Ev], site: &str) -> usize {
    evs.iter().flat_map(|v| &v.calls).filter(|c| c.site == site).count()
}

/// The contract's §3.2 table for one arm (the row on): the counts, and the items that must be above 0.
fn coverage(arm: u8, evs: &[Ev], learned: Option<usize>) -> (String, Vec<String>) {
    let keys = || evs.iter().filter(|v| v.ev == 'k');
    let any = |v: &Ev, f: &dyn Fn(&core::engine::pred_probe::PredStart) -> bool| v.calls.iter().flat_map(|c| &c.recs).any(f);
    let n_row = keys().filter(|v| v.row_len > 0).count();
    let n_scan = keys().filter(|v| any(v, &|r| r.scan)).count();
    let n_run = keys().filter(|v| any(v, &|r| r.kind == core::engine::pred_probe::PredKind::RunRow)).count();
    let n_dig = keys().filter(|v| any(v, &|r| r.kind == core::engine::pred_probe::PredKind::Digits)).count();
    let n_eng = keys().filter(|v| any(v, &|r| r.kind == core::engine::pred_probe::PredKind::English)).count();
    let n_pa = keys().filter(|v| any(v, &|r| r.pa)).count();
    let mut s = format!("arm {arm}: events {} keys {} keys_with_row {n_row} scan_keys {n_scan} run_row_keys {n_run} digits_keys {n_dig} english_keys {n_eng} pa_keys {n_pa}\n", evs.len(), keys().count());
    if let Some(n) = learned {
        let _ = writeln!(s, "arm {arm}: learner records {n}");
    }
    for (site, line) in SITES {
        let _ = writeln!(s, "arm {arm}: site {site} (main line {line}) calls {}", site_count(evs, site));
    }
    let mut zero = Vec::new();
    let mut need = |name: &str, n: usize| {
        if n == 0 {
            zero.push(name.to_string());
        }
    };
    let sc = |site: &str| site_count(evs, site);
    match arm {
        1 => {
            need("keys_with_row", n_row);
            need("site key", sc("key"));
            need("site rerank_apply", sc("rerank_apply"));
            need("site set_prediction", sc("set_prediction"));
        }
        2 => {
            need("learner records", learned.unwrap_or(0));
            need("scan_keys", n_scan);
            need("site key", sc("key"));
            need("site pick", sc("pick"));
        }
        _ => {
            need("run_row_keys", n_run);
            need("digits_keys", n_dig);
            need("english_keys", n_eng);
            need("pa_keys", n_pa);
            for (site, _) in SITES.iter().filter(|(s, _)| ["end_run_then", "settle_with", "drun_boundary", "forget_pred", "forget_window", "pick", "set_candidate_length_cap"].contains(s)) {
                need(&format!("site {site}"), sc(site));
            }
        }
    }
    (s, zero)
}

fn run(args: &[String]) -> R<()> {
    let (mut arm, mut profile, mut pred, mut out) = (0u8, Profile::Chat, true, None::<PathBuf>);
    let (mut pname, mut pa) = ("chat", Pa::Sync);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| "missing option value".to_string());
        match a.as_str() {
            "--arm" => arm = val()?.parse().map_err(|_| "bad --arm")?,
            "--profile" => match val()?.as_str() {
                "chat" => (profile, pname) = (Profile::Chat, "chat"),
                "formal" => (profile, pname) = (Profile::Formal, "formal"),
                _ => return Err("--profile must be chat or formal".into()),
            },
            "--pred" => pred = matches!(val()?.as_str(), "on"),
            "--pred-async" => {
                pa = match val()?.as_str() {
                    "none" => Pa::Sync,
                    "now" => Pa::Now,
                    "drop" => Pa::Drop,
                    _ => return Err("--pred-async must be none, now or drop".into()),
                }
            }
            "--out" => out = Some(PathBuf::from(val()?)),
            _ => return Err("unknown argument".into()),
        }
    }
    let out = out.ok_or("--out is needed")?;
    if !(1..=3).contains(&arm) {
        return Err("--arm must be 1, 2 or 3".into());
    }
    if pa != Pa::Sync && !pred {
        return Err("--pred-async needs --pred on".into());
    }
    let len = common::load_lenient()?;
    let mut p = build(profile, arm == 2, pred, pa)?;
    let t0 = Instant::now();
    let mut learned = None;
    match arm {
        1 => {
            for (sent, syls, ctx) in rows_of_arm1()? {
                p.type_row(&ctx, &syls, &sent, &len, false)?;
            }
        }
        2 => {
            let rows = rows_of_arm1()?;
            for pass in [1u8, 2] {
                p.pass = pass;
                p.row = 0;
                for (sent, syls, ctx) in &rows {
                    p.type_row(ctx, syls, sent, &len, pass == 1)?;
                }
                if pass == 1 {
                    run_script(&mut p, &root().join("core/tests/data/pred_probe_keys.txt"), true)?;
                }
                if pass == 1 {
                    eprintln!("arm 2: learner records after pass 1: {}", p.e.learner().records().len());
                }
            }
            learned = Some(p.e.learner().records().len());
        }
        _ => {
            run_script(&mut p, &root().join("core/tests/data/pred_probe_keys.txt"), false)?;
        }
    }
    let tag = pa.tag(pred);
    std::fs::write(out.join(format!("arm{arm}-{pname}-{tag}.rows.tsv")), write_rows(&p.evs)).map_err(|_| "cannot write the rows file")?;
    if pred {
        // The synchronous run's prediction file keeps the name it always had; an async run's has its mode in it.
        let stem = if pa == Pa::Sync { format!("arm{arm}-{pname}") } else { format!("arm{arm}-{pname}-{tag}") };
        std::fs::write(out.join(format!("{stem}.pred.txt")), &p.pred_txt).map_err(|_| "cannot write the prediction file")?;
        std::fs::write(out.join(format!("{stem}.sent.txt")), &p.sent_txt).map_err(|_| "cannot write the sent file")?;
    }
    println!("arm {arm} {pname} pred={tag}: events {} ({} keys, {} catch-ups)", p.evs.len(), p.evs.iter().filter(|v| v.ev == 'k').count(), p.e.pred_catch_ups());
    // The coverage table counts what the records of `predict_*_capped` show; with `--pred-async` those records are made in `PredJob::run`, which the engine's probe does not see,
    // so the table (and its stop on a zero) is the synchronous run's.
    if pa == Pa::Sync {
        let (text, zero) = coverage(arm, &p.evs, learned);
        print!("{text}");
        println!("arm {arm} {pname} pred={tag}: {:.1} s", t0.elapsed().as_secs_f64());
        if pred && !zero.is_empty() {
            println!("arm {arm} {pname}: ZERO {}", zero.join(", "));
            std::process::exit(3);
        }
    } else {
        println!("arm {arm} {pname} pred={tag}: {:.1} s", t0.elapsed().as_secs_f64());
    }
    Ok(())
}

/// `compare-drop DIR arm<N>-<profile>`: the drop run's prediction file against the synchronous run's, only after the events that read the row
/// (`pred_probe::compare_drop`), and the two sent-text files byte for byte. Exits 4 on any difference (the contract's §4 stop).
fn compare_drop_cmd(dir: &Path, stem: &str) -> R<()> {
    let read = |f: String| std::fs::read_to_string(dir.join(f)).map_err(|_| "cannot read a file of the run");
    let (sync, drop) = (read(format!("{stem}.pred.txt"))?, read(format!("{stem}-drop.pred.txt"))?);
    let (sent_sync, sent_drop) = (read(format!("{stem}.sent.txt"))?, read(format!("{stem}-drop.sent.txt"))?);
    let c = compare_drop(&sync, &drop);
    let sent_same = sent_sync == sent_drop;
    println!("{stem}: {} events that read the row compared, {} differ; sent text {}", c.compared, c.mismatches.len(), if sent_same { "identical" } else { "DIFFERENT" });
    for (pass, row, seq) in c.mismatches.iter().take(20) {
        println!("differs at pass {pass} row {row} seq {seq}");
    }
    if c.compared == 0 {
        println!("{stem}: nothing compared: the drop run never read an owed row");
    }
    if !c.mismatches.is_empty() || !sent_same || c.compared == 0 {
        std::process::exit(4);
    }
    Ok(())
}

// ---------- report ----------

struct Cl {
    nanos: Vec<f64>,
}

struct Parsed {
    evs: Vec<Ev>,
}

fn parse_rows(text: &str) -> Parsed {
    use core::digits::{DecideProbe, SplitProbe};
    use core::engine::pred_probe::{DigitKey, PredCall, PredKind, PredStart};
    let mut evs: Vec<Ev> = Vec::new();
    let leak = |s: &str| -> &'static str { SITES.iter().map(|x| x.0).find(|x| *x == s).unwrap_or("?") };
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        match f[0] {
            "E" => evs.push(Ev {
                pass: f[2].parse().unwrap(),
                row: f[3].parse().unwrap(),
                seq: f[4].parse().unwrap(),
                ev: f[5].chars().next().unwrap(),
                class: match f[6] {
                    "mid" => Class::Mid,
                    "done" => Class::Done,
                    _ => Class::Other,
                },
                nanos: f[7].parse().unwrap(),
                row_len: f[8].parse().unwrap(),
                units: f.get(9).unwrap_or(&"").to_string(),
                calls: Vec::new(),
                digits: Vec::new(),
            }),
            "C" => evs.last_mut().unwrap().calls.push(PredCall { site: leak(f[1]), nanos: f[2].parse().unwrap(), starts: f[3].parse().unwrap(), symbols: f[4].parse().unwrap(), recs: Vec::new() }),
            "S" => {
                let kind = match f[1] {
                    "english" => PredKind::English,
                    "digits" => PredKind::Digits,
                    "run_row" => PredKind::RunRow,
                    _ => PredKind::General,
                };
                evs.last_mut().unwrap().calls.last_mut().unwrap().recs.push(PredStart { kind, nanos: f[2].parse().unwrap(), scan: f[3] == "1", pa: f[4] == "1" });
            }
            "D" => evs.last_mut().unwrap().digits.push(DigitKey { entry: if f[1] == "start" { "start" } else { "run" }, nanos: f[2].parse().unwrap(), decides: Vec::new() }),
            "X" => evs.last_mut().unwrap().digits.last_mut().unwrap().decides.push(DecideProbe { total_ns: f[1].parse().unwrap(), tail_units_ns: f[2].parse().unwrap(), splits: Vec::new() }),
            "Z" => evs.last_mut().unwrap().digits.last_mut().unwrap().decides.last_mut().unwrap().splits.push(SplitProbe {
                m: f[1].parse().unwrap(),
                tail_syms: f[2].parse().unwrap(),
                closed: f[3] == "1",
                lpd_ns: f[4].parse().unwrap(),
                lpz_run: f[5] == "1",
                lpz_ns: f[6].parse().unwrap(),
                digit_branch: f[7] == "1",
                bucket: f[8].parse().unwrap(),
                compat: f[9].parse().unwrap(),
                scan_ns: f[10].parse().unwrap(),
                score_ns: f[11].parse().unwrap(),
                tail: f.get(12).unwrap_or(&"").to_string(),
            }),
            _ => {}
        }
    }
    Parsed { evs }
}

// ---------- report: the digit layer (contract slowkey-0 §1.2, §4) ----------

/// (digit-key-first, length) of the last pending unit: its first symbol sits on a digit key of the standard layout (the keys 1 2 5 8 9 0 are ㄅㄉㄓㄚㄞㄢ;
/// the tone keys 3 4 6 7 are digits too but no unit starts with a tone). `None` without a pending unit.
fn first_unit(units: &str) -> Option<(bool, usize)> {
    let u = units.rsplit('+').next()?;
    let first = u.chars().next()?;
    Some((Layout::Standard.key_of_symbol(first).is_some_and(|k| k.is_ascii_digit()), u.chars().count()))
}

/// One key's time (ns) split as the contract's §1.2 asks; `+=` adds keys up.
#[derive(Default, Clone, Copy)]
struct Br {
    n: usize,
    whole: f64,
    /// All `recompute_pred` calls of the key (the prediction row).
    pred: f64,
    /// All digit-layer entries (`digit_start`, `digit_run_key`).
    dig: f64,
    /// All `decide` calls inside them.
    dec: f64,
    lpd: f64,
    tail: f64,
    /// `lp_z` with digits in front: the whole, then `scan_ns` and `score_ns` of the probe. Tail of one unfinished unit (contract slowkey-1): `scan_ns` finds the
    /// words the context has seen and reads the per-prefix tables, `score_ns` scores the seen words and adds; any other tail: the `compat_words` scan and the per-word scoring.
    zd: f64,
    zd_scan: f64,
    zd_score: f64,
    /// `lp_z` with no digit in front, the same two times.
    zp: f64,
    zp_scan: f64,
    zp_score: f64,
}

impl Br {
    fn of(v: &Ev) -> Br {
        let mut b = Br { n: 1, whole: v.nanos as f64, pred: v.calls.iter().map(|c| c.nanos as f64).sum(), ..Default::default() };
        for d in &v.digits {
            b.dig += d.nanos as f64;
            for x in &d.decides {
                b.dec += x.total_ns as f64;
                b.tail += x.tail_units_ns as f64;
                for z in &x.splits {
                    b.lpd += z.lpd_ns as f64;
                    if z.lpz_run {
                        let (t, sc, so) = if z.digit_branch { (&mut b.zd, &mut b.zd_scan, &mut b.zd_score) } else { (&mut b.zp, &mut b.zp_scan, &mut b.zp_score) };
                        (*t, *sc, *so) = (*t + z.lpz_ns as f64, *sc + z.scan_ns as f64, *so + z.score_ns as f64);
                    }
                }
            }
        }
        b
    }
    fn add(&mut self, o: &Br) {
        self.n += o.n;
        for (a, b) in [
            (&mut self.whole, o.whole),
            (&mut self.pred, o.pred),
            (&mut self.dig, o.dig),
            (&mut self.dec, o.dec),
            (&mut self.lpd, o.lpd),
            (&mut self.tail, o.tail),
            (&mut self.zd, o.zd),
            (&mut self.zd_scan, o.zd_scan),
            (&mut self.zd_score, o.zd_score),
            (&mut self.zp, o.zp),
            (&mut self.zp_scan, o.zp_scan),
            (&mut self.zp_score, o.zp_score),
        ] {
            *a += b;
        }
    }
    /// The contract's "其他": the key minus the prediction row minus the digit-layer entries.
    fn other(&self) -> f64 {
        (self.whole - self.pred - self.dig).max(0.0)
    }
    fn line(&self) -> String {
        let ms = |x: f64| x / 1e6;
        let pc = |x: f64| 100.0 * x / self.whole.max(1.0);
        let dec_misc = (self.dec - self.lpd - self.tail - self.zd - self.zp).max(0.0);
        format!(
            "keys {} whole {:.1} ms | pred row {:.1} ({:.0}%) | digit layer {:.1} ({:.0}%): outside decide {:.1}, decide {:.1} = lp_d {:.1} + tail_units {:.1} + lp_z digits-in-front {:.1} (find {:.1}, score {:.1}) + lp_z plain {:.1} (find {:.1}, score {:.1}) + misc {:.1} | other {:.1} ({:.0}%)",
            self.n,
            ms(self.whole),
            ms(self.pred),
            pc(self.pred),
            ms(self.dig),
            pc(self.dig),
            ms((self.dig - self.dec).max(0.0)),
            ms(self.dec),
            ms(self.lpd),
            ms(self.tail),
            ms(self.zd),
            ms(self.zd_scan),
            ms(self.zd_score),
            ms(self.zp),
            ms(self.zp_scan),
            ms(self.zp_score),
            ms(dec_misc),
            ms(self.other()),
            pc(self.other())
        )
    }
}

/// The tables of §1.2 for one process (`label`: row on or off): the mid-syllable keys by first-symbol key and unit length, the breakdown of the
/// digit-key-first ones, and the medians of bucket entries and of the words scored one by one (the seen words of a one-unit tail, the bucket's words otherwise) per `lp_z` branch.
fn digit_tables(label: &str, p: &Parsed) {
    let mid: Vec<&Ev> = p.evs.iter().filter(|v| v.ev == 'k' && v.class == Class::Mid).collect();
    for digit in [true, false] {
        for len in 1..=3usize {
            let mut ms: Vec<f64> = mid.iter().filter(|v| first_unit(&v.units).is_some_and(|(d, l)| d == digit && l.min(3) == len)).map(|v| v.nanos as f64 / 1e6).collect();
            let (p50, p95) = (pct(&mut ms, 0.5), pct(&mut ms, 0.95));
            println!(
                "mid keys {label} {} unit len {}{}: n {:>5} p50 {p50:.3} p95 {p95:.3} max {:.3} sum {:.1} ms",
                if digit { "digit-first " } else { "letter-first" },
                len,
                if len == 3 { "+" } else { " " },
                ms.len(),
                ms.iter().copied().fold(f64::NAN, f64::max),
                ms.iter().sum::<f64>()
            );
        }
    }
    for len in 1..=3usize {
        let mut sum = Br::default();
        let (mut zd, mut zp): ((Vec<f64>, Vec<f64>), (Vec<f64>, Vec<f64>)) = Default::default();
        for v in mid.iter().filter(|v| first_unit(&v.units).is_some_and(|(d, l)| d && l.min(3) == len)) {
            sum.add(&Br::of(v));
            for z in v.digits.iter().flat_map(|d| &d.decides).flat_map(|x| &x.splits).filter(|z| z.lpz_run) {
                let t = if z.digit_branch { &mut zd } else { &mut zp };
                t.0.push(z.bucket as f64);
                t.1.push(z.compat as f64);
            }
        }
        println!("breakdown {label} digit-first unit len {len}{}: {}", if len == 3 { "+" } else { "" }, sum.line());
        for (name, t) in [("digits-in-front", &mut zd), ("plain", &mut zp)] {
            println!("  lp_z {name}: splits {} median bucket entries {} median words scored one by one {}", t.0.len(), pct(&mut t.0, 0.5), pct(&mut t.1, 0.5));
        }
    }
}

/// The slowest 20 key events of one process with their breakdown and tails (public rows or the synthetic file).
fn slowest(p: &Parsed) {
    let mut ks: Vec<&Ev> = p.evs.iter().filter(|v| v.ev == 'k').collect();
    ks.sort_by(|x, y| y.nanos.cmp(&x.nanos));
    for v in ks.iter().take(20) {
        let b = Br::of(v);
        let ms = |x: f64| x / 1e6;
        println!(
            "slow row {} seq {} class {} key {:.3} ms: pred row {:.3} digit layer {:.3} (decide {:.3}: lp_d {:.3} tail_units {:.3} lp_z digits {:.3} plain {:.3}) other {:.3} units {}",
            v.row,
            v.seq,
            v.class.name(),
            ms(b.whole),
            ms(b.pred),
            ms(b.dig),
            ms(b.dec),
            ms(b.lpd),
            ms(b.tail),
            ms(b.zd),
            ms(b.zp),
            ms(b.other()),
            v.units
        );
        for z in v.digits.iter().flat_map(|d| &d.decides).flat_map(|x| &x.splits).filter(|z| z.lpz_run) {
            println!(
                "    split m {} tail {} ({} symbols{}) {} lp_z {:.3} ms (find {:.3}, score {:.3}) bucket {} scored {}",
                z.m,
                z.tail,
                z.tail_syms,
                if z.closed { ", closed" } else { "" },
                if z.digit_branch { "digits-in-front" } else { "plain" },
                z.lpz_ns as f64 / 1e6,
                z.scan_ns as f64 / 1e6,
                z.score_ns as f64 / 1e6,
                z.bucket,
                z.compat
            );
        }
    }
}

/// The stop statistic of contract slowkey-0 §4, per process of arm 1 (chat and formal, row on and off): over the digit-key-first mid-syllable keys with a
/// unit of length 2 and a whole key above 5 ms, the sum of "other" over the sum of the whole keys, and how many keys. A process above 0.5, or with no
/// such key, stops the slice.
fn slowkey_stop(dir: &Path, names: &[String]) -> R<()> {
    let files: Vec<&String> = names.iter().filter(|n| n.starts_with("arm1-") && n.ends_with(".rows.tsv")).collect();
    let mut stop = files.len() != 4;
    if stop {
        println!("SLOWKEY-0 stop statistic: expected the 4 arm-1 processes, found {}", files.len());
    }
    for f in files {
        let t = std::fs::read_to_string(dir.join(f)).map_err(|_| "read")?;
        let mut p = parse_rows(&t);
        let last = p.evs.iter().map(|v| v.pass).max().unwrap_or(1);
        p.evs.retain(|v| v.pass == last);
        let sel: Vec<&Ev> = p.evs.iter().filter(|v| v.ev == 'k' && v.class == Class::Mid && v.nanos > 5_000_000 && first_unit(&v.units) == Some((true, 2))).collect();
        let (mut other, mut whole) = (0.0, 0.0);
        for v in &sel {
            let b = Br::of(v);
            (other, whole) = (other + b.other(), whole + b.whole);
        }
        let ratio = other / whole;
        let flag = sel.is_empty() || ratio > 0.5;
        stop |= flag;
        println!("SLOWKEY-0 stop statistic {f}: keys {} sum other / sum whole key {}{}", sel.len(), if sel.is_empty() { "n/a".to_string() } else { format!("{ratio:.3}") }, if flag { "  STOP (above 0.5 or no key)" } else { "" });
    }
    println!("SLOWKEY-0 stop statistic: {}", if stop { "STOP, report before SLOWKEY-1" } else { "no process stops (all at or below 0.5, each with keys)" });
    Ok(())
}

fn report(dir: &Path) -> R<()> {
    let mut names: Vec<String> = std::fs::read_dir(dir).map_err(|_| "cannot read the folder")?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for on in names.iter().filter(|n| n.ends_with("-on.rows.tsv")) {
        let base = on.trim_end_matches("-on.rows.tsv");
        let off = format!("{base}-off.rows.tsv");
        // Only the last pass counts (docs/contracts PRED-LAT-0 §3.2: arm 2 learns in pass 1 and is recorded in pass 2; arms 1 and 3 have one pass).
        let last_pass = |mut p: Parsed| {
            let last = p.evs.iter().map(|v| v.pass).max().unwrap_or(1);
            p.evs.retain(|v| v.pass == last);
            p
        };
        let a = last_pass(parse_rows(&std::fs::read_to_string(dir.join(on)).map_err(|_| "read")?));
        let b = std::fs::read_to_string(dir.join(&off)).ok().map(|t| last_pass(parse_rows(&t)));
        println!("== {base}");
        // Per class of key events: p50 and p95 of Engine::key, row on, row off, and the difference.
        for class in [Class::Mid, Class::Done, Class::Other] {
            let pick = |p: &Parsed| Cl { nanos: p.evs.iter().filter(|v| v.ev == 'k' && v.class == class).map(|v| v.nanos as f64 / 1e6).collect() };
            let (mut x, y) = (pick(&a), b.as_ref().map(pick));
            let (n, p50, p95) = (x.nanos.len(), pct(&mut x.nanos, 0.5), pct(&mut x.nanos, 0.95));
            match y {
                Some(mut y) => {
                    let (q50, q95) = (pct(&mut y.nanos, 0.5), pct(&mut y.nanos, 0.95));
                    println!("class {:<5} keys {n:>5}  on p50 {p50:.3} p95 {p95:.3} ms  off p50 {q50:.3} p95 {q95:.3} ms  diff p50 {:.3} p95 {:.3} ms", class.name(), p50 - q50, p95 - q95)
                }
                None => println!("class {:<5} keys {n:>5}  on p50 {p50:.3} p95 {p95:.3} ms", class.name()),
            }
        }
        // The stop statistic of the contract's §7: recompute_pred (the site `key`) over Engine::key, per mid-syllable key, row on.
        let mid: Vec<&Ev> = a.evs.iter().filter(|v| v.ev == 'k' && v.class == Class::Mid).collect();
        let ratio = |v: &Ev| v.calls.iter().filter(|c| c.site == "key").map(|c| c.nanos).sum::<u64>() as f64 / v.nanos.max(1) as f64;
        let mut all: Vec<f64> = mid.iter().map(|v| ratio(v)).collect();
        let mut with: Vec<f64> = mid.iter().filter(|v| v.calls.iter().any(|c| c.site == "key")).map(|v| ratio(v)).collect();
        println!("stop statistic: median recompute_pred / Engine::key over {} mid-syllable keys {:.3}; over the {} of them with a call {:.3}", all.len(), pct(&mut all, 0.5), with.len(), pct(&mut with, 0.5));
        // The share of each kind of start, and each site's time.
        let calls: Vec<&core::engine::pred_probe::PredCall> = a.evs.iter().flat_map(|v| &v.calls).collect();
        let total: f64 = calls.iter().map(|c| c.nanos as f64).sum();
        for k in [core::engine::pred_probe::PredKind::General, core::engine::pred_probe::PredKind::English, core::engine::pred_probe::PredKind::Digits, core::engine::pred_probe::PredKind::RunRow] {
            let (n, ns): (usize, f64) = calls.iter().flat_map(|c| &c.recs).filter(|r| r.kind == k).fold((0, 0.0), |(n, s), r| (n + 1, s + r.nanos as f64));
            println!("starts {:<8} {n:>6} queries, {:.1}% of all recompute_pred time", kind_name(k), 100.0 * ns / total.max(1.0));
        }
        let starts: f64 = calls.iter().map(|c| c.starts as f64).sum::<f64>() / calls.len().max(1) as f64;
        println!("calls {} mean starts per call {starts:.2}", calls.len());
        for (site, line) in SITES {
            let mut v: Vec<f64> = calls.iter().filter(|c| c.site == site).map(|c| c.nanos as f64 / 1e6).collect();
            if !v.is_empty() {
                println!("site {site:<24} (main line {line:>4}) calls {:>6}  p50 {:.3} p95 {:.3} ms", v.len(), pct(&mut v, 0.5), pct(&mut v, 0.95));
            }
        }
        // The slowest 20 keys: starts and the unfinished units (public rows or the synthetic file).
        let mut ks: Vec<&Ev> = a.evs.iter().filter(|v| v.ev == 'k').collect();
        ks.sort_by(|x, y| y.nanos.cmp(&x.nanos));
        for v in ks.iter().take(20) {
            let c: u64 = v.calls.iter().map(|c| c.nanos).sum();
            let st: usize = v.calls.iter().map(|c| c.starts).sum();
            println!("slow row {} seq {} class {} key {:.3} ms recompute {:.3} ms starts {st} units {}", v.row, v.seq, v.class.name(), v.nanos as f64 / 1e6, c as f64 / 1e6, v.units);
        }
        // SLOWKEY-0 (contract §1.2): the digit layer, row on and off.
        digit_tables("row on ", &a);
        if let Some(b) = &b {
            digit_tables("row off", b);
        }
        println!("slowest 20 keys with the digit-layer breakdown (row on):");
        slowest(&a);
    }
    slowkey_stop(dir, &names)?;
    report_async(dir, &names)
}

/// The `-now` runs (`--pred-async now`) against the same arm's row-off run, per class of key (the contract pred-latency-2 §3 item 5, one row of it): `Engine::key`
/// (p50 within 0.10 ms and p95 within 0.30 ms of the off run's), `PredJob::run` (reported only) and `apply_pred_job` (p95 within 0.30 ms). Only the last pass counts, as above.
fn report_async(dir: &Path, names: &[String]) -> R<()> {
    let load = |f: &str| {
        std::fs::read_to_string(dir.join(f)).ok().map(|t| {
            let mut p = parse_rows(&t);
            let last = p.evs.iter().map(|v| v.pass).max().unwrap_or(1);
            p.evs.retain(|v| v.pass == last);
            p
        })
    };
    let ms = |p: &Parsed, ev: char, class: Class| -> Vec<f64> { p.evs.iter().filter(|v| v.ev == ev && v.class == class).map(|v| v.nanos as f64 / 1e6).collect() };
    let verdict = |over: bool| if over { "OVER" } else { "ok" };
    for now in names.iter().filter(|n| n.ends_with("-now.rows.tsv")) {
        let base = now.trim_end_matches("-now.rows.tsv");
        let Some(a) = load(now) else { continue };
        let off = load(&format!("{base}-off.rows.tsv"));
        println!("== {base} (the job taken, run and applied right after each call)");
        for class in [Class::Mid, Class::Done, Class::Other] {
            let (mut k, mut j, mut u) = (ms(&a, 'k', class), ms(&a, 'j', class), ms(&a, 'u', class));
            let (n, k50, k95) = (k.len(), pct(&mut k, 0.5), pct(&mut k, 0.95));
            match off.as_ref().map(|o| ms(o, 'k', class)) {
                Some(mut o) => {
                    let (o50, o95) = (pct(&mut o, 0.5), pct(&mut o, 0.95));
                    println!(
                        "class {:<5} keys {n:>5}  Engine::key p50 {k50:.3} p95 {k95:.3} ms  off p50 {o50:.3} p95 {o95:.3} ms  diff p50 {:.3} ({}) p95 {:.3} ({})",
                        class.name(),
                        k50 - o50,
                        verdict(k50 - o50 > 0.10),
                        k95 - o95,
                        verdict(k95 - o95 > 0.30)
                    )
                }
                None => println!("class {:<5} keys {n:>5}  Engine::key p50 {k50:.3} p95 {k95:.3} ms  (no off run beside it)", class.name()),
            }
            let (j50, j95, u50, u95) = (pct(&mut j, 0.5), pct(&mut j, 0.95), pct(&mut u, 0.5), pct(&mut u, 0.95));
            println!("  jobs {:>5}  PredJob::run p50 {j50:.3} p95 {j95:.3} ms  apply_pred_job p50 {u50:.3} p95 {u95:.3} ({}) ms", j.len(), verdict(u95 > 0.30));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("report") => args.get(1).map_or(Err("report needs the folder".to_string()), |d| report(Path::new(d))),
        Some("compare-drop") => match (args.get(1), args.get(2)) {
            (Some(d), Some(stem)) => compare_drop_cmd(Path::new(d), stem),
            _ => Err("compare-drop needs the folder and arm<N>-<profile>".to_string()),
        },
        _ => Err("usage: pred_probe run --arm N --profile chat|formal --pred on|off [--pred-async none|now|drop] --out DIR | pred_probe report DIR | pred_probe compare-drop DIR arm<N>-<profile>".into()),
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
