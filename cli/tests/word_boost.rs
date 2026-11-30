//! The word boost in the two CLIs (docs/spec/decoder.md §4.8, docs/spec/evaluation.md): `data/lexicon/word-boost.tsv` is read by default and marked
//! `+wb:<sha8>` right after the reading marks; `--no-word-boost` leaves the term and the mark out; `--word-boost V` replaces `WORD_BOOST` and the mark
//! becomes `+wb:<sha8>:bV` off the default; `--no-names` leaves the table's `school-list` rows out and keeps its `base` rows. On the school check
//! set (eval/dev/names/schools.txt), the n-gram alone.
use core::lm::WORD_BOOST;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}
const ROWS: &str = "eval/dev/names/schools.txt";
const EVAL: &str = env!("CARGO_BIN_EXE_shanjie-eval");
const REPLAY: &str = env!("CARGO_BIN_EXE_shanjie-replay");

fn run(bin: &str, args: &[&str]) -> Output {
    assert!(root().join("data/lm/bigram.sjlm").exists(), "data/lm/ is needed: see tests/golden.rs and data/*.sha256");
    Command::new(bin).args(args).current_dir(root()).output().unwrap()
}
/// The summary line of a run that must succeed: (tag, the rest of the line).
fn line(bin: &str, args: &[&str]) -> (String, String) {
    let o = run(bin, args);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8(o.stdout).unwrap();
    let mut it = out.trim_end().splitn(3, "  ");
    let (_, tag, rest) = (it.next().unwrap(), it.next().unwrap().to_string(), it.next().unwrap().to_string());
    (tag, rest)
}
fn top1(rest: &str) -> usize {
    rest.split("'top1': ").nth(1).unwrap().split(',').next().unwrap().parse().unwrap()
}
fn sha8() -> String {
    core::eval::sha256_hex(&std::fs::read(root().join("data/lexicon/word-boost.tsv")).unwrap())[..8].to_string()
}
fn eval(extra: &[&str]) -> (String, String) {
    let mut args = vec!["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--rows", ROWS];
    args.extend(extra);
    line(EVAL, &args)
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn eval_marks_the_table_and_the_two_options_switch_and_change_it() {
    let wb = format!("+wb:{}", sha8());
    let (tag, rest) = eval(&[]);
    let (tag_off, rest_off) = eval(&["--no-word-boost"]);
    assert!(!tag_off.contains("+wb"), "{tag_off}");
    assert!(tag_off.ends_with("+rm+rn+t3c"), "premise: the reading marks, then the sandhi mark: {tag_off}");
    assert_eq!(tag, tag_off.replace("+rm+rn+t3c", &format!("+rm+rn{wb}+t3c")), "the mark follows the reading marks");
    if WORD_BOOST == 0.0 {
        assert_eq!(rest, rest_off, "at value 0 the table changes no pick");
    } else {
        let v = WORD_BOOST.to_string();
        assert_eq!(eval(&["--word-boost", &v]), (tag.clone(), rest.clone()), "the default value given: the line without the option");
    }
    // Another value: the mark says so, and the picks move (the n-gram alone puts few of these rows first).
    let (tag_v, rest_v) = eval(&["--word-boost", "2"]);
    if WORD_BOOST != 2.0 {
        assert_eq!(tag_v, tag.replace(&wb, &format!("{wb}:b2")));
    }
    assert!(top1(&rest_v) > top1(&rest_off) + 5, "{rest_off} -> {rest_v}");
    let (tag_q, _) = eval(&["--word-boost", "0.25"]);
    if WORD_BOOST != 0.25 {
        assert!(tag_q.contains(&format!("{wb}:b0.25+t3c")), "{tag_q}");
    }
    assert_ne!(tag_q, tag_v, "two grid values, two tags");
    // Without the reading term the mark still stands where the reading marks would end.
    let (tag_nr, _) = eval(&["--no-reading-decode"]);
    assert!(tag_nr.ends_with(&format!("{wb}+t3c")) && !tag_nr.contains("+rd"), "{tag_nr}");
}

#[test]
fn eval_refuses_bad_option_values_and_the_two_options_together() {
    for args in [&["--word-boost", "0"][..], &["--word-boost", "-1"], &["--word-boost", "x"], &["--word-boost", "inf"], &["--word-boost", "1", "--no-word-boost"], &["--word-boost"]] {
        let mut all = vec!["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--rows", ROWS];
        all.extend(args);
        let o = run(EVAL, &all);
        assert!(!o.status.success() && o.stdout.is_empty(), "{args:?}");
    }
}

/// With the names layer (the default) a `school-list` row acts like a `base` row. `--no-names`: the run does not fail on the `school-list` rows
/// (they are left out), the `base` rows still act, and the school-list word (which the lexicon then lacks as an entry) is not boosted.
#[test]
fn eval_school_list_rows_act_with_the_names_layer_and_are_left_out_without_it() {
    let d = Dir(std::env::temp_dir().join(format!("shanjie-cli-word-boost-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&d.0);
    std::fs::create_dir_all(&d.0).unwrap();
    let picks_of = |names: bool, extra: &[&str], name: &str| {
        let f = d.0.join(name);
        let mut args = vec!["--picks", f.to_str().unwrap()];
        if !names {
            args.push("--no-names");
        }
        args.extend(extra);
        let (tag, rest) = eval(&args);
        let firsts: Vec<String> = std::fs::read_to_string(&f).unwrap().lines().map(|l| l.split('\t').nth(2).unwrap().to_string()).collect();
        (tag, top1(&rest), firsts)
    };
    let rows = std::fs::read_to_string(root().join(ROWS)).unwrap();
    let at = |w: &str| rows.lines().position(|l| l.split('|').nth(1) == Some(w)).unwrap_or_else(|| panic!("{w} is a row of the check set"));
    let (_, _, with_on) = picks_of(true, &["--word-boost", "2"], "names-on.tsv");
    let (_, _, with_off) = picks_of(true, &["--no-word-boost"], "names-off.tsv");
    assert_eq!((with_off[at("藝大")].as_str() == "藝大", with_on[at("藝大")].as_str()), (false, "藝大"), "a school-list row, the names layer loaded");
    assert_eq!((with_off[at("屏大")].as_str() == "屏大", with_on[at("屏大")].as_str()), (false, "屏大"), "a base row, the names layer loaded");
    let picks = |extra: &[&str], name: &str| picks_of(false, extra, name);
    let (tag, n_on, on) = picks(&["--word-boost", "2"], "on.tsv");
    let (tag_off, n_off, off) = picks(&["--no-word-boost"], "off.tsv");
    assert!(tag.contains("-nonames") && tag.contains("+wb:") && !tag_off.contains("+wb:"), "{tag} {tag_off}");
    assert!(n_on > n_off + 5, "the base rows act without the names layer: {n_off} -> {n_on}");
    assert_eq!((off[at("屏大")].as_str() == "屏大", on[at("屏大")].as_str()), (false, "屏大"), "a base row");
    assert_eq!(on[at("藝大")], off[at("藝大")], "the school-list row is left out with the layer");
}

/// The replay builds the real engine, which reads the table itself: the same mark at the same place, the same two options.
#[test]
fn replay_marks_the_table_and_takes_the_two_options() {
    let wb = format!("+wb:{}", sha8());
    let replay = |extra: &[&str]| {
        let mut args = vec!["--rows", ROWS, "--profile", "chat", "--no-tinylm"];
        args.extend(extra);
        line(REPLAY, &args)
    };
    let (tag, rest) = replay(&[]);
    let (tag_off, rest_off) = replay(&["--no-word-boost"]);
    assert!(!tag_off.contains("+wb") && tag_off.ends_with("+rm+rn+t3c"), "{tag_off}");
    assert_eq!(tag, tag_off.replace("+rm+rn+t3c", &format!("+rm+rn{wb}+t3c")));
    if WORD_BOOST == 0.0 {
        assert_eq!(rest, rest_off);
    }
    let (tag_v, rest_v) = replay(&["--word-boost", "2"]);
    if WORD_BOOST != 2.0 {
        assert_eq!(tag_v, tag.replace(&wb, &format!("{wb}:b2")));
    }
    assert!(top1(&rest_v) > top1(&rest_off) + 5, "{rest_off} -> {rest_v}");
    for args in [&["--word-boost", "0"][..], &["--word-boost", "1", "--no-word-boost"]] {
        let mut all = vec!["--rows", ROWS, "--profile", "chat", "--no-tinylm"];
        all.extend(args);
        let o = run(REPLAY, &all);
        assert!(!o.status.success() && o.stdout.is_empty(), "{args:?}");
    }
}
