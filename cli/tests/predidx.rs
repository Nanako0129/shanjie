//! docs/spec/prediction-index-binary.md §5–§7: `shanjie-eval predidx build` builds the same file twice; `--pred-row-dump` with
//! `--lexicon-bin --predidx-bin` writes the same rows as without them and says `predidx: source=mmap` on stderr where the run without says
//! `source=text`; every refusal (another lexicon's file, a damaged file, no `--lexicon-bin`, the decode route, `--predict`, a folder without
//! `lexicon-core.sjlx`) ends with a nonzero status that is not a panic's and names its reason.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("shanjie-cli-predidx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn eval(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shanjie-eval")).args(args).output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn lm() -> PathBuf {
    root().join("data/lm/bigram.sjlm")
}

/// A lexicon folder in `d`: links to data/lexicon's files (`overlay-add.tsv` copied, with `extra` appended) and its `lexicon-core.sjlx`.
#[cfg(unix)]
fn folder(d: &Path, name: &str, extra: &str) -> PathBuf {
    let (src, dir) = (root().join("data/lexicon"), d.join(name));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(&src).unwrap() {
        let e = e.unwrap();
        if e.file_name() == "overlay-add.tsv" {
            std::fs::write(dir.join(e.file_name()), std::fs::read_to_string(e.path()).unwrap() + extra).unwrap();
        } else {
            std::os::unix::fs::symlink(e.path(), dir.join(e.file_name())).unwrap();
        }
    }
    let o = eval(&["lexbin", "build", "--lexicon", s(&dir), "--out", s(&dir.join("lexicon-core.sjlx"))]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    dir
}

fn build(dir: &Path, out: &Path) -> Output {
    eval(&["predidx", "build", "--lexicon", s(dir), "--lm", s(&lm()), "--out", s(out)])
}

/// The first rows of the typing test, as a rows file.
fn rows(d: &Path) -> PathBuf {
    let all = std::fs::read_to_string(root().join("eval/dev/user-typing.txt")).unwrap();
    let f = d.join("rows.txt");
    std::fs::write(&f, all.lines().take(12).map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    f
}

/// Nonzero, not a panic (status 101, `panicked` on stderr), and the reason on stderr.
fn refused(what: &str, o: &Output, needle: &str) {
    let err = text(&o.stderr);
    assert!(!o.status.success() && o.status.code() != Some(101) && !err.contains("panicked"), "{what}: status {:?}: {err}", o.status.code());
    assert!(err.contains(needle), "{what}: stderr names {needle:?}: {err}");
}

#[cfg(unix)]
#[test]
fn the_mapped_index_changes_no_prediction_row_and_the_build_is_reproducible() {
    let d = scratch("same");
    let dir = folder(&d, "lexicon", "");
    let (a, b) = (dir.join("predidx-core.sjpi"), d.join("b.sjpi"));
    for f in [&a, &b] {
        let o = build(&dir, f);
        assert!(o.status.success() && text(&o.stderr).contains("predidx: wrote "), "{}", text(&o.stderr));
    }
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap(), "two builds, the same bytes");
    let (rows, bin, lm) = (rows(&d), dir.join("lexicon-core.sjlx"), lm());
    let mut outs = Vec::new();
    for source in ["text", "mmap"] {
        let out = d.join(format!("dump-{source}"));
        let mut args = vec!["--pred-row-dump", s(&out), "--rows", s(&rows), "--lm", s(&lm)];
        if source == "mmap" {
            args.extend(["--lexicon-bin", s(&bin), "--predidx-bin", s(&a)]);
        }
        let o = eval(&args);
        assert!(o.status.success(), "{source}: {}", text(&o.stderr));
        for line in [format!("lexicon: source={source}"), format!("predidx: source={source}")] {
            assert!(text(&o.stderr).lines().any(|l| l == line), "stderr says {line}: {}", text(&o.stderr));
        }
        outs.push(std::fs::read(&out).unwrap());
    }
    assert!(outs[0].len() > 1000 && outs[0] == outs[1], "the prediction rows are the same with --lexicon-bin --predidx-bin");
    // The mapped lexicon alone: the index is built, the rows the same again.
    let out = d.join("dump-lexicon-only");
    let o = eval(&["--pred-row-dump", s(&out), "--rows", s(&rows), "--lm", s(&lm), "--lexicon-bin", s(&bin)]);
    assert!(o.status.success() && text(&o.stderr).lines().any(|l| l == "predidx: source=text"), "{}", text(&o.stderr));
    assert!(std::fs::read(&out).unwrap() == outs[0]);
    // The replay reads the same two files.
    let o = Command::new(env!("CARGO_BIN_EXE_shanjie-replay")).args(["--rows", s(&rows), "--no-tinylm", "--no-colloquial", "--pred", "--lexicon-bin", s(&bin), "--predidx-bin", s(&a)]).output().unwrap();
    assert!(o.status.success() && text(&o.stderr).lines().any(|l| l == "predidx: source=mmap"), "replay: {}", text(&o.stderr));
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn every_refusal_names_its_reason_and_none_is_a_panic() {
    let d = scratch("refused");
    let dir = folder(&d, "lexicon", "");
    let (good, bin, rows, out) = (d.join("good.sjpi"), dir.join("lexicon-core.sjlx"), rows(&d), d.join("dump"));
    assert!(build(&dir, &good).status.success());
    let dump = |extra: &[&str]| eval(&[&["--pred-row-dump", s(&out), "--rows", s(&rows), "--lm", s(&lm())][..], extra].concat());
    // Another lexicon's file (one more overlay row): the binding.
    let other = folder(&d, "other", "ㄘㄜˋ-ㄕˋ\t測柿\t-9\tmanual\n");
    let bound = d.join("other.sjpi");
    let o = build(&other, &bound);
    assert!(o.status.success(), "{}", text(&o.stderr));
    refused("another lexicon's index", &dump(&["--lexicon-bin", s(&bin), "--predidx-bin", s(&bound)]), "bad predidx-core.sjpi (LexHash)");
    // A damaged file, in both tools.
    let bad = d.join("bad.sjpi");
    let mut b = std::fs::read(&good).unwrap();
    let last = b.len() - 1;
    b[last] ^= 1;
    std::fs::write(&bad, &b).unwrap();
    refused("a damaged file", &dump(&["--lexicon-bin", s(&bin), "--predidx-bin", s(&bad)]), "bad predidx-core.sjpi (Hash)");
    let o = Command::new(env!("CARGO_BIN_EXE_shanjie-replay")).args(["--rows", s(&rows), "--no-tinylm", "--no-colloquial", "--lexicon-bin", s(&bin), "--predidx-bin", s(&bad)]).output().unwrap();
    refused("a damaged file, the replay", &o, "bad predidx-core.sjpi (Hash)");
    std::fs::write(&bad, &b[..100]).unwrap();
    refused("a cut file", &dump(&["--lexicon-bin", s(&bin), "--predidx-bin", s(&bad)]), "bad predidx-core.sjpi (Size)");
    // The flag's own rules.
    refused("without --lexicon-bin", &dump(&["--predidx-bin", s(&good)]), "--predidx-bin needs --lexicon-bin");
    let o = Command::new(env!("CARGO_BIN_EXE_shanjie-replay")).args(["--rows", s(&rows), "--no-tinylm", "--predidx-bin", s(&good)]).output().unwrap();
    refused("the replay without --lexicon-bin", &o, "--predidx-bin needs --lexicon-bin");
    refused("a missing file", &dump(&["--lexicon-bin", s(&bin), "--predidx-bin", s(&d.join("missing.sjpi"))]), "--predidx-bin: file not found");
    let o = eval(&["--lm", s(&lm()), "--profile", "formal", "--dev", "302", "--limit", "1", "--lexicon-bin", s(&bin), "--predidx-bin", s(&good)]);
    refused("the decode route", &o, "--predidx-bin is only read by --pred-row-dump");
    let o = eval(&["--predict", s(&rows), "--lm", s(&lm()), "--predidx-bin", s(&good)]);
    refused("--predict", &o, "--predidx-bin is only read by --pred-row-dump");
    // The build: a folder without the lexicon file, a model that is not there, a missing argument.
    let plain = d.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    refused("a folder without lexicon-core.sjlx", &build(&plain, &d.join("x.sjpi")), "no lexicon-core.sjlx in ");
    refused("the lexicon folder of the repository (text only)", &build(&root().join("data/lexicon"), &d.join("x.sjpi")), "no lexicon-core.sjlx in ");
    let o = eval(&["predidx", "build", "--lexicon", s(&dir), "--lm", s(&d.join("missing.sjlm")), "--out", s(&d.join("x.sjpi"))]);
    refused("a missing model", &o, "cannot load ");
    refused("no --out", &eval(&["predidx", "build", "--lexicon", s(&dir), "--lm", s(&lm())]), "usage: shanjie-eval predidx build");
    assert!(!d.join("x.sjpi").exists(), "a refused build writes nothing");
    std::fs::remove_dir_all(&d).unwrap();
}
