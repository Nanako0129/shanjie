//! docs/spec/prediction.md §12 (contract pred-latency-2 §3 items 2 to 4): the prediction row planned on the key path and computed elsewhere
//! (`Engine::set_pred_async`). Every test feeds the same calls to two engines, one synchronous and one with the option on, and compares what they
//! answer: the fields of every output, and the row wherever the async engine does not still owe it. The jobs are handled three ways: `Now` (taken, run and
//! applied right after each call, the way `shanjie-replay --pred-async-now` does), `Drop` (taken and never applied: only the catch-ups remain) and `Raw` (left
//! in the engine, for the tests that take them by hand). Real lexicon and n-gram model (data/lm), the toy small model of eval/golden/tinylm-tiny/ for the
//! rerank; fails loudly without them, never skips.
use core::engine::*;
use core::eval::{parse_rows, usable};
use core::lm::{CappedLexicon, Lm, Profile};
use core::Lexicon;
use core::Syls;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

#[path = "common/toy.rs"]
mod toy;
use toy::*;

const DAY: i64 = 20_000;

fn k(kind: KeyKind) -> Key {
    Key::new(kind)
}
fn cmd_bs() -> Key {
    Key { kind: KeyKind::Backspace, ch: '\0', modifiers: MOD_COMMAND }
}
fn digit(n: usize) -> Key {
    Key::ch(char::from_digit(n as u32, 10).unwrap(), 0)
}
fn pend_keys(chars: &str) -> Vec<Key> {
    chars.chars().map(|c| Key::ch(Layout::Standard.key_of_symbol(c).expect("symbol has a key"), 0)).collect()
}

fn engine(async_on: bool) -> Engine {
    let s = shared();
    let mut e = Engine::with_lexicon(s.lex.clone(), Layout::Standard);
    e.set_lm(s.lm.clone(), s.capped.clone());
    e.set_today(Some(DAY));
    e.set_pred_async(async_on);
    e
}

/// With the toy small model, the rerank on (it is off by default).
fn rerank_engine(model: &Path, async_on: bool) -> Engine {
    let mut e = engine(async_on);
    e.load_tinylm(model).unwrap();
    e.set_rerank(true).unwrap();
    e
}
/// Lets the toy model's LLs decide, so that picks other than the first happen (core/tests/engine_rerank.rs).
fn rerank_model() -> TempFile {
    sjtl_for(100.0, f64::INFINITY, Some(&lm_path()))
}

/// The 302 rows of `--set dev --limit 302` as (sentence, reading), as engine_rerank.rs reads them.
fn dev302() -> Vec<(String, Syls)> {
    let lex = &shared().lex;
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("eval/dev"))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    files.sort();
    let mut rows = Vec::new();
    for f in files {
        rows.extend(parse_rows(&std::fs::read_to_string(f).unwrap()).unwrap());
    }
    let mut rows = usable(lex, rows);
    rows.truncate(302);
    assert!(rows.len() == 302, "dev set has 302 usable rows");
    rows.into_iter()
        .map(|r| {
            let syls = r.reading.clone().unwrap_or_else(|| lex.to_syllables(&r.sent).expect("usable row"));
            (r.sent, syls)
        })
        .collect()
}

// ---------- the pair ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Timing {
    Now,
    Drop,
    Raw,
}

/// handled, commit, preedit, cursor, English run start and length: what no row decides.
type Fields = (bool, String, String, u32, u32, u32);
fn fields(o: &Output) -> Fields {
    (o.handled, o.commit.clone(), o.preedit.clone(), o.cursor_utf16, o.english_run_utf16_start, o.english_run_utf16_len)
}
/// candidates, selected, columns, first, total, vertical: the row (or the window) an output shows.
type RowFields = (Vec<String>, Option<usize>, u32, u32, u32, u32);
fn row_of(o: &Output) -> RowFields {
    (o.candidates.clone(), o.selected, o.columns, o.first, o.total, o.vertical)
}

/// A synchronous engine and one with `set_pred_async`, fed the same calls.
struct Pair {
    s: Engine,
    a: Engine,
    timing: Timing,
    /// Outputs whose row was compared (the async engine did not owe it) and outputs that came with an owed, empty row.
    compared: usize,
    owed: usize,
}

impl Pair {
    fn new(timing: Timing) -> Pair {
        Pair { s: engine(false), a: engine(true), timing, compared: 0, owed: 0 }
    }

