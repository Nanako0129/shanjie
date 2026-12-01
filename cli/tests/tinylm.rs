//! `--tinylm` / `--tinylm-scores` (docs/spec/semantic-rerank.md §9, acceptance 2) on the toy model of
//! eval/golden/tinylm-tiny/. Its .sjtl records the hash of eval/golden/kn-tiny/bigram.sjlm, so it is refused with data/lm/bigram.sjlm
//! as it is; the tests that need it accepted patch the 32 hash bytes (header offset 68) to the model they run with, loaded without
//! the Kneser-Ney side file (`lm_path`).
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HASH_AT: usize = 68;
const NO_LM: &str = "data/lm/bigram.sjlm and classes.sjc are needed: see tests/golden.rs";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shanjie-eval")).args(args).output().unwrap()
}

/// data/lm/bigram.sjlm and classes.sjc symlinked into a temporary directory without the kn.sjkn model-v6 puts beside them: the
/// toy files here are versions 1 and 3 (tuned without a side file), which pair only with the model loaded without KN
/// (`kneser_ney_side_file_must_be_the_recorded_one` covers the pairing).
// ponytail: the directory (two symlinks) is left in the temp dir; a OnceLock never drops.
fn lm_path() -> String {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let real = root().join("data/lm");
        assert!(real.join("bigram.sjlm").exists() && real.join("classes.sjc").exists(), "{NO_LM}");
        let d = std::env::temp_dir().join(format!("shanjie-cli-tinylm-nokn-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for f in ["bigram.sjlm", "classes.sjc"] {
            let _ = std::fs::remove_file(d.join(f));
            std::os::unix::fs::symlink(real.join(f), d.join(f)).unwrap();
        }
        d.join("bigram.sjlm").to_string_lossy().into_owned()
    })
    .clone()
}

fn sha_bytes(file: &Path) -> Vec<u8> {
    let h = core::eval::sha256_hex(&std::fs::read(file).unwrap());
    (0..32).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect()
}

/// A scratch directory with the toy .sjtl whose recorded n-gram hash is that of `lm`.
fn tmp_with_sjtl(name: &str, lm: &Path) -> (PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("shanjie-cli-tinylm-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut b = std::fs::read(root().join("eval/golden/tinylm-tiny/tiny-int8.sjtl")).unwrap();
    b[HASH_AT..HASH_AT + 32].copy_from_slice(&sha_bytes(lm));
    let sjtl = dir.join("tiny.sjtl");
    std::fs::write(&sjtl, b).unwrap();
    (dir.clone(), sjtl.to_string_lossy().into_owned())
}

fn text(b: &[u8]) -> String {
    String::from_utf8(b.to_vec()).unwrap()
}

/// A `.sjtl` tuned with another n-gram model is refused: non-zero exit, a message naming `.sjtl`, nothing on stdout.
#[test]
fn another_ngram_model_is_refused() {
    let lm = lm_path();
    let toy = root().join("eval/golden/tinylm-tiny/tiny-int8.sjtl");
    let rows = std::env::temp_dir().join(format!("shanjie-cli-tinylm-rows-{}.txt", std::process::id()));
    std::fs::write(&rows, "|你好|ㄋㄧˇ ㄏㄠˇ\n").unwrap();
    let args = |tl: &str| -> Vec<String> {
        ["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", tl].map(String::from).to_vec()
    };
    let refused = run(&args(toy.to_str().unwrap()).iter().map(String::as_str).collect::<Vec<_>>());
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).contains(".sjtl") && refused.stdout.is_empty(), "{}", text(&refused.stderr));

    // the same file with the right hash is accepted, so the refusal above was about the hash
    let (dir, patched) = tmp_with_sjtl("hash", Path::new(&lm));
    let ok = run(&args(&patched).iter().map(String::as_str).collect::<Vec<_>>());
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    let line = text(&ok.stdout);
    let sha8 = &core::eval::sha256_hex(&std::fs::read(&patched).unwrap())[..8];
    let rx8 = &core::eval::sha256_hex(&std::fs::read(root().join("data/lexicon/std-exempt.tsv")).unwrap())[..8];
    let wb = cli::common::word_boost_mark();
    assert!(line.starts_with(&format!("## {}  lm-chat+tl:{sha8}+rd+rx:{rx8}+rm+rn{wb}+t3c  {{", rows.file_name().unwrap().to_string_lossy())), "{line}");
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_file(rows).unwrap();
}

/// A broken `.sjtl` and `--tinylm-scores` without `--tinylm` stop the run too.
#[test]
fn bad_file_and_orphan_scores_option_are_errors() {
    let lm = lm_path();
    let bad = run(&["--lm", &lm, "--profile", "chat", "--dev", "1", "--tinylm", "/nonexistent/x.sjtl"]);
    assert!(!bad.status.success() && text(&bad.stderr).contains(".sjtl"));
    let orphan = run(&["--lm", &lm, "--profile", "chat", "--dev", "1", "--tinylm-scores", "/nonexistent/scores.jsonl"]);
    assert!(!orphan.status.success() && text(&orphan.stderr).contains("--tinylm"));
}

