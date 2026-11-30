//! docs/spec/lexicon-binary.md §5, §7, §8: `shanjie-eval lexbin build` builds the same file twice; `--lexicon-bin` maps it and changes no
//! output (the summary line, `--rowstats` and `--picks` byte for byte, with the shipping flags), says `lexicon: source=mmap` on stderr where the
//! run without it says `source=text`, and is refused with `--no-names` or another neutral delta; a damaged file's reason is named by the replay too.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("shanjie-cli-lexbin-{name}-{}", std::process::id()));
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

fn build(out: &Path) {
    let o = eval(&["lexbin", "build", "--out", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
}

/// The shipping flags of a profile (docs/spec/evaluation.md §7.3) on the first rows of dev302.
fn shipping(profile: &str) -> Vec<String> {
    let r = root();
    let mut a: Vec<String> = ["--lm", r.join("data/lm/bigram.sjlm").to_str().unwrap(), "--profile", profile, "--context", "--packs", "acg,it,meme,beauty", "--tinylm", r.join("data/lm/tinylm.sjtl").to_str().unwrap(), "--dev", "302", "--limit", "40"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if profile == "chat" {
        a.extend(["--colloquial-core".to_string(), r.join("data/lm/colloquial.sjlm").to_str().unwrap().to_string()]);
    }
    a
}

#[test]
fn the_mapped_lexicon_changes_no_output_and_the_build_is_reproducible() {
    let d = scratch("same");
    let (a, b) = (d.join("a.sjlx"), d.join("b.sjlx"));
    build(&a);
    build(&b);
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap(), "two builds, the same bytes");
    for profile in ["chat", "formal"] {
        let mut outs = Vec::new();
        for (bin, source) in [(None, "text"), (Some(&a), "mmap")] {
            let (rs, pk) = (d.join(format!("rowstats-{profile}-{source}")), d.join(format!("picks-{profile}-{source}")));
            let mut args = shipping(profile);
            args.extend(["--rowstats".into(), rs.to_str().unwrap().into(), "--picks".into(), pk.to_str().unwrap().into()]);
            if let Some(f) = bin {
                args.extend(["--lexicon-bin".into(), f.to_str().unwrap().into()]);
            }
            let o = eval(&args.iter().map(String::as_str).collect::<Vec<_>>());
            assert!(o.status.success(), "{profile} {source}: {}", text(&o.stderr));
            assert!(text(&o.stderr).lines().any(|l| l == format!("lexicon: source={source}")), "{profile}: stderr says source={source}: {}", text(&o.stderr));
            let summary = text(&o.stdout).lines().find(|l| l.starts_with("## ")).expect("a summary line").to_string();
            outs.push((summary, std::fs::read(&rs).unwrap(), std::fs::read(&pk).unwrap()));
        }
        assert!(outs[0] == outs[1], "{profile}: the summary line, --rowstats and --picks are the same with --lexicon-bin");
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_mapped_lexicon_is_refused_with_other_settings() {
    let d = scratch("refused");
    let a = d.join("a.sjlx");
    build(&a);
    let lm = root().join("data/lm/bigram.sjlm");
    let base = ["--lm", lm.to_str().unwrap(), "--profile", "formal", "--dev", "302", "--limit", "1", "--lexicon-bin", a.to_str().unwrap()];
    for (extra, needle) in [(&["--no-names"][..], "--lexicon-bin cannot be combined with --no-names"), (&["--neutral-delta", "3"][..], "built with other settings")] {
        let o = eval(&base.iter().chain(extra).copied().collect::<Vec<_>>());
        assert!(!o.status.success() && text(&o.stderr).contains(needle), "{extra:?}: {}", text(&o.stderr));
    }
    let o = eval(&["--lm", lm.to_str().unwrap(), "--profile", "formal", "--dev", "302", "--limit", "1", "--lexicon-bin", d.join("missing.sjlx").to_str().unwrap()]);
    assert!(!o.status.success() && text(&o.stderr).contains("--lexicon-bin: file not found"), "{}", text(&o.stderr));
    std::fs::remove_dir_all(&d).unwrap();
}

/// A damaged file is refused by name of the check in both tools: `shanjie-replay --lexicon-bin` says why, like `shanjie-eval`.
#[test]
fn a_damaged_file_names_its_reason_in_the_eval_and_the_replay() {
    let d = scratch("damaged");
    let a = d.join("a.sjlx");
    build(&a);
    let mut b = std::fs::read(&a).unwrap();
    let last = b.len() - 1;
    b[last] ^= 1;
    std::fs::write(&a, &b).unwrap();
    let lm = root().join("data/lm/bigram.sjlm");
    let o = eval(&["--lm", lm.to_str().unwrap(), "--profile", "formal", "--dev", "302", "--limit", "1", "--lexicon-bin", a.to_str().unwrap()]);
    assert!(!o.status.success() && text(&o.stderr).contains("bad lexicon-core.sjlx (Hash)"), "eval: {}", text(&o.stderr));
    let o = Command::new(env!("CARGO_BIN_EXE_shanjie-replay")).args(["--dev", "302", "--no-tinylm", "--lexicon-bin", a.to_str().unwrap()]).output().unwrap();
    assert!(!o.status.success() && text(&o.stderr).contains("bad lexicon-core.sjlx (Hash)"), "replay: {}", text(&o.stderr));
    std::fs::remove_dir_all(&d).unwrap();
}