    /// The async engine's output once the timing has handled its job: `Now` takes, runs and applies it and the row it brings goes into the output as
    /// `Engine::key` puts a row there; `Drop` takes it and never applies it; `Raw` leaves it.
    fn settle(&mut self, o: Output) -> Output {
        match self.timing {
            Timing::Raw => o,
            Timing::Drop => {
                drop(self.a.take_pred_job());
                o
            }
            Timing::Now => settle_now(&mut self.a, o),
        }
    }

    /// The two answers agree: every field, and the row too unless the async engine still owes it, when its output has none.
    fn same(&mut self, what: &str, so: &Output, ao: &Output) {
        assert!(fields(so) == fields(ao), "{what}: handled, commit, preedit or cursor differ");
        if self.a.pred_pending() {
            assert!(ao.candidates.is_empty() && ao.selected.is_none() && ao.total == 0 && ao.vertical == 0, "{what}: an owed row is an empty row in the output");
            self.owed += 1;
        } else {
            assert!(row_of(so) == row_of(ao), "{what}: the row (or the window) differs from the synchronous mode's");
            self.compared += 1;
        }
    }

    fn key(&mut self, what: &str, key: Key) -> (Output, Output) {
        let so = self.s.key(key).unwrap();
        let ao = self.a.key(key).unwrap();
        let ao = self.settle(ao);
        self.same(what, &so, &ao);
        (so, ao)
    }
    fn keys(&mut self, what: &str, keys: Vec<Key>) {
        for key in keys {
            self.key(what, key);
        }
    }
    fn syls(&mut self, syls: &[&str]) {
        for s in syls {
            self.keys("typing", keys_of(Layout::Standard, s));
        }
    }
    fn pending(&mut self, chars: &str) {
        self.keys("typing", pend_keys(chars));
    }
    fn pick(&mut self, what: &str, index: usize) -> Option<Output> {
        let so = self.s.pick(index).unwrap();
        let ao = self.a.pick(index).unwrap();
        let ao = ao.map(|o| self.settle(o));
        match (&so, &ao) {
            (Some(so), Some(ao)) => self.same(what, so, ao),
            (None, None) => {}
            _ => panic!("{what}: one engine picked and the other did not"),
        }
        so
    }
    /// A call on the engines that is not a key (a setting); the outputs it has are compared.
    fn call(&mut self, what: &str, f: impl Fn(&mut Engine) -> Option<Output>) -> Option<Output> {
        let so = f(&mut self.s);
        let ao = f(&mut self.a);
        let ao = ao.map(|o| self.settle(o));
        if let (Some(so), Some(ao)) = (&so, &ao) {
            self.same(what, so, ao);
        }
        so
    }
    fn left(&mut self, text: &str) {
        self.call("set_left_context", |e| {
            e.set_left_context(text);
            None
        });
    }
}

/// Takes the engine's row job, runs and applies it; the row it brings goes into `o` as `Engine::key` puts a row into its output.
fn settle_now(e: &mut Engine, mut o: Output) -> Output {
    if let Some(job) = e.take_pred_job() {
        if let Some(done) = e.apply_pred_job(job.run()).unwrap() {
            (o.candidates, o.selected, o.total, o.vertical) = (done.candidates, done.selected, done.total, done.vertical);
        }
    }
    o
}

/// Left text 我想, ㄋㄧˇ ㄏㄠˇ typed: two syllables, the cursor at the end, a passive row (core/tests/engine_predict.rs `the_row_is_cleared_by_other_state_changes`).
fn done_state(p: &mut Pair) {
    p.left("我想");
    p.syls(&["ㄋㄧˇ", "ㄏㄠˇ"]);
}
/// Left text 我想, ㄋㄧˇ typed and ㄏ pending (`with_row` of core/tests/engine_predict.rs).
fn pending_state(p: &mut Pair) {
    p.left("我想");
    p.syls(&["ㄋㄧˇ"]);
    p.pending("ㄏ");
}
/// Left text 我想喝一杯 and ㄋ pending: the row has 奶茶 and more (core/tests/engine_predict.rs state A).
fn milk_state(p: &mut Pair) {
    p.left("我想喝一杯");
    p.pending("ㄋ");
}

// ---------- 1. the same as the synchronous mode when the job is always in time, and when it never is ----------