/// docs/spec/models.md §3.5, §8.1: the Kneser-Ney side file beside the model must be the one the `.sjtl` records. Each
/// mismatch is refused with its own message and remedy: a file tuned without KN (version 1 here) with the side file on suggests
/// `--no-kn` (which then runs); the version 4 toy (recording kn-tiny/kn.sjkn) runs with that side file on, is refused with another
/// side file (no `--no-kn` advice) and with `--no-kn` (advice to drop it).
#[test]
fn kneser_ney_side_file_must_be_the_recorded_one() {
    let toy = root().join("eval/golden/kn-tiny");
    let (dir, sjtl) = tmp_with_sjtl("kn", &toy.join("bigram.sjlm"));
    for f in ["bigram.sjlm", "classes.sjc", "kn.sjkn"] {
        std::fs::copy(toy.join(f), dir.join(f)).unwrap();
    }
    let rows = dir.join("rows.txt");
    std::fs::write(&rows, "|你好|ㄋㄧˇ ㄏㄠˇ\n").unwrap();
    let lm = dir.join("bigram.sjlm");
    let v4 = root().join("eval/golden/tinylm-tiny/tiny-int8-v4.sjtl");
    let args = |tl: &str, extra: &[&str]| -> Output {
        let base = ["--lm", lm.to_str().unwrap(), "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", tl];
        run(&[&base[..], extra].concat())
    };
    let refused = |o: &Output, has: &[&str], lacks: &[&str]| {
        let err = text(&o.stderr);
        assert!(!o.status.success() && o.stdout.is_empty(), "{err}");
        assert!(err.contains(".sjtl") && err.contains("Kneser-Ney"), "{err}");
        assert!(has.iter().all(|h| err.contains(h)) && !lacks.iter().any(|l| err.contains(l)), "{err}");
    };
    // Tuned without KN, side file on.
    refused(&args(&sjtl, &[]), &["tuned without", "--no-kn"], &[]);
    let off = args(&sjtl, &["--no-kn"]);
    assert!(off.status.success(), "{}", text(&off.stderr));
    // Tuned with this side file: runs with it on.
    let on = args(v4.to_str().unwrap(), &[]);
    assert!(on.status.success(), "{}", text(&on.stderr));
    assert!(text(&on.stdout).contains("+kn:"), "{}", text(&on.stdout));
    // Tuned with this side file, but it is off.
    refused(&args(v4.to_str().unwrap(), &["--no-kn"]), &["none is loaded", "drop --no-kn"], &[]);
    // Another side file beside the model.
    std::fs::copy(toy.join("kn-beta075.sjkn"), dir.join("kn.sjkn")).unwrap();
    refused(&args(v4.to_str().unwrap(), &[]), &["another Kneser-Ney side file"], &["--no-kn"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The engine's context key is "^" when no Han character precedes the cursor; the model must see an empty k then, as the Python scorer does
/// (tinylm.row_key). With --context, a row with an empty prefix and a row whose prefix ends in a non-Han character therefore score
/// exactly like the same rows without --context (k empty); fed "^" as a character (an UNK token), they would differ. A row with a
/// Han prefix scores its own top 8 (read from --dump) with k = that prefix: its LLs are exactly TinyLm::ll_many's with k "我們", so a
/// CLI that dropped the key would fail here.
#[test]
fn sentinel_context_is_an_empty_k() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("sentinel", Path::new(&lm));
    let rows = dir.join("rows.txt");
    std::fs::write(&rows, "|你好|ㄋㄧˇ ㄏㄠˇ\n好,|我們|ㄨㄛˇ ㄇㄣˊ\n我們|你好嗎|ㄋㄧˇ ㄏㄠˇ ㄇㄚ˙\n").unwrap();
    let scores = |name: &str, ctx: bool| -> Vec<String> {
        let out = dir.join(name);
        let mut a = vec!["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", &sjtl, "--tinylm-scores", out.to_str().unwrap()];
        if ctx {
            a.push("--context");
        }
        let o = run(&a);
        assert!(o.status.success(), "{}", text(&o.stderr));
        std::fs::read_to_string(out).unwrap().lines().map(String::from).collect()
    };
    let (plain, with_ctx) = (scores("plain.jsonl", false), scores("ctx.jsonl", true));
    let ll = |l: &String| l[l.find("\"ll\": ").expect("n >= 2: an ll list")..].to_string();
    assert_eq!(ll(&plain[0]), ll(&with_ctx[0]), "empty prefix");
    assert_eq!(ll(&plain[1]), ll(&with_ctx[1]), "prefix ending in a non-Han character");
    // Row 3's own candidates, from the dump of a --context run (same decode as the scores above).
    let dump = dir.join("ctx.dump");
    let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--context", "--dump", dump.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let cands: Vec<String> = std::fs::read_to_string(&dump).unwrap().lines()
        .filter_map(|l| { let f: Vec<&str> = l.split('\t').collect(); (f[0] == "3" && f[1].parse::<usize>().unwrap() <= 8).then(|| f[2].to_string()) })
        .collect();
    let model = core::tinylm::TinyLm::load(Path::new(&sjtl)).unwrap();
    let want = model.ll_many(&cands.iter().map(|c| ("我們", c.as_str())).collect::<Vec<_>>()).unwrap();
    let l = &with_ctx[2];
    let from = l.find("\"ll\": [").unwrap() + 7;
    let got: Vec<f64> = l[from..from + l[from..].find(']').unwrap()].split(", ").map(|x| x.parse().unwrap()).collect();
    assert_eq!(got, want, "a Han prefix is the model's context");
    // numbers only: no candidate text in the file
    assert!(plain.iter().all(|l| l.is_ascii()));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The holdout never gets a per-candidate record (it is what alpha and tau are tuned on), and alpha / tau are refused under
/// n-gram settings other than the tuned ones. Each refusal comes before any model or row is read.
#[test]
fn refusals_before_anything_is_read() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("refuse", Path::new(&lm));
    let o = run(&["--lm", &lm, "--profile", "chat", "--set", "holdout", "--tinylm", "no-such.sjtl", "--tinylm-scores", "x.jsonl"]);
    assert!(!o.status.success() && text(&o.stderr).contains("holdout"), "{}", text(&o.stderr));
    let rows = dir.join("rows.txt");
    std::fs::write(&rows, "|你好|ㄋㄧˇ ㄏㄠˇ\n").unwrap();
    for flag in ["--no-demote", "--no-classes"] {
        let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", &sjtl, flag]);
        assert!(!o.status.success() && text(&o.stderr).contains(".sjtl") && o.stdout.is_empty(), "{flag}: {}", text(&o.stderr));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The synthetic version 3 toy (eval/golden/tinylm-tiny/tiny-int8-v3.sjtl) with the hash of `lm` and, for both profiles, alpha 100 /
/// tau infinite / delta 0 (its LLs decide: rows move) at level `moving` (0 conservative, 1 standard, 2 aggressive) and alpha 0
/// (the n-gram first always stays) at the other two. Offsets: docs/spec/semantic-rerank.md §2.1.
fn v3_with_moving(dir: &Path, lm: &Path, moving: u32) -> String {
    let mut b = std::fs::read(root().join("eval/golden/tinylm-tiny/tiny-int8-v3.sjtl")).unwrap();
    b[HASH_AT..HASH_AT + 32].copy_from_slice(&sha_bytes(lm));
    // (alpha, tau, delta offsets, level): chat and formal standard, chat conservative / aggressive, formal conservative / aggressive
    for (a, t, d, level) in [(36, 44, 100, 1), (52, 60, 108, 1), (116, 124, 132, 0), (140, 148, 156, 2), (164, 172, 180, 0), (188, 196, 204, 2)] {
        let alpha: f64 = if level == moving { 100.0 } else { 0.0 };
        b[a..a + 8].copy_from_slice(&alpha.to_le_bytes());
        b[t..t + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
        b[d..d + 8].copy_from_slice(&0f64.to_le_bytes());
    }
    let p = dir.join(format!("v3-{moving}.sjtl"));
    std::fs::write(&p, b).unwrap();
    p.to_string_lossy().into_owned()
}

/// The `top1_sha256` of a successful run's summary line.
fn top1_sha(o: &Output) -> String {
    assert!(o.status.success(), "{}", text(&o.stderr));
    let line = text(&o.stdout);
    line[line.find("'top1_sha256': '").expect("summary line") + 16..].chars().take(64).collect()
}

/// Rerank strength (docs/spec/semantic-rerank.md §9): `--rerank-level` picks the file's set of that level. With the moving set at one level only, that
/// level changes the chosen candidates (top1 hash differs from the n-gram run) and the other two give exactly the n-gram run,
/// in both profiles.
#[test]
fn rerank_level_uses_that_levels_set() {
    let lm = lm_path();
    let (dir, _) = tmp_with_sjtl("level", Path::new(&lm));
    let names = ["conservative", "standard", "aggressive"];
    for profile in ["chat", "formal"] {
        let base = ["--lm", lm.as_str(), "--profile", profile, "--dev", "40"];
        let ngram = top1_sha(&run(&base));
        for moving in [0u32, 2] {
            let sjtl = v3_with_moving(&dir, Path::new(&lm), moving);
            for (level, name) in names.iter().enumerate() {
                let sha = top1_sha(&run(&[&base[..], &["--tinylm", &sjtl, "--rerank-level", name]].concat()));
                assert_eq!(sha == ngram, level as u32 != moving, "{profile}: moving set at {moving}, --rerank-level {name}");
            }
        }
        // the default is standard
        let sjtl = v3_with_moving(&dir, Path::new(&lm), 1);
        assert_ne!(top1_sha(&run(&[&base[..], &["--tinylm", &sjtl]].concat())), ngram, "{profile}: default standard");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// docs/spec/semantic-rerank.md §9 and §10: a level other than standard on a version 1 or 2 file exits with 2 and says why, before any row;
/// standard on it runs. Without `--tinylm`, or with an unknown name, it is an error too.
#[test]
fn rerank_level_refusals() {
    let lm = lm_path();
    let (dir, v1) = tmp_with_sjtl("level-refuse", Path::new(&lm));
    let base = ["--lm", lm.as_str(), "--profile", "chat", "--dev", "1"];
    for name in ["conservative", "aggressive"] {
        let o = run(&[&base[..], &["--tinylm", &v1, "--rerank-level", name]].concat());
        assert_eq!(o.status.code(), Some(2), "{name}: {}", text(&o.stderr));
        assert!(text(&o.stderr).contains("--rerank-level") && text(&o.stderr).contains("version") && o.stdout.is_empty());
    }
    // any level without --tinylm, standard included: it would silently measure the n-gram alone
    for name in ["conservative", "standard", "aggressive"] {
        let o = run(&[&base[..], &["--rerank-level", name]].concat());
        assert!(!o.status.success() && text(&o.stderr).contains("needs --tinylm") && o.stdout.is_empty(), "{name}: {}", text(&o.stderr));
    }
    let o = run(&[&base[..], &["--tinylm", &v1, "--rerank-level", "standard"]].concat());
    assert!(o.status.success(), "{}", text(&o.stderr));
    let o = run(&[&base[..], &["--tinylm", &v1, "--rerank-level", "bold"]].concat());
    assert!(!o.status.success() && text(&o.stderr).contains("--rerank-level") && o.stdout.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The numbers of `"key": [a, b, ...]` in one `--tinylm-scores` line.
fn list_of(line: &str, key: &str) -> Vec<f64> {
    let at = line.find(&format!("\"{key}\": [")).unwrap() + key.len() + 5;
    let end = at + line[at..].find(']').unwrap();
    line[at..end].split(", ").map(|x| x.parse().unwrap()).collect()
}

/// The two additions for the error-bucket analysis. `--dump-words` has, per row, rank 0 (the gold split) and then one line per `--dump` line, same
/// rows and ranks in the same order, whose words concatenate to that line's sentence. `--tinylm-scores` has `"c"`, the 0-based index
/// the rerank chose: `core::tinylm::pick` over the line's own `ng` and `ll`, and the sentence the run's rowstats judged (rank c + 1 of the dump).
#[test]
fn dump_words_align_with_dump_and_c_is_the_chosen_index() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("words", Path::new(&lm));
    let rows = dir.join("rows.txt");
    let src = std::fs::read_to_string(root().join("eval/dev/homophones.txt")).unwrap();
    std::fs::write(&rows, src.lines().filter(|l| l.split('|').count() == 3).take(40).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let (dump, words, scores, stats) = (p("d.tsv"), p("w.tsv"), p("s.jsonl"), p("r.tsv"));
    let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", &sjtl, "--dump", &dump, "--dump-words", &words,
        "--tinylm-scores", &scores, "--rowstats", &stats]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let (dump, words) = (std::fs::read_to_string(&dump).unwrap(), std::fs::read_to_string(&words).unwrap());
    let w: Vec<Vec<&str>> = words.lines().map(|l| l.splitn(3, '\t').collect()).collect();
    let mut at = 0;
    let (mut nrows, mut rerank_moved, mut multi) = (0, 0, false);
    let scores = std::fs::read_to_string(&scores).unwrap();
    let stats = std::fs::read_to_string(&stats).unwrap();
    let len = core::eval::Lenient::parse(&std::fs::read_to_string(root().join("eval/variants.tsv")).unwrap()).unwrap();
    let gold: Vec<String> = std::fs::read_to_string(&rows).unwrap().lines().map(|l| l.split('|').nth(1).unwrap().to_string()).collect();
    let (a, t, d) = core::tinylm::TinyLm::load(Path::new(&sjtl)).unwrap().alpha_tau_delta(core::lm::Profile::Chat);
    for (i, (sline, stat)) in scores.lines().zip(stats.lines()).enumerate() {
        assert_eq!(w[at][..2], [(i + 1).to_string(), "0".to_string()], "rank 0 first");
        at += 1;
        let cands: Vec<Vec<&str>> = dump.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f[0] == (i + 1).to_string()).collect();
        for (r, f) in cands.iter().enumerate() {
            assert_eq!(w[at][..2], [f[0].to_string(), f[1].to_string()], "rank {}", r + 1);
            assert_eq!(w[at][2].split(' ').collect::<String>(), f[2], "the words of a rank make its sentence");
            multi |= w[at][2].contains(' ');
            at += 1;
        }
        let c = sline[sline.find("\"c\": ").unwrap() + 5..].split(|ch| ch == ',' || ch == '}').next().unwrap().parse::<usize>().unwrap();
        // A row has `ll` only when the rerank ran (two or more candidates, none longer than the model's context); otherwise c is 0.
        if sline.contains("\"ll\": [") {
            assert_eq!(c, core::tinylm::pick(&list_of(sline, "ng"), &list_of(sline, "ll"), a, t, d), "row {}", i + 1);
        } else {
            assert_eq!(c, 0, "row {}: no ll means the rerank did not run, so c must be 0", i + 1);
        }
        let ok = len.apply(cands[c][2]) == len.apply(&gold[i]);
        assert_eq!(stat.split('\t').nth(1).unwrap(), if ok { "1" } else { "0" }, "row {}: rank c + 1 is the sentence the run judged", i + 1);
        rerank_moved += (c != 0) as usize;
        nrows += 1;
    }
    assert_eq!((nrows, at), (40, w.len()), "every row and every word line accounted for");
    assert!(multi, "words are separated by a space");
    assert!(rerank_moved > 0, "the toy model moves at least one row, or the c check proves nothing about c != 0");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The holdout never gets sentences in a file: `--dump-words` is refused there like `--dump`.
#[test]
fn dump_words_refused_with_holdout() {
    let o = run(&["--lm", &lm_path(), "--profile", "chat", "--set", "holdout", "--dump-words", "x.tsv"]);
    assert!(!o.status.success() && text(&o.stderr).contains("holdout"), "{}", text(&o.stderr));
}

/// The summary line records a non-standard level (`+rl:<level>`, after `+tl:`) so a tool comparing the whole setting tag sees a run
/// that is not the shipping setting; standard (given or default) leaves the line as before.
#[test]
fn summary_line_records_a_non_standard_level() {
    let lm = lm_path();
    let (dir, _) = tmp_with_sjtl("level-tag", Path::new(&lm));
    let sjtl = v3_with_moving(&dir, Path::new(&lm), 1);
    let base = ["--lm", lm.as_str(), "--profile", "chat", "--dev", "5", "--tinylm", sjtl.as_str()];
    let head = |extra: &[&str]| {
        let o = run(&[&base[..], extra].concat());
        assert!(o.status.success(), "{}", text(&o.stderr));
        text(&o.stdout).split("  {").next().unwrap().to_string()
    };
    let plain = head(&[]);
    assert!(plain.contains("+tl:") && !plain.contains("+rl:"), "{plain}");
    assert_eq!(head(&["--rerank-level", "standard"]), plain);
    for name in ["conservative", "aggressive"] {
        // `+rl:` stays after `+tl:`; the reading term's marks `+rd+rx:<sha8>+rm+rn` end every tag (docs/spec/decoder.md §5)
        assert_eq!(head(&["--rerank-level", name]), plain.replacen("+rd+rx:", &format!("+rl:{name}+rd+rx:"), 1));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `--tinylm-scores-topk N` (research): at N 8 every output file is byte for byte that of a run without the option,
/// and at N 16 the first 8 `ll` of each row are those of the N 8 run (the pick `c` and the rowstats unchanged), the row gaining the
/// `ll` of candidates 9..16. A value below 8 is refused, and so is the option without `--tinylm-scores`.
#[test]
fn scores_topk_extends_ll_and_changes_nothing_else() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("topk", Path::new(&lm));
    let rows = dir.join("rows.txt");
    let src = std::fs::read_to_string(root().join("eval/dev/homophones.txt")).unwrap();
    std::fs::write(&rows, src.lines().filter(|l| l.split('|').count() == 3).take(40).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let run_with = |tag: &str, topk: Option<&str>| {
        let (d, w, s, r) = (p(&format!("{tag}-d")), p(&format!("{tag}-w")), p(&format!("{tag}-s")), p(&format!("{tag}-r")));
        let mut a = vec!["--lm", &lm, "--profile", "chat", "--context", "--rows", rows.to_str().unwrap(), "--tinylm", &sjtl, "--dump", &d,
            "--dump-words", &w, "--tinylm-scores", &s, "--rowstats", &r];
        if let Some(n) = topk {
            a.extend(["--tinylm-scores-topk", n]);
        }
        let o = run(&a);
        assert!(o.status.success(), "{}", text(&o.stderr));
        let f = |x: &str| std::fs::read(x).unwrap();
        (f(&d), f(&w), f(&s), f(&r), o.stdout)
    };
    let base = run_with("base", None);
    assert_eq!(base, run_with("n8", Some("8")), "N 8 is byte for byte the run without the option");
    let n16 = run_with("n16", Some("16"));
    assert_eq!((&base.0, &base.1, &base.3, &base.4), (&n16.0, &n16.1, &n16.3, &n16.4), "dump, words, rowstats and summary are unchanged");
    let (mut longer, mut rows_n) = (0, 0);
    for (a, b) in text(&base.2).lines().zip(text(&n16.2).lines()) {
        rows_n += 1;
        assert_eq!(a.contains("\"ll\": ["), b.contains("\"ll\": ["));
        if !a.contains("\"ll\": [") {
            assert_eq!(a, b);
            continue;
        }
        let (la, lb) = (list_of(a, "ll"), list_of(b, "ll"));
        assert_eq!(la.len(), 8.min(list_of(a, "ng").len()));
        assert_eq!(la.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), lb[..la.len()].iter().map(|x| x.to_bits()).collect::<Vec<_>>());
        for k in ["i", "n", "ng", "ok", "ed", "glen", "c"] {
            assert_eq!(a.split(&format!("\"{k}\": ")).nth(1).unwrap().split(", \"").next(), b.split(&format!("\"{k}\": ")).nth(1).unwrap().split(", \"").next());
        }
        longer += (lb.len() > la.len()) as usize;
    }
    assert_eq!(rows_n, 40);
    assert!(longer > 0, "some row has a 9th candidate, or the check proves nothing");
    // The extra `ll` are those of `TinyLm::rerank_ll`'s rule: ll_many of (k, candidate) with k = the context key, SENTINEL (no Han
    // character before the cursor) being the empty k. Computed here by calling ll_many directly, in the same block of 8 as the CLI.
    let tl = core::tinylm::TinyLm::load(Path::new(&sjtl)).unwrap();
    let dump = text(&n16.0);
    let ctxs: Vec<String> = std::fs::read_to_string(&rows).unwrap().lines().map(|l| l.split('|').next().unwrap().to_string()).collect();
    let (mut checked, mut empty_k) = (0, 0);
    for (i, line) in text(&n16.2).lines().enumerate() {
        if !line.contains("\"ll\": [") {
            continue;
        }
        let cands: Vec<&str> = dump.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f[0] == (i + 1).to_string()).map(|f| f[2]).collect();
        let key = core::learn::context_key(&ctxs[i]);
        empty_k += (key == core::learn::SENTINEL) as usize;
        let k = if key == core::learn::SENTINEL { "" } else { key.as_str() };
        let items: Vec<(&str, &str)> = cands.iter().skip(8).take(8).map(|c| (k, *c)).collect();
        let want = if items.is_empty() { vec![] } else { tl.ll_many(&items).unwrap() };
        let got = list_of(line, "ll");
        assert_eq!(got[8..].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), "row {}", i + 1);
        checked += want.len();
    }
    assert!(checked > 0 && empty_k > 0, "extra candidates were compared, with an empty context among them");
    for bad in [&["--tinylm-scores-topk", "7"][..], &["--tinylm-scores-topk", "x"]] {
        let mut a = vec!["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", &sjtl, "--tinylm-scores", "/dev/null"];
        a.extend(bad);
        assert!(!run(&a).status.success());
    }
    for n in ["8", "16"] {   // given at all, any value, without --tinylm-scores
        let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--tinylm", &sjtl, "--tinylm-scores-topk", n]);
        assert!(!o.status.success() && text(&o.stderr).contains("--tinylm-scores"), "topk {n}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The version 1 toy bytes `b` as version 4 (`left` None) or version 5 declaring the left-context length `left`
/// (docs/spec/semantic-rerank.md §5.2): both deltas 0, the standard triples for every level, an all-zero side file hash, then L.
fn upgraded(b: &[u8], left: Option<u32>) -> Vec<u8> {
    let triple = |at: usize| [&b[at..at + 16], &0f64.to_le_bytes()[..]].concat();
    let (chat, formal) = (triple(36), triple(52));
    let mut h = [&b[..100], &[0; 16][..], &chat, &chat, &formal, &formal, &[0; 32][..]].concat();
    let version: u32 = if let Some(l) = left { h.extend_from_slice(&l.to_le_bytes()); 5 } else { 4 };
    h[7] = b'0' + version as u8;
    h[8..12].copy_from_slice(&version.to_le_bytes());
    [h.as_slice(), &b[100..]].concat()
}

/// docs/spec/semantic-rerank.md §5.2: with `--context` the CLI keys a model declaring L = 8 like the engine
/// (`TinyLm::key_for`: the last 8 characters of the row's context as they are, the display before the one stretch being empty), and
/// the same model as version 4 with the context key as before.
#[test]
fn a_declared_left_length_keys_cli_rows_like_the_engine() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("v5", Path::new(&lm));
    let v1 = std::fs::read(&sjtl).unwrap();
    let rows = dir.join("rows.txt");
    let ctxs = ["昨天我們去看了Joe的表演，", "我們"];
    std::fs::write(&rows, ctxs.iter().map(|c| format!("{c}|你好嗎|ㄋㄧˇ ㄏㄠˇ ㄇㄚ˙\n")).collect::<String>()).unwrap();
    let dump = dir.join("ctx.dump");
    let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--context", "--dump", dump.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let dump = std::fs::read_to_string(&dump).unwrap();
    let cands = |row: &str| -> Vec<String> {
        dump.lines().filter_map(|l| { let f: Vec<&str> = l.split('\t').collect(); (f[0] == row && f[1].parse::<usize>().unwrap() <= 8).then(|| f[2].to_string()) }).collect()
    };
    for (left, keys) in [(Some(8), ["了Joe的表演，", "我們"]), (None, ["", "我們"])] {
        let file = dir.join(format!("m{}.sjtl", left.unwrap_or(0)));
        std::fs::write(&file, upgraded(&v1, left)).unwrap();
        let out = dir.join("s.jsonl");
        let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--context", "--tinylm", file.to_str().unwrap(),
            "--tinylm-scores", out.to_str().unwrap()]);
        assert!(o.status.success(), "{}", text(&o.stderr));
        let model = core::tinylm::TinyLm::load(&file).unwrap();
        assert_eq!(model.left_len(), left.map(|l| l as usize));
        for (i, line) in std::fs::read_to_string(&out).unwrap().lines().enumerate() {
            let c = cands(&(i + 1).to_string());
            let want = model.ll_many(&c.iter().map(|c| (keys[i], c.as_str())).collect::<Vec<_>>()).unwrap();
            assert_eq!(list_of(line, "ll"), want, "L {left:?}, row {}", i + 1);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// docs/spec/semantic-rerank.md §5.2 (sep-longkey): with `--context` the CLI keys a boundary-format model (SJTL0006) with `TinyLm::key_for_len`
/// of the row's context and the longest candidate of the row's pool, the one function the engine calls, and the summary line says `+sep:K`
/// (only for such a model).
#[test]
fn a_boundary_model_keys_cli_rows_with_key_for_len() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("v6", Path::new(&lm));
    let v5file = dir.join("m5.sjtl");
    std::fs::write(&v5file, upgraded(&std::fs::read(&sjtl).unwrap(), Some(8))).unwrap();
    let mut b = std::fs::read(root().join("eval/golden/tinylm-tiny/tiny-int8-v6.sjtl")).unwrap();
    b[HASH_AT..HASH_AT + 32].copy_from_slice(&sha_bytes(Path::new(&lm)));
    b[212..244].fill(0); // tuned without a side file (the CLI loads none here)
    let v6file = dir.join("m6.sjtl");
    std::fs::write(&v6file, b).unwrap();
    let rows = dir.join("rows.txt");
    let ctxs = ["昨天我們去看了Joe的表演，", "我們都說，你好嗎？他說：", "", "我們"];
    std::fs::write(&rows, ctxs.iter().map(|c| format!("{c}|你好嗎|ㄋㄧˇ ㄏㄠˇ ㄇㄚ˙\n")).collect::<String>()).unwrap();
    let dump = dir.join("ctx.dump");
    let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--context", "--dump", dump.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let dump = std::fs::read_to_string(&dump).unwrap();
    let cands = |row: &str| -> Vec<String> {
        dump.lines().filter_map(|l| { let f: Vec<&str> = l.split('\t').collect(); (f[0] == row && f[1].parse::<usize>().unwrap() <= 8).then(|| f[2].to_string()) }).collect()
    };
    let out = dir.join("s.jsonl");
    let o = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--context", "--tinylm", v6file.to_str().unwrap(),
        "--tinylm-scores", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert!(text(&o.stdout).contains("+sep:4"), "{}", text(&o.stdout));
    let o5 = run(&["--lm", &lm, "--profile", "chat", "--rows", rows.to_str().unwrap(), "--context", "--tinylm", v5file.to_str().unwrap()]);
    assert!(o5.status.success() && !text(&o5.stdout).contains("+sep:"), "{}", text(&o5.stdout));
    let model = core::tinylm::TinyLm::load(&v6file).unwrap();
    assert_eq!(model.boundary_k(), Some(4));
    let mut sep_rows = 0;
    for (i, line) in std::fs::read_to_string(&out).unwrap().lines().enumerate() {
        let c = cands(&(i + 1).to_string());
        let key = model.key_for_len(ctxs[i], c.iter().map(|s| s.chars().count()).max().unwrap());
        sep_rows += key.contains('\0') as usize;
        let want = model.ll_many(&c.iter().map(|c| (key.as_str(), c.as_str())).collect::<Vec<_>>()).unwrap();
        assert_eq!(list_of(line, "ll"), want, "row {}", i + 1);
    }
    assert!(sep_rows >= 1, "the rows must reach a key with [SEP]");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Verifies that `stderr` has a `tinylm: rerank n=...` line matching both `tools/bench.py`'s `RERANK` regex and
/// `scripts/ci/latency_gate.py`'s `RERANK` regex, returning `(n, rows_kept_first)`.
fn parse_and_assert_rerank_stderr_line(stderr: &str) -> (usize, usize) {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let float_chars = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let rss_val = |s: &str| s == "None" || (s.starts_with("Some(") && s.ends_with(')') && digits(&s[5..s.len() - 1]));

    let line = stderr
        .lines()
        .find(|l| l.starts_with("tinylm: rerank n="))
        .unwrap_or_else(|| panic!("missing `tinylm: rerank n=...` line in stderr:\n{stderr}"));

    let rest = line.strip_prefix("tinylm: rerank n=").unwrap();
    let (n_str, rest) = rest.split_once(" p50=").unwrap_or_else(|| panic!("bad p50 in {line:?}"));
    assert!(digits(n_str), "bad n in {line:?}");
    let (p50_str, rest) = rest.split_once(" ms p95=").unwrap_or_else(|| panic!("bad p95 in {line:?}"));
    assert!(float_chars(p50_str), "bad p50 float in {line:?}");
    let (p95_str, rest) = rest
        .split_once(" ms; rows kept first (candidate over the context) ")
        .unwrap_or_else(|| panic!("bad rows kept first in {line:?}"));
    assert!(float_chars(p95_str), "bad p95 float in {line:?}");
    let (long_str, rest) = rest.split_once("; load ").unwrap_or_else(|| panic!("bad load in {line:?}"));
    assert!(digits(long_str), "bad long count in {line:?}");
    let (load_str, rest) = rest.split_once(" ms, rss ").unwrap_or_else(|| panic!("bad rss in {line:?}"));
    assert!(digits(load_str), "bad load ms in {line:?}");
    let (rss_a, rest) = rest.split_once(" -> ").unwrap_or_else(|| panic!("bad rss arrow in {line:?}"));
    assert!(rss_val(rss_a), "bad rss_before in {line:?}");
    let (rss_b, _tail) = rest.split_once(" KiB").unwrap_or_else(|| panic!("bad KiB in {line:?}"));
    assert!(rss_val(rss_b), "bad rss_after in {line:?}");
    (n_str.parse().unwrap(), long_str.parse().unwrap())
}

/// docs/spec/semantic-rerank.md §9: `--tinylm-scores` forces full `"ll"` output on confident rows (`ng[0] - ng[1] >= tau`) without
/// printing `tinylm: rerank skipped=`; normal mode skips those confident rows (excluding `n < 2` and `TooLong`), prints a separate
/// `tinylm: rerank skipped=<N>` line, and keeps `tinylm: rerank n=...` compatible with both `latency_gate.py` and `tools/bench.py`.
#[test]
fn scores_keeps_ll_on_confident_rows_and_normal_mode_reports_skipped() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("skip-cli", Path::new(&lm));
    let tau = core::tinylm::TinyLm::load(Path::new(&sjtl)).unwrap().alpha_tau_delta(core::lm::Profile::Chat).1;

    let rows = dir.join("rows.txt");
    let src = std::fs::read_to_string(root().join("eval/dev/homophones.txt")).unwrap();
    let mut text_rows: Vec<String> = src.lines().filter(|l| l.split('|').count() == 3).take(40).map(String::from).collect();
    // Add an n < 2 row (single lexicon candidate) and a TooLong row (> 63 chars).
    text_rows.push("|蔔|ㄅㄛ˙".to_string());
    text_rows.push(format!("|{}|{}", "你好".repeat(32), vec!["ㄋㄧˇ ㄏㄠˇ"; 32].join(" ")));
    std::fs::write(&rows, text_rows.join("\n") + "\n").unwrap();

    let scores_file = dir.join("scores.jsonl");
    let o_scores = run(&[
        "--lm", &lm,
        "--profile", "chat",
        "--rows", rows.to_str().unwrap(),
        "--tinylm", &sjtl,
        "--tinylm-scores", scores_file.to_str().unwrap(),
        "--threads", "1",
    ]);
    assert!(o_scores.status.success(), "{}", text(&o_scores.stderr));
    assert!(
        !text(&o_scores.stderr).contains("tinylm: rerank skipped="),
        "scores mode must not print skipped line: {}",
        text(&o_scores.stderr)
    );

    let mut confident_rows = 0usize;
    let mut non_confident_rows = 0usize;
    let mut n_lt_2_rows = 0usize;
    let mut too_long_rows = 0usize;
    for line in std::fs::read_to_string(&scores_file).unwrap().lines() {
        let ng = list_of(line, "ng");
        let has_ll = line.contains("\"ll\": [");
        if ng.len() < 2 {
            assert!(!has_ll, "n < 2 must have no ll: {line}");
            n_lt_2_rows += 1;
        } else if !has_ll {
            too_long_rows += 1;
        } else {
            let ll = list_of(line, "ll");
            assert_eq!(ll.len(), ng.len().min(8), "confident and non-confident rows keep full ll: {line}");
            if ng[0] - ng[1] >= tau {
                confident_rows += 1;
            } else {
                non_confident_rows += 1;
            }
        }
    }
    assert!(confident_rows > 0, "need at least one confident row");
    assert!(non_confident_rows > 0, "need at least one non-confident row");
    assert!(n_lt_2_rows >= 1, "need at least one n < 2 row");
    assert!(too_long_rows >= 1, "need at least one TooLong row");

    let o_norm = run(&[
        "--lm", &lm,
        "--profile", "chat",
        "--rows", rows.to_str().unwrap(),
        "--tinylm", &sjtl,
        "--threads", "1",
    ]);
    assert!(o_norm.status.success(), "{}", text(&o_norm.stderr));
    assert_eq!(o_norm.stdout, o_scores.stdout, "normal mode summary matches --tinylm-scores");
    let stderr = text(&o_norm.stderr);
    let want_skip_line = format!("tinylm: rerank skipped={confident_rows}");
    assert!(
        stderr.lines().any(|l| l == want_skip_line),
        "expected standalone `{want_skip_line}` in stderr:\n{stderr}"
    );
    let (n, long_kept) = parse_and_assert_rerank_stderr_line(&stderr);
    assert_eq!(n, non_confident_rows, "latency n must count only non-skipped evaluated rows");
    assert_eq!(long_kept, too_long_rows, "TooLong count must be preserved");
    std::fs::remove_dir_all(dir).unwrap();
}

/// docs/spec/semantic-rerank.md §9: when all multi-candidate non-TooLong rows are skipped (`rerank.is_empty()`), normal mode exits 0,
/// still prints `tinylm: rerank skipped=<N>`, and does not print an empty `tinylm: rerank n=0` line.
#[test]
fn all_confident_rows_exit_zero_and_print_skipped_without_empty_latency_line() {
    let lm = lm_path();
    let (dir, sjtl) = tmp_with_sjtl("all-skip", Path::new(&lm));
    let mut b = std::fs::read(&sjtl).unwrap();
    for at in [44, 60] {
        b[at..at + 8].copy_from_slice(&0.0f64.to_le_bytes());
    }
    let tau0_sjtl = dir.join("tau0.sjtl");
    std::fs::write(&tau0_sjtl, b).unwrap();

    let rows = dir.join("rows.txt");
    std::fs::write(&rows, "|你好|ㄋㄧˇ ㄏㄠˇ\n|我們|ㄨㄛˇ ㄇㄣˊ\n|今天|ㄐㄧㄣ ㄊㄧㄢ\n").unwrap();

    let o = run(&[
        "--lm", &lm,
        "--profile", "chat",
        "--rows", rows.to_str().unwrap(),
        "--tinylm", tau0_sjtl.to_str().unwrap(),
        "--threads", "1",
    ]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let stderr = text(&o.stderr);
    assert!(stderr.lines().any(|l| l == "tinylm: rerank skipped=3"), "stderr:\n{stderr}");
    assert!(!stderr.contains("tinylm: rerank n="), "must not print empty latency line:\n{stderr}");
    std::fs::remove_dir_all(dir).unwrap();
}
