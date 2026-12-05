use std::process::Command;

fn run(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval")).args(args).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

/// `run` for the LM-mode goldens that the Python reference (`reference/proto/lm_eval.py`) produced: Python has no reading term
/// (docs/spec/decoder.md §5), so they are compared with `--no-reading-decode`, the decoder it implements. The shipping default, which has the term,
/// is pinned by `shipping_default_matches_its_rust_only_pins`. Python has no context-recurrence term either: `--no-recur`; nor third-tone sandhi
/// (docs/spec/decoder.md §6.6): `--no-tone3`; nor the word boost (docs/spec/decoder.md §4.8): `--no-word-boost`.
fn run_py(args: &[&str]) -> String {
    run(&[args, &["--no-reading-decode", "--no-recur", "--no-tone3", "--no-word-boost"]].concat())
}

#[test]
fn matches_golden_byte_for_byte() {
    let golden = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../eval/golden/unigram.txt")).unwrap();
    assert_eq!(run(&["--set", "trap", "daily", "moedict", "--learn-sim", "--no-overlay"]), golden);
}

#[test]
fn check_readings_flag_adds_nothing_without_readings_columns() {
    // No shipped set has a third column, so the flag must add no lines yet.
    let a = run(&["--set", "trap", "daily", "moedict"]);
    assert_eq!(run(&["--set", "trap", "daily", "moedict", "--check-readings"]), a);
}

fn golden(name: &str) -> String {
    std::fs::read_to_string(format!("{}/../eval/golden/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn matches_s1_references_byte_for_byte() {
    assert_eq!(run(&["--set", "dev", "--limit", "302"]), golden("s1-dev302.txt"));
    assert_eq!(run(&["--set", "dev", "--limit", "302", "--no-overlay"]), golden("s1-dev302-nooverlay.txt"));
    assert_eq!(run(&["--set", "trap", "daily", "moedict", "--learn-sim"]), golden("s1-overlay-sets.txt"));
}

/// S2r: the probe rows only decode right with sandhi-add.tsv loaded; reference/proto/check_unigram_overlay.py
/// checks the same golden from Python.
#[test]
fn matches_s2r_probe_unigram_byte_for_byte() {
    assert_eq!(run(&["--set", "probe"]), golden("s2r-probe-unigram.txt"));
}

#[test]
fn lenient_dump_uses_the_variant_table() {
    // S2v acceptance 6. SHANJIE_VARIANTS is neither set nor cleared here, so pointing it at an
    // empty table must make this fail (the verifier's mutation check).
    let dir = std::env::temp_dir().join(format!("shanjie-lenient-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let probe = dir.join("probe.txt");
    std::fs::write(&probe, "唸書\n念書\n散佈\n散布\n").unwrap();
    let out = run(&["--lenient-dump", probe.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0], lines[1], "念書 and 唸書 must compare equal");
    assert_ne!(lines[2], lines[3], "散佈 has no dictionary entry, so it is not a listed variant");
}

const LM_MISSING: &str = "data/lm/bigram.sjlm is missing (the 通語 SJ-LM-7-9.7M model, data/bigram.sjlm.sha256)";

const CLASSES_MISSING: &str = "data/lm/classes.sjc is missing (data/classes.sjc.sha256)";

const TRIGRAM_MISSING: &str = "data/lm/trigram.sjt3 is missing (the formal profile's trigram table, data/trigram.sjt3.sha256)";

const TRIGRAM_CHAT_MISSING: &str = "data/lm/trigram-chat.sjt3 is missing (the chat profile's trigram table, data/trigram-chat.sjt3.sha256)";

fn lm_path() -> String {
    let p = format!("{}/../data/lm/bigram.sjlm", env!("CARGO_MANIFEST_DIR"));
    assert!(std::path::Path::new(&p).exists(), "{LM_MISSING}");
    assert!(std::path::Path::new(&format!("{}/../data/lm/classes.sjc", env!("CARGO_MANIFEST_DIR"))).exists(), "{CLASSES_MISSING}");
    assert!(std::path::Path::new(&format!("{}/../data/lm/trigram.sjt3", env!("CARGO_MANIFEST_DIR"))).exists(), "{TRIGRAM_MISSING}");
    assert!(std::path::Path::new(&format!("{}/../data/lm/trigram-chat.sjt3", env!("CARGO_MANIFEST_DIR"))).exists(), "{TRIGRAM_CHAT_MISSING}");
    p
}

/// The four argument sets of the golden-generation block.
#[test]
fn lm_mode_matches_golden_byte_for_byte() {
    let (lm, root) = (lm_path(), concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let typing = format!("{root}/eval/dev/user-typing.txt");
    let mut got = String::new();
    for p in ["chat", "formal"] {
        got += &run_py(&["--lm", &lm, "--profile", p, "--dev", "302"]);
        got += &run_py(&["--lm", &lm, "--profile", p, "--rows", &typing, "--name", "typing76"]);
    }
    assert_eq!(got, golden("s2-lm.txt"));
}

/// S2h acceptance 1: `--context` summary lines (Python reference output), both profiles.
#[test]
fn lm_context_mode_matches_golden_byte_for_byte() {
    let (lm, root) = (lm_path(), concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let mut got = String::new();
    for p in ["chat", "formal"] {
        got += &run_py(&["--lm", &lm, "--profile", p, "--dev", "302", "--context"]);
        for (f, name) in [("user-typing", "typing76"), ("user-reported", "user-reported")] {
            got += &run_py(&["--lm", &lm, "--profile", p, "--rows", &format!("{root}/eval/dev/{f}.txt"), "--name", name, "--context"]);
        }
    }
    assert_eq!(got, golden("s2h-lm-context.txt"));
}

/// The shipping default has the decoder's reading term (docs/spec/decoder.md §5), which the Python reference does not implement, so it has no
/// Python golden: these are Rust-only pins of the summary lines (tag, n, top1, oracle@64, `top1_sha256`) that the CLI prints by default, for dev302, typing76 and
/// the user-reported rows, in both profiles: first the s2h arguments (`--context`, the n-gram alone), then the shipping flags (`--context --packs acg,it,meme,beauty
/// --tinylm data/lm/tinylm.sjtl`, chat also `--colloquial-core data/lm/colloquial.sjlm`, with `--name <set>-ship`). Regenerate with the same loop when a row is
/// added to eval/dev/user-reported.txt (CONTRIBUTING.md, "Reported typos") or a model file changes: eval/golden/reading-decode-shipping.txt.
/// The default has the context recurrence term (docs/spec/decoder.md §4.6), so every line's tag has `+recur` (the n-gram-only lines too: `--context` builds
/// the set from the row's context column), and the shipping lines also its pool weight (docs/spec/semantic-rerank.md §3.1.1: `+recur+pr`, which picks the
/// same rows here: no context of these sets reaches 32 characters with a recurring pair in a pool).
/// The default reads the word-boost table (docs/spec/decoder.md §4.8), so every line's tag has `+wb:<sha8 of data/lexicon/word-boost.tsv>` after the reading
/// marks: regenerate too when that file or `WORD_BOOST` changes.
#[test]
fn shipping_default_matches_its_rust_only_pins() {
    let (lm, root) = (lm_path(), concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let (tl, co) = (format!("{root}/data/lm/tinylm.sjtl"), format!("{root}/data/lm/colloquial.sjlm"));
    let mut got = String::new();
    for p in ["chat", "formal"] {
        for (f, name) in [(None, "dev302"), (Some("user-typing"), "typing76"), (Some("user-reported"), "user-reported")] {
            let rows = f.map(|f| format!("{root}/eval/dev/{f}.txt"));
            let set: Vec<&str> = match &rows {
                Some(r) => vec!["--rows", r, "--name", name],
                None => vec!["--dev", "302"],
            };
            got += &run(&[&["--lm", &lm, "--profile", p][..], &set, &["--context"]].concat());
            let ship = format!("{name}-ship");
            let set: Vec<&str> = match &rows {
                Some(r) => vec!["--rows", r, "--name", &ship],
                None => vec!["--dev", "302", "--name", &ship],
            };
            let colloquial: &[&str] = if p == "chat" { &["--colloquial-core", &co] } else { &[] };
            got += &run(&[&["--lm", &lm, "--profile", p][..], &set, &["--context", "--packs", "acg,it,meme,beauty", "--tinylm", &tl], colloquial].concat());
        }
    }
    assert_eq!(got, golden("reading-decode-shipping.txt"));
}

/// S2c acceptance 2, second half: the top1 file's columns hash to the summary lines' top1_sha256.
#[test]
fn lm_top1_tsv_hashes_match_summary_lines() {
    let tsv = golden("s2-lm-dev302-top1.tsv");
    let rows: Vec<Vec<&str>> = tsv.lines().filter(|l| !l.starts_with('#')).map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 302);
    let summary = golden("s2-lm.txt");
    for (col, p) in ["chat", "formal"].iter().enumerate() {
        let joined = rows.iter().map(|r| r[col]).collect::<Vec<_>>().join("\n");
        // `lm-chat` or `lm-chat+kn:…` (model-v6: kn.sjkn beside the model); s2-lm.txt has one dev302 line per profile.
        let want = summary.lines().find(|l| l.starts_with(&format!("## dev302  lm-{p}"))).unwrap();
        assert!(want.contains(&format!("'top1_sha256': '{}'", core::eval::sha256_hex(joined.as_bytes()))));
    }
}

#[test]
fn sha256_known_vectors() {
    assert_eq!(core::eval::sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(core::eval::sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn lm_file_is_the_released_model() {
    let bytes = std::fs::read(lm_path()).unwrap();
    assert_eq!(
        core::eval::sha256_hex(&bytes),
        "e3fb60561ea0c9a1908e8c4fc2cd8c28c36ffacd015ba45c17223a046148eb5a",
        "data/lm/bigram.sjlm differs from data/bigram.sjlm.sha256 (a model rebuilt with tools/build_lm.py has no fingerprint entries and never matches)"
    );
}

/// docs/spec/models.md §2.1: the class table is the one data/classes.sjc.sha256 records.
#[test]
fn classes_file_is_the_released_build() {
    let p = std::path::Path::new(&lm_path()).with_file_name("classes.sjc");
    let bytes = std::fs::read(&p).unwrap_or_else(|_| panic!("{} is missing", p.display()));
    assert_eq!(
        core::eval::sha256_hex(&bytes),
        "4c1071f2d6fb609c47724ddb1aace69f9b458c2cc69026ea9fe4d4b749a8ff43",
        "data/lm/classes.sjc differs from data/classes.sjc.sha256; rebuild it with tools/build_classes.py or fetch the recorded file"
    );
}

/// S-bench 7.1: the unigram row mode (`--no-overlay --rows --dump`, no `--lm`) equals the golden written by
/// `reference/proto/unigram_eval.py` (summary line, then the full top-64 dump), byte for byte.
/// Regenerate: see the docstring of reference/proto/unigram_eval.py.
#[test]
fn unigram_rows_mode_matches_python_golden_byte_for_byte() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let dump = std::env::temp_dir().join(format!("shanjie-unigram-dump-{}.tsv", std::process::id()));
    let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval"))
        .env("SHANJIE_VARIANTS", format!("{root}/eval/bench/suite-v1/variants.tsv"))
        .args(["--no-overlay", "--rows", &format!("{root}/eval/bench/suite-v1/typing76.txt"), "--dump", dump.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let got = String::from_utf8(out.stdout).unwrap() + &std::fs::read_to_string(&dump).unwrap();
    std::fs::remove_file(&dump).unwrap();
    assert_eq!(got, golden("sbench-unigram-typing76.txt"));
}

/// V3 core: `--predict` over the golden's own query lines. Candidate order, strings and successor flags equal the
/// Python reference (reference/proto/golden_predict.py); scores are compared as f64 bit patterns.
#[test]
fn predict_matches_python_golden() {
    let path = format!("{}/../eval/golden/sp-predict.txt", env!("CARGO_MANIFEST_DIR"));
    let want = golden("sp-predict.txt");
    let got = run(&["--predict", &path, "--lm", &lm_path(), "--profile", "chat"]);
    let rows = |t: &str| t.lines().filter(|l| !l.starts_with("# ")).map(String::from).collect::<Vec<_>>();
    let (want, got) = (rows(&want), rows(&got));
    assert_eq!(got.len(), want.len());
    assert!(want.iter().filter(|l| l.starts_with("## ")).count() > 2000);
    for (g, w) in got.iter().zip(&want) {
        let (g, w): (Vec<&str>, Vec<&str>) = (g.split('\t').collect(), w.split('\t').collect());
        assert_eq!(g.len(), w.len());
        if w[0] == "## P" || w[0] == "## PA" {
            assert_eq!(g, w);
        } else {
            assert_eq!((g[0], g[2]), (w[0], w[2]), "candidate order or successor flag differs");
            assert_eq!(g[1].parse::<f64>().unwrap().to_bits(), w[1].parse::<f64>().unwrap().to_bits(), "score differs for {}", w[0]);
        }
    }
}

/// SW first slice (docs/spec/decoder.md §2.4): the frozen probe, both profiles, with
/// and without `--context`, demotion on and off: the summary line, then each row's first candidate with
/// its score. Python output (lm_eval.py); the Rust scores equal it bit for bit. Regenerate by running the
/// same loop with `python3 reference/proto/lm_eval.py` instead of this binary:
/// for each ctx in ("", --context), profile in (chat, formal), d in (on, off) run
/// `--profile P --rows eval/sw/sensitive-reading.txt --name sw-probe-D [ctx] [--no-demote when off]
/// --dump F` and keep the summary line and the dump lines whose second column is 1.
#[test]
fn sw_probe_matches_python_golden_byte_for_byte() {
    let (lm, root) = (lm_path(), concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let probe = format!("{root}/eval/sw/sensitive-reading.txt");
    let dump = std::env::temp_dir().join(format!("shanjie-sw-probe-{}.tsv", std::process::id()));
    let mut got = String::new();
    for ctx in [None, Some("--context")] {
        for p in ["chat", "formal"] {
            for d in ["on", "off"] {
                let name = format!("sw-probe-{d}");
                let mut args = vec!["--lm", &lm, "--profile", p, "--rows", &probe, "--name", &name, "--dump", dump.to_str().unwrap()];
                args.extend(ctx);
                if d == "off" {
                    args.push("--no-demote");
                }
                got += &run_py(&args);
                for l in std::fs::read_to_string(&dump).unwrap().lines().filter(|l| l.split('\t').nth(1) == Some("1")) {
                    got += l;
                    got += "\n";
                }
            }
        }
    }
    std::fs::remove_file(&dump).unwrap();
    assert_eq!(got, golden("sw-probe.txt"));
}

/// S2k acceptance 3: `--no-classes` is the arithmetic without the word-class term. The two summary lines are what the Python
/// `lm_eval.py --no-classes --profile P --dev 302 --context` prints (regenerated 2026-10-27 for SJ-LM-7, docs/spec/decoder.md §3.6: kn.sjkn beside the model is
/// on in both, names layer on, each profile with its own table: `+tri:` of trigram-chat.sjt3 for chat and of trigram.sjt3 for formal, whose `+kn:` is at
/// beta 0.75; regenerated 2026-12-04 for the lex-1204 manual words (拭鏡布 is now first at dev302 rows 275 and 300 in chat, 275 in formal, and both rows are in
/// the pool: chat 249 -> 251, formal 260 -> 261, oracle@64 300 -> 302); before it regenerated for model-v6, trigram-core slice C3 and dec-recombine, and before that they were the ones main's s2h-lm-context.txt held before S2k).
#[test]
fn no_classes_flag_matches_its_pinned_numbers() {
    let lm = lm_path();
    let line = |p: &str| run_py(&["--lm", &lm, "--no-classes", "--profile", p, "--dev", "302", "--context"]);
    assert_eq!(
        line("chat"),
        "## dev302  lm-chat+ctx-noclasses+kn:880ee87c:θ1:β1+tri:24ee8645  {'n': 302, 'top1': 251, 'oracle@64': 302, 'top1_sha256': 'c28146c23c603af6a1d02cba1493ef9e5dde51050f6db101e1c72c1d7c7605be'}\n"
    );
    assert_eq!(
        line("formal"),
        "## dev302  lm-formal+ctx-noclasses+kn:880ee87c:θ1:β0.75+tri:34305a2d  {'n': 302, 'top1': 261, 'oracle@64': 302, 'top1_sha256': '6fa7d20e6c865e3a859c8963529c59c9addc977b1c11d70c6a6996631f3303b8'}\n"
    );
}

/// docs/spec/evaluation.md §2.8: `--rowstats` is byte-identical to the file lm_eval.py wrote (eval/golden/*.rowstats), holds only
/// digits, tabs and newlines, and its ok column sums to the summary line's top1.
#[test]
fn lm_rowstats_match_python_byte_for_byte() {
    let lm = lm_path();
    let dir = std::env::temp_dir().join(format!("shanjie-rowstats-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for p in ["chat", "formal"] {
        let out = dir.join(format!("{p}.rowstats"));
        let summary = run_py(&["--lm", &lm, "--profile", p, "--dev", "302", "--rowstats", out.to_str().unwrap()]);
        let got = std::fs::read_to_string(&out).unwrap();
        assert_eq!(got, golden(&format!("s2-lm-dev302-{p}.rowstats")), "{p}");
        assert!(got.chars().all(|c| c.is_ascii_digit() || c == '\t' || c == '\n'));
        let ok: usize = got.lines().map(|l| l.split('\t').nth(1).unwrap().parse::<usize>().unwrap()).sum();
        assert!(summary.contains(&format!("'top1': {ok},")), "{p}: {summary}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// docs/spec/lexicon-and-packs.md §4.1: a run that asks for a pack must fail loudly when the file is missing, and `--packs-dir` alone is an error.
#[test]
fn packs_options_fail_loudly() {
    let rows = std::env::temp_dir().join(format!("shanjie-packs-rows-{}.txt", std::process::id()));
    std::fs::write(&rows, "|風之谷|ㄈㄥ ㄓ ㄍㄨˇ\n").unwrap();
    let fail = |extra: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval"))
            .args(["--lm", "/nonexistent/bigram.sjlm", "--profile", "chat", "--rows", rows.to_str().unwrap()]) // option errors come before the model is read
            .args(extra)
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8(out.stderr).unwrap()
    };
    let missing = std::env::temp_dir().join("shanjie-no-such-packs");
    let err = fail(&["--packs", "acg", "--packs-dir", missing.to_str().unwrap()]);
    assert!(err.contains(missing.join("acg-add.tsv").to_str().unwrap()), "{err}");
    assert!(fail(&["--packs-dir", missing.to_str().unwrap()]).contains("--packs-dir needs --packs"));
    std::fs::remove_file(&rows).unwrap();
}

/// docs/spec/lexicon-and-packs.md §4.1: a pack file that exists but cannot be read is named with its path and ErrorKind, not "cannot load lexicon".
#[cfg(unix)]
#[test]
fn unreadable_pack_file_names_the_path_and_kind() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("shanjie-packs-unreadable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pack = dir.join("acg-add.tsv");
    std::fs::write(&pack, "").unwrap();
    std::fs::set_permissions(&pack, std::fs::Permissions::from_mode(0o000)).unwrap();
    let rows = dir.join("rows.txt");
    std::fs::write(&rows, "|風之谷|ㄈㄥ ㄓ ㄍㄨˇ\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval"))
        .args(["--lm", &lm_path(), "--profile", "chat", "--rows", rows.to_str().unwrap(), "--packs", "acg", "--packs-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    std::fs::set_permissions(&pack, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success() && err.contains("acg-add.tsv") && err.contains("PermissionDenied"), "{err}");
}

/// docs/spec/lexicon-and-packs.md §4.1: a pack that reads but does not parse is reported as a parse failure naming the data directory.
#[test]
fn unparsable_pack_is_a_parse_error() {
    let dir = std::env::temp_dir().join(format!("shanjie-packs-badrows-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("acg-add.tsv"), "not a row\n").unwrap();
    let rows = dir.join("rows.txt");
    std::fs::write(&rows, "|風之谷|ㄈㄥ ㄓ ㄍㄨˇ\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval"))
        .args(["--lm", &lm_path(), "--profile", "chat", "--rows", rows.to_str().unwrap(), "--packs", "acg", "--packs-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success() && err.contains("cannot parse the lexicon in") && err.contains("data/lexicon"), "{err}");
}

/// kn-core: the CLI turns the Kneser-Ney term on when a kn.sjkn sits beside the model and prints lm_eval.py's `+kn:` tag;
/// `--no-kn` turns it off (the toy model of eval/golden/kn-tiny, the real lexicon).
#[test]
fn kn_side_file_beside_the_model_is_announced_and_can_be_turned_off() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let (lm, rows) = (format!("{root}/eval/golden/kn-tiny/bigram.sjlm"), std::env::temp_dir().join(format!("shanjie-kn-rows-{}.txt", std::process::id())));
    std::fs::write(&rows, "|他占|ㄊㄚ ㄓㄢˋ\n").unwrap();
    let args = |extra: &[&'static str]| {
        // the tags are lm_eval.py's: no reading term (docs/spec/decoder.md §5), no third-tone sandhi (§6.6), no word boost (§4.8)
        let mut a = vec!["--lm", lm.as_str(), "--profile", "chat", "--rows", rows.to_str().unwrap(), "--name", "t", "--no-reading-decode", "--no-tone3", "--no-word-boost"];
        a.extend(extra);
        run(&a)
    };
    let side = std::fs::read(format!("{root}/eval/golden/kn-tiny/kn.sjkn")).unwrap();
    let tag = format!("+kn:{}:θ1:β1", &core::eval::sha256_hex(&side)[..8]);
    let (on, off) = (args(&[]), args(&["--no-kn"]));
    std::fs::remove_file(&rows).unwrap();
    assert!(on.starts_with(&format!("## t  lm-chat{tag}  {{'n': 1,")), "{on}");
    assert!(off.starts_with("## t  lm-chat  {'n': 1,"), "{off}");
}

/// sj-lm-7-pr2: each profile reads only its own trigram table beside the model, `trigram.sjt3` for formal and `trigram-chat.sjt3` for chat (the other one
/// can be bad or missing without touching it, and `--predict` reads neither), unless `--no-tri`; both profiles keep Kneser-Ney, the formal one at beta 0.75
/// (the tag shows it) and the chat one at the file's beta 1; a bad kn.sjkn fails both. reference/proto/lm_eval.py mirrors every case
/// (tools/test_build_trigram.py). The toy model of eval/golden/kn-tiny with the two toy tables of eval/golden/tri-tiny.
#[test]
fn each_profile_reads_only_its_own_trigram_table() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let dir = std::env::temp_dir().join(format!("shanjie-tri-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (src, f) in [("kn-tiny", "bigram.sjlm"), ("kn-tiny", "classes.sjc"), ("kn-tiny", "kn.sjkn"), ("tri-tiny", "trigram.sjt3"), ("tri-tiny", "trigram-chat.sjt3")] {
        std::fs::copy(format!("{root}/eval/golden/{src}/{f}"), dir.join(f)).unwrap();
    }
    let (lm, rows) = (dir.join("bigram.sjlm"), dir.join("rows.txt"));
    std::fs::write(&rows, "|他占|ㄊㄚ ㄓㄢˋ\n").unwrap();
    let go = |extra: &[&str]| {
        // the tags are lm_eval.py's: no reading term (docs/spec/decoder.md §5), no third-tone sandhi (§6.6), no word boost (§4.8)
        let mut a = vec!["--lm", lm.to_str().unwrap(), "--rows", rows.to_str().unwrap(), "--name", "t", "--no-reading-decode", "--no-tone3", "--no-word-boost"];
        a.extend(extra);
        let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval")).args(&a).output().unwrap();
        (out.status.success(), String::from_utf8(out.stdout).unwrap())
    };
    let sha8 = |f: &str| core::eval::sha256_hex(&std::fs::read(dir.join(f)).unwrap())[..8].to_string();
    let (formal_tri, chat_tri, kn) = (format!("+tri:{}", sha8("trigram.sjt3")), format!("+tri:{}", sha8("trigram-chat.sjt3")), sha8("kn.sjkn"));
    assert_ne!(formal_tri, chat_tri, "premise: the two toy tables differ");
    let (ok, formal) = go(&["--profile", "formal"]);
    assert!(ok && formal.starts_with(&format!("## t  lm-formal+kn:{kn}:θ1:β0.75{formal_tri}  ")), "formal: its table, KN at 0.75: {formal}");
    let (ok, chat) = go(&["--profile", "chat"]);
    assert!(ok && chat.starts_with(&format!("## t  lm-chat+kn:{kn}:θ1:β1{chat_tri}  ")), "chat: its table, KN at the file's beta: {chat}");
    for p in ["formal", "chat"] {
        let (ok, no_tri) = go(&["--profile", p, "--no-tri"]);
        assert!(ok && !no_tri.contains("+tri:") && no_tri.contains("+kn:"), "{p} --no-tri: {no_tri}");
        let (ok, no_kn) = go(&["--profile", p, "--no-kn"]);
        assert!(ok && no_kn.contains("+tri:") && !no_kn.contains("+kn:"), "{p} --no-kn: {no_kn}");
    }
    // the options of the experiments are gone
    for flag in [["--chat-tri", "on-kn"], ["--formal-kn", ""], ["--kn-beta", "0.75"]] {
        let args: Vec<&str> = ["--profile", "chat"].into_iter().chain(flag).filter(|a| !a.is_empty()).collect();
        assert!(!go(&args).0, "{flag:?} is not an option any more");
    }
    // a bad formal table: formal refuses it, chat (which does not read it), --no-tri and --predict still run
    let (formal_file, chat_file) = (dir.join("trigram.sjt3"), dir.join("trigram-chat.sjt3"));
    let (good_formal, good_chat) = (std::fs::read(&formal_file).unwrap(), std::fs::read(&chat_file).unwrap());
    std::fs::write(&formal_file, b"junk").unwrap();
    assert!(!go(&["--profile", "formal"]).0, "a bad table is never ignored");
    assert!(go(&["--profile", "formal", "--no-tri"]).0);
    assert!(go(&["--profile", "chat"]).0, "chat does not read the formal table");
    let predict = format!("{root}/eval/golden/sp-predict.txt");
    let predict_runs = Command::new(env!("CARGO_BIN_EXE_shanjie-eval")).args(["--predict", &predict, "--lm", lm.to_str().unwrap(), "--profile", "formal"]).output().unwrap();
    assert!(predict_runs.status.success(), "--predict does not read the tables: {}", String::from_utf8_lossy(&predict_runs.stderr));
    // and the other way round
    std::fs::write(&formal_file, &good_formal).unwrap();
    std::fs::write(&chat_file, b"junk").unwrap();
    assert!(!go(&["--profile", "chat"]).0, "a bad chat table is never ignored");
    assert!(go(&["--profile", "chat", "--no-tri"]).0);
    assert!(go(&["--profile", "formal"]).0, "formal does not read the chat table");
    // a missing file turns off only that profile's table
    std::fs::remove_file(&chat_file).unwrap();
    let (ok, chat) = go(&["--profile", "chat"]);
    assert!(ok && !chat.contains("+tri:") && chat.contains("+kn:"), "{chat}");
    assert!(go(&["--profile", "formal"]).1.contains(&formal_tri));
    std::fs::write(&chat_file, &good_chat).unwrap();
    std::fs::remove_file(&formal_file).unwrap();
    let (ok, formal) = go(&["--profile", "formal"]);
    assert!(ok && !formal.contains("+tri:") && formal.contains("+kn:"), "{formal}");
    assert!(go(&["--profile", "chat"]).1.contains(&chat_tri));
    std::fs::write(&formal_file, &good_formal).unwrap();
    // a bad kn.sjkn beside good tables still fails both profiles
    std::fs::write(dir.join("kn.sjkn"), b"junk").unwrap();
    assert!(!go(&["--profile", "formal"]).0 && !go(&["--profile", "chat"]).0, "kn.sjkn is read and checked whatever the tables");
    assert!(go(&["--profile", "formal", "--no-kn"]).0 && go(&["--profile", "chat", "--no-kn"]).0);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `--predict` loads the kn.sjkn beside the model like the other modes (the App's prediction row scores with it); `--no-kn` turns it
/// off. The golden is the KN run; the same queries without it must score differently.
#[test]
fn predict_no_kn_scores_differently_from_the_golden() {
    let path = format!("{}/../eval/golden/sp-predict.txt", env!("CARGO_MANIFEST_DIR"));
    let (on, off) = (run(&["--predict", &path, "--lm", &lm_path(), "--profile", "chat"]), run(&["--predict", &path, "--lm", &lm_path(), "--profile", "chat", "--no-kn"]));
    let scores = |t: &str| t.lines().filter(|l| !l.starts_with("#") && !l.starts_with("## ")).map(|l| l.split('\t').nth(1).unwrap().to_string()).collect::<Vec<_>>();
    let (a, b) = (scores(&on), scores(&off));
    assert_eq!(a.len(), b.len());
    assert!(a.iter().zip(&b).filter(|(x, y)| x != y).count() > a.len() / 2, "KN did not change most prediction scores");
}

/// data/lexicon/overlay-manual.tsv: every manual word comes first in the shipping setting, alone and in a sentence, in both profiles and at the three strengths
/// (eval/golden/manual-words-rows.txt; MANUAL_BONUS in tools/build_overlay.py was chosen on its first 9 rows; the last 6 (喵菜子, 哈那口, and 菜菜子 which is a base word) are
/// first even without the entry, so they only pin the behaviour). A retrained model or a new rerank that pushes another name below its homophones fails here
/// instead of shipping silently. Since docs/spec/decoder.md §7 the rerank never takes a `manual` word out of the n-gram's first choice (`tinylm::manual_mask`),
/// which fixed row 4 `米雅歌` in formal at standard and aggressive strength (the rerank used to pick 米亞哥; measured 2026-10-27 on the final files).
/// Measured 2026-10-27 on the final files (`rowstats`, i.e. after the rerank; chat is run without and with `--colloquial-core`, the two rerank paths) and pinned
/// exactly, so any other row dropping, or a miss going away, fails here; the remaining misses are not the rerank's (their `--tinylm-scores` rows have `c` 0):
/// chat row 8 `米雅歌唱得很好` without the colloquial table (the n-gram's first holds 米雅歌 but reads 唱的, not 唱得; the mask removed six of the other seven candidates).
/// Measured again 2026-11-23 on the 會意 SJ-SR-10-31M file (`target/release/shanjie-eval --lm data/lm/bigram.sjlm --profile P --context --packs acg --tinylm
/// data/lm/tinylm.sjtl --rerank-level L [--colloquial-core data/lm/colloquial.sjlm] --rows eval/golden/manual-words-rows.txt --tinylm-scores OUT --dump OUT2`):
/// that chat miss is now at all three strengths (`c` 0 each time; with the 會意 SJ-SR-8-15M file only at conservative), and formal has none (row 8 was missed at all
/// three strengths with the earlier file).
/// Rows 16-19 (2026-11-25) are the two base words whose manual row adds a reading the base lacks (§2.9 of docs/spec/lexicon-and-packs.md):
/// 為啥 under ㄨㄟˋ ㄕㄚˊ and 不足為外人道 under ㄨㄟˋ, alone and in a sentence; measured first at all nine settings, so the misses are unchanged.
/// Rows 20-21 (2026-11-25): 部署 under ㄅㄨˋ ㄕㄨˇ (the reported typo, row 199 of eval/dev/user-reported.txt), alone and in that sentence; first at all nine.
/// Rows 22-42 (2026-11-28) are the 2026 hot words added to overlay-manual.tsv, one row each alone (樺加沙 has two readings). Measured on the final files with
/// the command above (`--packs acg`): three rows are not first, and are pinned as misses like row 8. Row 23 is 樺加沙 under ㄏㄨㄚˋ (first: 畫家殺; its other
/// reading ㄏㄨㄚˊ, row 22, is first), row 25 is 北士科 (first: 北市科, a base word; at standard and aggressive strength in formal the rerank picks 北士科), row 31
/// is 氛圍開發 in formal only (first: 分為開發; chat is first). The other 18 new rows are first at all nine settings.
/// Rows 43-122 (2026-12-01) are the manual words of issue #194 (76 words, 5 of them re-added after a wrong generated row was dropped; with the readings the rows add; rows 43-120 in the order of overlay-manual.tsv,
/// rows 121-122 the two readings of 空白頁), measured with the command above on the final files; rows 1-42 are unchanged. Not first: row 55 靠齊 (first:
/// 靠其), 60 試寫 (是寫), 62 互盯 (戶町), 65 戰錘 (戰鎚), 97 字級 (字集) at all nine settings; row 66 漸退 (件退) in chat without the colloquial table at all three
/// strengths and with it at conservative; row 120 錒系 (阿細) in chat without the colloquial table at all three strengths and at conservative in the other two.
/// Rows 123-130 (2026-12-04) are the manual words added from the typo reports (lex-1204; rows 1, 25, 120, 172, 175 and 187 of
/// eval/dev/user-reported.txt), one row each alone, in the order of overlay-manual.tsv: 幀數 under ㄓㄣ ㄕㄨˋ and ㄓㄥˋ ㄕㄨˋ, 拭鏡布, 過膝襪, 一鍵部署 under
/// ㄅㄨˋ ㄕㄨˇ and ㄅㄨˋ ㄕㄨˋ, and the reading refills 偽造 (ㄨㄟˇ) and 哇靠 (ㄨㄚ˙). Measured with the command above on the final files; rows 1-122 are unchanged.
/// Not first, pinned as misses: row 123 幀數 under ㄓㄣ (first: 真樹, or 真數 in chat with --colloquial-core at the standard and aggressive strengths) and row 124 under ㄓㄥˋ (first: 正數, the common word of that reading) at all nine settings,
/// row 125 拭鏡布 in formal at all three strengths (first: 試鏡布 or 試鏡不). In their typo-report sentences all six words are first in both profiles.
#[test]
fn manual_words_come_first_in_the_shipping_setting() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let rows = format!("{root}/eval/golden/manual-words-rows.txt");
    let tl = format!("{root}/data/lm/tinylm.sjtl");
    let colloquial = format!("{root}/data/lm/colloquial.sjlm");
    let stats = std::env::temp_dir().join(format!("shanjie-manual-words-{}.rowstats", std::process::id()));
    let lm = lm_path();
    // (profile, with the colloquial table, [conservative, standard, aggressive] misses)
    let chat_misses = vec!["8", "23", "25", "55", "60", "62", "65", "66", "97", "120", "123", "124"];
    let settings = [
        ("chat", false, [chat_misses.clone(), chat_misses.clone(), chat_misses]),
        (
            "chat",
            true,
            [
                vec!["23", "25", "55", "60", "62", "65", "66", "97", "120", "123", "124"],
                vec!["23", "25", "55", "60", "62", "65", "97", "123", "124"],
                vec!["23", "25", "55", "60", "62", "65", "97", "123", "124"],
            ],
        ),
        (
            "formal",
            false,
            [
                vec!["23", "25", "31", "55", "60", "62", "65", "97", "120", "123", "124", "125"],
                vec!["23", "31", "55", "60", "62", "65", "97", "123", "124", "125"],
                vec!["23", "31", "55", "60", "62", "65", "97", "123", "124", "125"],
            ],
        ),
    ];
    for (profile, with_colloquial, per_level) in settings {
        for (level, misses) in ["conservative", "standard", "aggressive"].into_iter().zip(per_level) {
            let _ = std::fs::remove_file(&stats);
            let mut args = vec!["--lm", &lm, "--profile", profile, "--context", "--packs", "acg", "--tinylm", &tl, "--rerank-level", level, "--rows", &rows];
            if with_colloquial {
                args.extend(["--colloquial-core", &colloquial]);
            }
            args.extend(["--rowstats", stats.to_str().unwrap()]);
            run(&args);
            let got = std::fs::read_to_string(&stats).unwrap();
            assert_eq!(got.lines().count(), 130, "{profile} {level}");
            let got: Vec<&str> = got.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f[1] == "0").map(|f| f[0]).collect();
            assert_eq!(got, misses, "{profile} colloquial {with_colloquial} {level}: rows whose manual word is not first");
        }
    }
    std::fs::remove_file(&stats).unwrap();
}

/// docs/spec/lexicon-and-packs.md §2.9 (reading refill): under the reading the manual row adds, the n-gram's own first choice is the base word, with the
/// shipping packs and no rerank. That is what the App sends when the rerank, which runs in the background, has not finished before the next key; with
/// the rerank the shipping CLI already sent 為啥 before the row existed (it was the n-gram's third in chat and second in formal, under 位啥), so only
/// this setting tells whether the row is there. The base reading ㄨㄟˊ keeps giving the same word. No `--colloquial-core`: without `--tinylm` that term is off.
/// 部署 under ㄅㄨˋ ㄕㄨˇ (2026-11-25) is the n-gram's first only because a refill row takes the base word's own score when that is higher (§2.9): with the
/// length score plus the bonus (-6.42 against the base -5.19) the chat n-gram gave 部屬.
/// 偽造 under ㄨㄟˇ ㄗㄠˋ and 哇靠 under ㄨㄚ˙ ㄎㄠˋ (2026-12-04, rows 187 and 25 of eval/dev/user-reported.txt): before their rows the n-gram gave 委造 (chat) or
/// 唯造 (formal) and 娃靠; 偽造 takes the base word's score (-5.00), 哇靠 the length score plus the bonus (-6.42).
#[test]
fn manual_reading_refills_are_the_ngram_first_choice() {
    let dir = std::env::temp_dir().join(format!("shanjie-refill-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rows, stats) = (dir.join("rows.txt"), dir.join("rows.rowstats"));
    std::fs::write(
        &rows,
        "|為啥|ㄨㄟˋ ㄕㄚˊ\n|為啥|ㄨㄟˊ ㄕㄚˊ\n|不足為外人道|ㄅㄨˋ ㄗㄨˊ ㄨㄟˋ ㄨㄞˋ ㄖㄣˊ ㄉㄠˋ\n|不足為外人道|ㄅㄨˋ ㄗㄨˊ ㄨㄟˊ ㄨㄞˋ ㄖㄣˊ ㄉㄠˋ\n|部署|ㄅㄨˋ ㄕㄨˇ\n|部署|ㄅㄨˋ ㄕㄨˋ\n|偽造|ㄨㄟˇ ㄗㄠˋ\n|偽造|ㄨㄟˋ ㄗㄠˋ\n|哇靠|ㄨㄚ˙ ㄎㄠˋ\n|哇靠|ㄨㄚ ㄎㄠˋ\n",
    )
    .unwrap();
    let lm = lm_path();
    for profile in ["chat", "formal"] {
        let _ = std::fs::remove_file(&stats);
        run(&["--lm", &lm, "--profile", profile, "--context", "--packs", "acg,it,meme,beauty", "--rows", rows.to_str().unwrap(), "--rowstats", stats.to_str().unwrap()]);
        let got = std::fs::read_to_string(&stats).unwrap();
        let misses: Vec<&str> = got.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f[1] == "0").map(|f| f[0]).collect();
        assert_eq!(got.lines().count(), 10, "{profile}");
        assert!(misses.is_empty(), "{profile}: rows whose word is not the n-gram's first choice: {misses:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// docs/spec/lexicon-and-packs.md §3.6: `--extra-overlay FILE` makes the file's word the first candidate (and only then), and a
/// missing file is a non-zero exit that names the path. (the string
/// 鮮爭 is also composable from two single-character words, so it appears in the list either way and only its rank tells.)
/// 鮮爭 is a made-up name (in no lexicon file, count 0 in the model) and every run here is `--no-names` (marked `-nonames`); the shipped layer
/// itself is `names_layer_is_on_by_default_and_no_names_turns_it_off`.
#[test]
fn extra_overlay_adds_words_and_fails_loudly_when_missing() {
    let dir = std::env::temp_dir().join(format!("shanjie-extra-overlay-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rows, extra, dump) = (dir.join("rows.txt"), dir.join("names-add.tsv"), dir.join("dump.tsv"));
    std::fs::write(&rows, "|鮮爭|ㄒㄧㄢ ㄓㄥ\n").unwrap();
    std::fs::write(&extra, "ㄒㄧㄢ-ㄓㄥ\t鮮爭\t-3.0\tnames\n").unwrap();
    let lm = lm_path();
    let first = |extra_args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval"))
            .args(["--lm", &lm, "--profile", "chat", "--no-names", "--rows", rows.to_str().unwrap(), "--dump", dump.to_str().unwrap()])
            .args(extra_args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        // The summary line is marked `+xo:<sha8 of the file>` only when --extra-overlay is given.
        let head = String::from_utf8(out.stdout).unwrap();
        let head = head.lines().next().unwrap().split("  ").nth(1).unwrap().to_string();
        let marked = extra_args.contains(&"--extra-overlay");
        assert_eq!(head.contains("+xo:"), marked, "{head}");
        if marked {
            let h = head.split("+xo:").nth(1).unwrap().split('+').next().unwrap(); // the `+tri:` of the profile's table may follow
            assert!(h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()), "{head}");
        }
        let dump = std::fs::read_to_string(&dump).unwrap();
        let top = dump.lines().find(|l| l.split('\t').nth(1) == Some("1")).unwrap();
        top.split('\t').nth(2).unwrap().to_string()
    };
    assert_eq!(first(&["--extra-overlay", extra.to_str().unwrap()]), "鮮爭");
    assert_ne!(first(&[]), "鮮爭");
    let missing = dir.join("no-such.tsv");
    let out = Command::new(env!("CARGO_BIN_EXE_shanjie-eval"))
        .args(["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--extra-overlay", missing.to_str().unwrap()])
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success() && err.contains(missing.to_str().unwrap()), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// docs/spec/lexicon-and-packs.md §1.1, §3: the names layer (data/lexicon/names-add.tsv) is loaded by default, so 臻鼎 (a names-only word, in no other
/// lexicon file; the test used 酷澎 before 通語 SJ-LM-7-9.7M, whose counts made 酷澎 the first candidate without the layer too) is the first candidate in both profiles with no option; `--no-names` leaves it out and marks the summary line.
#[test]
fn names_layer_is_on_by_default_and_no_names_turns_it_off() {
    let dir = std::env::temp_dir().join(format!("shanjie-names-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rows, dump) = (dir.join("rows.txt"), dir.join("dump.tsv"));
    std::fs::write(&rows, "|臻鼎|ㄓㄣ ㄉㄧㄥˇ\n").unwrap();
    let names = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../data/lexicon/names-add.tsv")).unwrap();
    assert!(names.lines().any(|l| l.split('\t').nth(1) == Some("臻鼎")), "premise: 臻鼎 is a names-layer word");
    let lm = lm_path();
    for profile in ["chat", "formal"] {
        let first = |extra: &[&str]| {
            let head = run(&[&["--lm", lm.as_str(), "--profile", profile, "--rows", rows.to_str().unwrap(), "--dump", dump.to_str().unwrap()], extra].concat());
            let top = std::fs::read_to_string(&dump).unwrap().lines().find(|l| l.split('\t').nth(1) == Some("1")).unwrap().split('\t').nth(2).unwrap().to_string();
            (head.split("  ").nth(1).unwrap().to_string(), top)
        };
        let ((on_tag, on), (off_tag, off)) = (first(&[]), first(&["--no-names"]));
        assert_eq!(on, "臻鼎", "{profile}");
        assert_ne!(off, "臻鼎", "{profile}");
        // `-nonames` goes after `-noclasses`, before the `+kn:` tag: lm-chat+kn:… becomes lm-chat-nonames+kn:…
        assert_eq!(off_tag, on_tag.replacen(&format!("lm-{profile}"), &format!("lm-{profile}-nonames"), 1), "{profile}");
        assert!(!on_tag.contains("nonames"), "{on_tag}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