type Script = (&'static str, fn(&mut Pair));
fn sc(name: &'static str, f: fn(&mut Pair)) -> Script {
    (name, f)
}

/// The keys that read the row, one script each (contract §3 item 3): Tab then a digit, Down, Down behind an unfinished syllable, Space, a mouse pick, ⌘⌫ on
/// the entered row, `set_prediction(false)` with the window open, and the keys that give the row back (→ at the end, ↑, a syllable the lexicon lacks, Backspace
/// that deletes nothing, ↑ of key scheme 1). Each runs under `Now` and under `Drop`.
fn scripts() -> Vec<Script> {
    vec![
        sc("Tab, then a digit picks", |p| {
            milk_state(p);
            p.key("Tab", k(KeyKind::Tab));
            p.key("digit 1", digit(1));
            p.key("Enter", k(KeyKind::Enter));
        }),
        sc("Down opens the window with the row first", |p| {
            done_state(p);
            p.key("Down", k(KeyKind::Down));
            p.key("Enter", k(KeyKind::Enter));
        }),
        sc("Down behind an unfinished syllable lists the row only", |p| {
            pending_state(p);
            p.key("Down", k(KeyKind::Down));
            p.key("Enter", k(KeyKind::Enter));
        }),
        sc("Space opens the window", |p| {
            done_state(p);
            p.key("Space", k(KeyKind::Space));
            p.key("Space (next page)", k(KeyKind::Space));
            p.key("Esc", k(KeyKind::Esc));
        }),
        sc("a mouse pick on the passive row", |p| {
            milk_state(p);
            assert!(p.pick("pick 0", 0).is_some(), "the row has an item to pick");
            p.key("Enter", k(KeyKind::Enter));
        }),
        sc("⌘⌫ on the entered row forgets the item", |p| {
            milk_state(p);
            p.key("Tab", k(KeyKind::Tab));
            p.key("⌘⌫", cmd_bs());
            p.key("Esc", k(KeyKind::Esc));
        }),
        sc("set_prediction(false) closes the window that carries the row", |p| {
            done_state(p);
            p.key("Down", k(KeyKind::Down));
            p.call("set_prediction(false)", |e| Some(e.set_prediction(false).unwrap()));
            p.call("set_prediction(true)", |e| Some(e.set_prediction(true).unwrap()));
            p.key("Tab", k(KeyKind::Tab));
        }),
        sc("keys that do nothing give the row back", |p| {
            done_state(p);
            p.key("→ at the end", k(KeyKind::Right));
            p.key("End at the end", k(KeyKind::End));
            p.key("↑", k(KeyKind::Up));
            p.key("Tab", k(KeyKind::Tab));
            p.key("Esc", k(KeyKind::Esc));
            pending_state(p);
            p.key("→ behind an unfinished syllable", k(KeyKind::Right));
            p.key("Tab", k(KeyKind::Tab));
        }),
        sc("a syllable the lexicon lacks gives the row back", |p| {
            milk_state(p);
            // ㄋ then the tone key 3 is ㄋˇ, which is no syllable: rule 10 returns early and the row stays.
            p.key("ˇ", Key::ch('3', 0));
            p.key("Tab", k(KeyKind::Tab));
        }),
        sc("Backspace that deletes nothing", |p| {
            done_state(p);
            p.key("Home", k(KeyKind::Home));
            p.key("Backspace at the start", k(KeyKind::Backspace));
            p.key("Down", k(KeyKind::Down));
        }),
        sc("key scheme 1: Up swaps the character before the cursor", |p| {
            p.call("set_key_scheme(1)", |e| e.set_key_scheme(1).unwrap());
            done_state(p);
            for what in ["Up", "Up", "Up", "Up"] {
                p.key(what, k(KeyKind::Up));
            }
            p.key("Tab", k(KeyKind::Tab));
        }),
    ]
}

#[test]
fn a_job_applied_at_once_gives_the_synchronous_modes_outputs() {
    for (name, script) in scripts() {
        let mut p = Pair::new(Timing::Now);
        script(&mut p);
        assert!(p.compared > 0 && p.owed == 0, "{name}: every row is compared, none is owed under Now ({} compared, {} owed)", p.compared, p.owed);
    }
}

#[test]
fn a_job_never_applied_still_gives_the_synchronous_modes_outputs_for_every_key_that_reads_the_row() {
    for (name, script) in scripts() {
        let mut p = Pair::new(Timing::Drop);
        script(&mut p);
        assert!(p.owed > 0, "{name}: typing leaves the row owed");
        assert!(p.compared > 0, "{name}: some outputs still carry a row to compare");
        assert!(p.a.pred_catch_ups() > 0, "{name}: a key that reads the row computed it itself");
    }
}

/// The default is the synchronous mode: the row comes with the key, there is never a job and nothing is owed.
#[test]
fn off_is_the_default_and_leaves_no_job() {
    let s = shared();
    let mut e = Engine::with_lexicon(s.lex.clone(), Layout::Standard);
    e.set_lm(s.lm.clone(), s.capped.clone());
    e.set_left_context("我想");
    let mut last = None;
    for key in ["ㄋㄧˇ", "ㄏㄠˇ"].iter().flat_map(|x| keys_of(Layout::Standard, x)) {
        last = Some(e.key(key).unwrap());
        assert!(e.take_pred_job().is_none() && !e.pred_pending(), "no job, nothing owed");
    }
    assert!(!last.unwrap().candidates.is_empty(), "premise: two syllables show a row");
    assert_eq!(e.pred_catch_ups(), 0);
}

/// With the option on the key's output has no row and the job is taken once; applied, it brings the row the synchronous engine shows.
#[test]
fn the_output_has_no_row_until_the_job_is_applied() {
    let (mut s, mut a) = (engine(false), engine(true));
    for e in [&mut s, &mut a] {
        e.set_left_context("我想");
    }
    let keys: Vec<Key> = ["ㄋㄧˇ", "ㄏㄠˇ"].iter().flat_map(|x| keys_of(Layout::Standard, x)).collect();
    let (mut so, mut ao) = (None, None);
    for &key in &keys {
        so = Some(s.key(key).unwrap());
        ao = Some(a.key(key).unwrap());
    }
    let (so, ao) = (so.unwrap(), ao.unwrap());
    assert!(!so.candidates.is_empty(), "premise: the synchronous engine shows a row");
    assert!(ao.candidates.is_empty() && ao.total == 0 && a.pred_pending(), "the async output has none, and the row is owed");
    assert!(fields(&so) == fields(&ao));
    let job = a.take_pred_job().expect("a job");
    assert!(a.take_pred_job().is_none(), "taken once");
    let done = a.apply_pred_job(job.run()).unwrap().expect("applied");
    assert!(row_of(&done) == row_of(&so) && !a.pred_pending());
}

/// A pick the synchronous engine would refuse (outside the row) that found the row owed computes it, so the answer is the new output, not "nothing":
/// the output the click came from is out of date. A second click outside the row, which nobody changed, is refused as ever.
#[test]
fn a_pick_outside_the_row_that_had_to_compute_it_answers_with_the_row() {
    let mut a = engine(true);
    a.set_left_context("我想喝一杯");
    for key in pend_keys("ㄋ") {
        a.key(key).unwrap();
    }
    assert!(a.pred_pending());
    let o = a.pick(99).unwrap().expect("the catch-up made the row: the output the click came from is out of date");
    assert!(!o.candidates.is_empty() && !a.pred_pending());
    assert!(a.pick(99).unwrap().is_none(), "a click outside a row nobody changed: nothing");
}

// ---------- 2. an old job against everything that can happen to the row ----------

type Act = fn(&mut Engine) -> Option<Output>;
type Entry = (&'static str, fn(&mut Pair), Act);
fn en(name: &'static str, state: fn(&mut Pair), act: Act) -> Entry {
    (name, state, act)
}

/// An entry point called on both engines with the row owed and its job taken and run beforehand: whether the old result is stale after it, and that the
/// next key that reads the row (`follow`) answers as the synchronous mode does.
fn run_entry(name: &str, bumps: bool, state: fn(&mut Pair), act: Act, follow: KeyKind) {
    let mut p = Pair::new(Timing::Raw);
    state(&mut p);
    assert!(p.a.pred_pending(), "{name}: premise: the row is owed");
    let result = p.a.take_pred_job().expect("a job").run();
    let (so, ao) = (act(&mut p.s), act(&mut p.a));
    if let (Some(so), Some(ao)) = (&so, &ao) {
        p.same(name, so, ao);
    }
    let applied = p.a.apply_pred_job(result).unwrap();
    if bumps {
        assert!(applied.is_none(), "{name}: the old result is stale");
    } else {
        let done = applied.unwrap_or_else(|| panic!("{name}: the old result is still good"));
        if let Some(so) = &so {
            assert!(row_of(&done) == row_of(so), "{name}: the applied row is the row of the synchronous engine");
        }
    }
    p.key(name, k(follow));
}

/// The entry points of docs/spec/prediction.md §12.3 that renew the generation, in the three classes: the ones that clear the row, the ones that plan it
/// again, the ones that compute an owed row first and keep it. Each is in a state where it really acts (a setting that would change nothing is no entry point).
fn bumping() -> Vec<Entry> {
    vec![
        // clear
        en("1o inserts a full-width mark", done_state, |e| Some(e.key(Key::ch('a', MOD_OPTION)).unwrap())),
        en(
            "Ctrl+, in key scheme 1",
            |p| {
                p.call("set_key_scheme(1)", |e| e.set_key_scheme(1).unwrap());
                done_state(p);
            },
            |e| Some(e.key(Key::ch(',', MOD_CONTROL)).unwrap()),
        ),
        en("the ASCII state, then a character", done_state, |e| {
            e.set_ascii(true).unwrap();
            Some(e.key(Key::ch('a', 0)).unwrap())
        }),
        en("set_prediction(true)", done_state, |e| Some(e.set_prediction(true).unwrap())),
        en("set_profile", done_state, |e| Some(e.set_profile(Profile::Formal).unwrap())),
        en("set_demote", done_state, |e| Some(e.set_demote(true).unwrap())),
        en("set_rerank", done_state, |e| Some(e.set_rerank(true).unwrap())),
        en("set_fuzzy", done_state, |e| Some(e.set_fuzzy(0).unwrap())),
        en("set_tone3", done_state, |e| Some(e.set_tone3(true).unwrap())),
        en("set_candidate_length_cap", done_state, |e| Some(e.set_candidate_length_cap(true).unwrap())),
        en("set_english_next", done_state, |e| {
            e.set_english_next(None);
            None
        }),
        en("Esc", done_state, |e| Some(e.key(k(KeyKind::Esc)).unwrap())),
        // plan again
        en("← moves the cursor", done_state, |e| Some(e.key(k(KeyKind::Left)).unwrap())),
        en("Backspace deletes a syllable", done_state, |e| Some(e.key(k(KeyKind::Backspace)).unwrap())),
        en("a new initial", done_state, |e| Some(e.key(Key::ch('s', 0)).unwrap())),
        // compute the owed row first, keep it
        en("set_left_context", done_state, |e| {
            e.set_left_context("你好");
            None
        }),
        en("learning_clear", done_state, |e| {
            let _ = e.learning_clear(); // no store: an error, but the learner is emptied
            None
        }),
        en("set_today", done_state, |e| {
            e.set_today(Some(DAY + 1));
            None
        }),
        en("set_scan_gate", done_state, |e| {
            e.set_scan_gate(false);
            None
        }),
        en("set_abbreviation(false)", done_state, |e| Some(e.set_abbreviation(false).unwrap())),
        en("set_abbreviation(true)", done_state, |e| Some(e.set_abbreviation(true).unwrap())),
        en("set_english(true) with nothing to flush", done_state, |e| Some(e.set_english(true).unwrap())),
        en("set_english(false)", done_state, |e| Some(e.set_english(false).unwrap())),
        en("set_digit_table", done_state, |e| {
            e.set_digit_table(None);
            None
        }),
        en("set_lm", done_state, |e| {
            let s = shared();
            e.set_lm(s.lm.clone(), s.capped.clone());
            None
        }),
        en("load_lm (an engine without a data folder refuses it, after the catch-up)", done_state, |e| {
            let _ = e.load_lm(Path::new("none.sjlm"));
            None
        }),
        en("load_tinylm (a file that is not there is refused, after the catch-up)", done_state, |e| {
            let _ = e.load_tinylm(Path::new("none.sjtl"));
            None
        }),
    ]
}

/// ⌘C and Page Down pass through before the row is taken, 1o is eaten behind an unfinished syllable, and `set_candidate_vertical` changes only the look: none
/// of them touches what the row reads, so the job in hand is still good.
fn not_bumping() -> Vec<Entry> {
    vec![
        en("⌘C passes through", done_state, |e| Some(e.key(Key::ch('c', MOD_COMMAND)).unwrap())),
        en("Page Down outside a vertical window passes through", done_state, |e| Some(e.key(k(KeyKind::PageDown)).unwrap())),
        en("1o is eaten behind an unfinished syllable", pending_state, |e| Some(e.key(Key::ch('a', MOD_OPTION)).unwrap())),
        en("set_candidate_vertical", done_state, |e| Some(e.set_candidate_vertical(true).unwrap())),
    ]
}

#[test]
fn an_old_result_is_stale_after_every_entry_point_that_renews_the_generation() {
    for (name, state, act) in bumping() {
        for follow in [KeyKind::Tab, KeyKind::Down] {
            run_entry(name, true, state, act, follow);
        }
    }
}

#[test]
fn an_old_result_survives_the_entry_points_that_read_nothing_the_row_reads() {
    for (name, state, act) in not_bumping() {
        for follow in [KeyKind::Tab, KeyKind::Down] {
            run_entry(name, false, state, act, follow);
        }
    }
}

/// `set_english` with a digit token behind the cursor and the row owed, then Tab: `digit_pred_v` reads `english`, so the row computed after the setting is
/// another row than the one the synchronous engine kept; the catch-up before the setting is what keeps the two the same.
#[test]
fn english_switched_behind_a_digit_token_then_tab() {
    let table = core::digits::DigitTable::parse(&std::fs::read_to_string(root().join("data/lexicon/digits.tsv")).unwrap()).unwrap();
    let table = std::sync::Arc::new(table);
    for timing in [Timing::Raw, Timing::Drop] {
        let mut p = Pair::new(timing);
        for e in [&mut p.s, &mut p.a] {
            e.set_digit_table(Some(table.clone()));
            e.set_english(true).unwrap();
        }
        p.left("我今年");
        // With English mixing on, the keys 2 0 2 6 open a digit run and Space ends it as tokens (docs/spec/english-mixed.md §7.4).
        p.keys("digits", "2026".chars().map(|c| Key::ch(c, 0)).collect());
        p.key("Space", k(KeyKind::Space));
        p.call("set_english(false)", |e| Some(e.set_english(false).unwrap()));
        p.call("set_english(true)", |e| Some(e.set_english(true).unwrap()));
        p.key("Tab", k(KeyKind::Tab));
        p.key("Down", k(KeyKind::Down));
        p.key("Esc", k(KeyKind::Esc));
    }
}

/// Two jobs applied the wrong way round: only the later plan's takes effect.
#[test]
fn only_the_latest_job_takes_effect() {
    for newest_first in [true, false] {
        let mut p = Pair::new(Timing::Raw);
        p.left("我想");
        p.syls(&["ㄋㄧˇ"]);
        let old = p.a.take_pred_job().expect("a job for ㄋㄧˇ").run();
        p.syls(&["ㄏㄠˇ"]);
        let new = p.a.take_pred_job().expect("a job for ㄋㄧˇ ㄏㄠˇ").run();
        let (first, second) = if newest_first { (new, old) } else { (old, new) };
        let a = p.a.apply_pred_job(first).unwrap();
        let b = p.a.apply_pred_job(second).unwrap();
        // Whichever order, the older job is stale and the newest plan's result is the row the synchronous engine shows.
        let (applied, stale) = if newest_first { (a, b) } else { (b, a) };
        assert!(stale.is_none(), "the older job is stale in either order");
        let so = p.s.set_prediction(true).unwrap();
        assert!(row_of(&applied.expect("the newest job applies")) == row_of(&so));
    }
}

// ---------- 3. the semantic correction and the row ----------

/// One row typed on a synchronous and on an async engine with the toy model, the rerank result applied to both: the answers agree whichever of the two
/// jobs (the rerank's, the row's) is applied first, and when the row's is never applied, the key that reads the row next (Tab) agrees too.
/// `old_row_empty`: the row of the n-gram path is empty, so the apply of the rerank leaves the row empty and plans nothing (the synchronous engine recomputes only
/// a row that is showing). `new_row_shows`: a recompute on the new path (`set_prediction(true)` right after the apply, on both engines) shows a row, so a row
/// that was planned from the new path (what an engine that treated its owed, empty row as "no row" might do) would differ from the synchronous engine's empty one.
fn rerank_case(make: &dyn Fn(bool) -> Engine, syls: &[String], pending: &str, old_row_empty: bool, new_row_shows: bool) {
    let mut s = make(false);
    let mut typed = type_syls(&mut s, syls);
    for key in pend_keys(pending) {
        typed = s.key(key).unwrap();
    }
    if old_row_empty {
        assert!(typed.candidates.is_empty(), "premise: the row of the n-gram path is empty");
    }
    let rjob = s.take_rerank_job().expect("a rerank job");
    let so = s.apply_rerank(rjob.run()).unwrap().expect("the rerank changes the display");
    if old_row_empty {
        // docs/spec/prediction.md §12.5: `apply_rerank` recomputes only a row that is showing, so the synchronous engine's output has no row here whatever the new path would show.
        assert!(so.candidates.is_empty(), "the synchronous engine does not recompute an empty row");
    }
    let sp = s.set_prediction(true).unwrap();
    assert!(!new_row_shows || !sp.candidates.is_empty(), "premise: a recompute on the new path shows a row");
    let tab_s = s.key(k(KeyKind::Tab)).unwrap();
    for order in ["the row first", "the rerank first", "the row never"] {
        let mut a = make(true);
        type_syls(&mut a, syls);
        pend_keys(pending).into_iter().for_each(|key| drop(a.key(key).unwrap()));
        if old_row_empty {
            assert!(a.pred_pending(), "{order}: premise: a job was planned and its row is owed");
        }
        let pred = a.take_pred_job();
        let rjob = a.take_rerank_job().expect("a rerank job");
        let ao = if order == "the row first" {
            if let Some(pj) = pred {
                assert!(a.apply_pred_job(pj.run()).unwrap().is_some(), "{order}: the row is applied while it is owed");
            }
            a.apply_rerank(rjob.run()).unwrap().expect("the rerank changes the display")
        } else {
            let o = a.apply_rerank(rjob.run()).unwrap().expect("the rerank changes the display");
            if let (Some(pj), "the rerank first") = (pred, order) {
                assert!(a.apply_pred_job(pj.run()).unwrap().is_none(), "{order}: the row job of the n-gram path is stale after the apply");
            }
            o
        };
        assert!(fields(&ao) == fields(&so), "{order}: the display after the rerank");
        if old_row_empty {
            assert!(!a.pred_pending() && a.take_pred_job().is_none(), "{order}: the row of the old path was empty: nothing is planned");
        }
        if order == "the row never" {
            drop(a.take_pred_job());
        } else {
            let ao = settle_now(&mut a, ao);
            assert!(row_of(&ao) == row_of(&so), "{order}: the row after the rerank is the synchronous engine's");
        }
        let ap = a.set_prediction(true).unwrap();
        assert!(fields(&ap) == fields(&sp) && row_of(&ap) == row_of(&sp), "{order}: a recompute on the new path");
        let t = a.key(k(KeyKind::Tab)).unwrap();
        assert!(fields(&t) == fields(&tab_s) && row_of(&t) == row_of(&tab_s), "{order}: the next key that reads the row");
    }
}

/// dev302 row 12 (as core/tests/engine_rerank.rs counts it): the toy model changes its display.
#[test]
fn the_rerank_and_the_row_agree_in_every_order() {
    let model = rerank_model();
    let syls = dev302().swap_remove(11).1;
    rerank_case(&|a| rerank_engine(&model, a), &syls, "", false, false);
}

/// The case docs/contracts/pred-latency-2.md §1.5 names: the n-gram path's row is empty and the rerank changes the path. The synchronous engine recomputes
/// after the apply only a row that is showing, so the row stays empty; an async engine that planned a new row because its owed row was not showing would
/// show one, and one that left the owed row alone would keep a job of the old path. dev302 has no syllable boundary where the row is empty and the toy rerank
/// changes the path (searched when this test was written: every row after a syllable has items), so the case is built: rows 12 and 27 (the toy model changes
/// both) typed whole, then the unfinished symbols ㄅ ㄩ, which no reading starts with. The queries are planned (the row is owed) and find nothing, and the
/// keys do not re-decode, so the rerank job of the last syllable still applies. The path after the change gives an empty row too, so the test shows that
/// nothing is planned and the answers agree; it cannot show a row appearing.
#[test]
fn a_rerank_that_changes_a_path_whose_row_was_empty_leaves_the_row_empty_in_every_order() {
    let model = rerank_model();
    for n in [12, 27] {
        let syls = dev302().swap_remove(n - 1).1;
        rerank_case(&|a| rerank_engine(&model, a), &syls, "ㄅㄩ", true, false);
    }
}

/// The tiny world of eval/golden/kn-tiny (its n-gram model, no side file; the toy small model records its hash) with a lexicon written here, so the row can be
/// made empty on the n-gram path and non-empty on the path the rerank takes. Two syllables ㄑㄧˇ ㄔㄨㄤˊ:
///   path A  起床 (one word, ㄑㄧˇ-ㄔㄨㄤˊ), the n-gram's first;   path B  `c`床 (two words), `c` a character the toy model's vocabulary knows.
/// Row of A: the start of 起床 asks for words that begin with ㄑㄧˇ ㄔㄨㄤˊ and finds only 起床, which is what the display shows (the shown filter drops it); the
/// position inside the word asks for ㄔㄨㄤˊ and finds only 床, which is what the display shows there: empty. Row of B: the display is `c`床, so 起床 is
/// no longer "what is shown" and the first start gives it as a prediction: non-empty. `c` is searched among the toy vocabulary until the toy rerank prefers B.
fn tiny_lm() -> Arc<Lm> {
    static L: OnceLock<Arc<Lm>> = OnceLock::new();
    L.get_or_init(|| {
        let dir = root().join("eval/golden/kn-tiny");
        Arc::new(Lm::parse_with_classes(&std::fs::read(dir.join("bigram.sjlm")).unwrap(), &std::fs::read(dir.join("classes.sjc")).unwrap()).unwrap())
    })
    .clone()
}
fn tiny_engine(lexicon: &str, model: &Path, async_on: bool) -> Engine {
    let lex = Arc::new(Lexicon::parse_with(lexicon, None).unwrap());
    let lm = tiny_lm();
    let capped = Arc::new(CappedLexicon::new(lex.clone(), "", &lm, None).unwrap());
    let mut e = Engine::with_lexicon(lex, Layout::Standard);
    e.set_lm(lm, capped);
    e.set_today(Some(DAY));
    e.load_tinylm(model).unwrap();
    e.set_rerank(true).unwrap();
    e.set_pred_async(async_on);
    e
}
fn tiny_lexicon(c: char) -> String {
    format!("ㄑㄧˇ-ㄔㄨㄤˊ 起床 -4.9\nㄑㄧˇ {c} -3.0\nㄔㄨㄤˊ 床 -3.0\n")
}
/// The characters of the toy small model's vocabulary (tools/gen_tinylm_tiny.py): the u32 code points after the 100-byte header.
fn toy_vocab(model: &Path) -> Vec<char> {
    let b = std::fs::read(model).unwrap();
    let v = u32::from_le_bytes(b[32..36].try_into().unwrap()) as usize - 3;
    (0..v).filter_map(|i| char::from_u32(u32::from_le_bytes(b[100 + 4 * i..104 + 4 * i].try_into().unwrap()))).collect()
}

/// docs/contracts/pred-latency-2.md §3 item 4: the n-gram path's row is empty and the rerank's new path has a row. The synchronous engine leaves the row empty after the
/// apply (it recomputes only a showing row) and shows the new path's row at the next recompute; the async engine, whichever job is applied first and with the row's
/// job never applied, gives the same outputs and the same row, and plans nothing after the apply.
#[test]
fn a_rerank_from_a_path_with_no_row_to_a_path_with_a_row_agrees_in_every_order() {
    let model = sjtl_for(100.0, f64::INFINITY, None); // the hash recorded in the toy file is kn-tiny's
    let syls: Vec<String> = ["ㄑㄧˇ", "ㄔㄨㄤˊ"].iter().map(|x| x.to_string()).collect();
    let mut found = None;
    for c in toy_vocab(&model).into_iter().filter(|c| !"起床".contains(*c)) {
        let lexicon = tiny_lexicon(c);
        let mut e = tiny_engine(&lexicon, &model, false);
        let typed = type_syls(&mut e, &syls);
        let Some(job) = e.take_rerank_job() else { continue };
        if typed.preedit == "起床" && typed.candidates.is_empty() && job.run().picks().iter().any(|&p| p != 0) {
            found = Some(lexicon);
            break;
        }
    }
    let lexicon = found.expect("premise: some character c makes the toy rerank take c床 over 起床 (a row-less first path)");
    rerank_case(&|a| tiny_engine(&lexicon, &model, a), &syls, "", true, true);
}
