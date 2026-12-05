//! The reading term of the n-gram decoder (docs/spec/decoder.md §5; it is the CLI's default now, `--no-reading-decode` leaves it out). With the
//! option the CLI is what main printed before the term existed: the summary lines of eight settings (chat and formal, with and without `--tinylm`, on
//! dev302 and typing76 of eval/bench/suite-v1, `--context --packs acg`) and the dump of the four n-gram ones are pinned to what origin/main 533a029d printed
//! (recorded 2026-11-01; Mac arm64, data/lm as in data/*.sha256). By default every tag ends `+rd+rx:<sha8 of data/lexicon/std-exempt.tsv>+rm+rn`, a public row's
//! decoder first changes and the scores file's `ng` is the decoder's score with the term in it.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

const NEEDS: &str = "data/lm/ (bigram.sjlm, classes.sjc, kn.sjkn, trigram.sjt3, trigram-chat.sjt3, tinylm.sjtl) is needed: see tests/golden.rs and data/*.sha256";

fn run(args: &[&str]) -> Output {
    assert!(root().join("data/lm/tinylm.sjtl").exists(), "{NEEDS}");
    Command::new(env!("CARGO_BIN_EXE_shanjie-eval")).args(args).current_dir(root()).output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8(b.to_vec()).unwrap()
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("shanjie-cli-reading-decode-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// (profile, with --tinylm, set, n, top1, oracle@64, top1_sha256) of the binary before the option existed. The four rows with `--tinylm` are the numbers of the
/// 會意 SJ-SR-8-15M file, taken again on 2026-11-06 (the file changed the small model's picks; chat has no `--colloquial-core` here): they are the
/// `--no-reading-decode` run of this binary, equal to the same run of main's binary built before SR-TW (the decoder is untouched), and the same lines with the reading
/// term on (the next test). The chat dev302 and typing76 rows were 265 and 74, the formal ones 271 and 74 with the 會意 SJ-SR-7-15M file.
/// Taken again on 2026-11-23 with the 會意 SJ-SR-10-31M file (`target/release/shanjie-eval --lm data/lm/bigram.sjlm --profile P --context --packs acg --rows
/// eval/bench/suite-v1/<set>.txt --tinylm data/lm/tinylm.sjtl --no-reading-decode --no-recur --no-tone3`): the four lines are byte for byte those of main's binary
/// (0729130c, before the model switch) on the same file. With the 會意 SJ-SR-8-15M file they were chat 267 and 74, formal 280 and 74 (`59429922…`, `18cc1a1c…`,
/// `c45111c8…`, `c6f729c3…`). With the new file one of them is not the default's line: `FORMAL_TYPING76_DEFAULT`.
// The two rerank-on dev302 rows moved with the rerank-protect list (data/lexicon/rerank-protect.tsv, 2026-11-10), not with the reading term: the mask keeps
// 祭出 (row 156, both profiles) and 改期 (row 138, formal), so chat 266 -> 267 and formal 278 -> 280; `--no-reading-decode` and the default still print the same line.
// The four dev302 rows moved again on 2026-12-04 with the lex-1204 manual words (拭鏡布 is now in the pool of rows 275 and 300, oracle@64 300 -> 302, and first at
// both rows except formal without the small model, whose n-gram keeps 試鏡布 first at row 300, 拭鏡布 second): chat 249 -> 251 and 268 -> 270, formal 260 -> 261 and 289 -> 291
// (old top1_sha256 `3f8a405f…`, `f0b64d70…`, `3c6f177c…`, `f509beec…`; oracle@64 was 300 in all four).
const BEFORE: [(&str, bool, &str, usize, usize, usize, &str); 8] = [
    ("chat", false, "dev302", 302, 251, 302, "c28146c23c603af6a1d02cba1493ef9e5dde51050f6db101e1c72c1d7c7605be"),
    ("chat", false, "typing76", 76, 70, 75, "0b9e970b7ed1c0897711257c45ceb0e6dc7c9d8458fc3747a46d96ee752deed9"),
    ("chat", true, "dev302", 302, 270, 302, "1dfbf98637ee7864038c64eaa20992fc5576b19695d3b487e8fa8c8008080ba1"),
    ("chat", true, "typing76", 76, 74, 75, "18cc1a1c71f6096a1383168226abdd8539043a3b30739adb679e749c455defd2"),
    ("formal", false, "dev302", 302, 261, 302, "6fa7d20e6c865e3a859c8963529c59c9addc977b1c11d70c6a6996631f3303b8"),
    ("formal", false, "typing76", 76, 69, 75, "0d5dbcbb7f2913a8f8a98c6cb30a7ad0d75791f9ac6966fa63c58d7828c306a9"),
    ("formal", true, "dev302", 302, 291, 302, "130637405986eb8ef5ee8966c6968b17f9837c78bc0b04fef7455a17d1075b53"),
    ("formal", true, "typing76", 76, 73, 75, "2436f17667ba734e63f5787fc1a43e120922814265916dbfd7479afb59790864"),
];

/// The default's `top1_sha256` of formal typing76 with `--tinylm` (top1 74): the one setting of `BEFORE` whose default line is not the `--no-reading-decode` one
/// with the 會意 SJ-SR-10-31M file. Without the reading term the rerank takes row 65 to 我把向量資料庫夾好了 (rank 2); with it the choice is 架好了 (rank 1).
/// `--no-reading-decode` alone gives the 夾好了 line; `--no-recur` alone and `--no-tone3` alone change nothing (measured 2026-11-23 with `--picks`).
const FORMAL_TYPING76_DEFAULT: &str = "c6f729c37ffc6096151ab4acdbfd8f55457b6045cb5ea9e8186da7ba57dc8e9d";

/// sha256 of the `--dump` file (all 64 candidates and their path scores) of the n-gram-only runs before the option existed.
const DUMP_BEFORE: [(&str, &str, &str); 4] = [
    // Both dev302 dumps remade when 部署 got its ㄕㄨˇ reading (docs/spec/lexicon-and-packs.md §2.9; was 0ee1bb92… chat, aab77cf7… formal)
    // and again when names-next added 臺北車站 to data/lexicon/names-add.tsv (was f62110c0… chat, 6813a594… formal): only row 161
    // (下一站是台北車站) differs, where candidates containing 臺北車站 entered below the first; every first candidate is unchanged.
    // Remade again when the issue #194 words entered overlay-manual.tsv and slang-add.tsv: only rows 93 and 94 differ, in candidates from the 14th on; every first
    // candidate is unchanged (was 1c78649a…, the value origin/main still gives).
    // Remade again when MOEDICT-OUT removed 萌典補詞 from overlay-add.tsv (was 00c70bb6… / cb58ab34… / a10e7e96… / 8cefd23c… on db5b8e06):
    // lower-rank candidates with removed 萌典補詞 words disappeared (and dev302 row 151 老同學 now segments as 老 同學); every first candidate string is unchanged.
    // Remade again when EXTSUPP added the `補詞` rows (CC-CEDICT and zhwiki titles, docs/spec/lexicon-and-packs.md §2.14) to overlay-add.tsv: 13 / 10 / 12 / 10 rows
    // (chat dev302, chat typing76, formal dev302, formal typing76) list other lower-rank candidates; every first candidate (string and score) is unchanged
    // (was e47b4ce5… / 15afc3b6… / c3a14822… / 978db889… on MOEDICT-OUT).
    // Remade again when MOEDICT-BACK put the 萌典補詞 rows back into overlay-add.tsv (docs/spec/lexicon-and-packs.md §2.7; was e92acd95… / aa2cfa1c… / d24d1669… / ccef211f… on main ca702197):
    // the summary pins of this test (n, top1, oracle@64, top1_sha256) did not change, so every first candidate string is unchanged; the dumps differ in lower-rank candidates.
    // Both dev302 dumps remade again for the lex-1204 manual words (was 54645b1f… chat, 94268ab3… formal): only rows 275 and 300 (拭鏡布) differ; the typing76 dumps are unchanged.
    ("chat", "dev302", "f830e5ab38ee0ddb11418d9ee18386a121b0c301507097416db1512a55d02ab6"),
    ("chat", "typing76", "1d3d6ba502957131797bef94714132b36670554bfba282c8f7ca8dfc094b1645"),
    ("formal", "dev302", "082e9020a3172375cdb9ea5d45d930ed72d72b3563520c39beeaffd50eda66ac"),
    ("formal", "typing76", "a70bc5832953874adc5eda2e1160212e19fb048ae2bfc2883dd31fe44916d15e"),
];

fn args<'a>(profile: &'a str, tinylm: bool, rows: &'a str) -> Vec<&'a str> {
    let mut a = vec!["--lm", "data/lm/bigram.sjlm", "--profile", profile, "--context", "--packs", "acg", "--rows", rows];
    if tinylm {
        a.extend(["--tinylm", "data/lm/tinylm.sjtl"]);
    }
    a
}

/// `--no-reading-decode`: the summary line (tag, n, top1, oracle@64, top1_sha256) of eight settings is that of main before the term existed, and (macOS only:
/// the f64 dump values round differently under the Linux libm) so is the dump of four. The tag has no `+rd`, `+rx`, `+rm` or `+rn`. `--no-recur` too: main had
/// no context recurrence term either (docs/spec/decoder.md §4.6), and `--no-word-boost`: nor the word boost (docs/spec/decoder.md §4.8).
#[test]
fn no_reading_decode_is_what_main_printed() {
    let dir = tmp("off");
    for (profile, tinylm, set, n, top1, o64, sha) in BEFORE {
        let rows = format!("eval/bench/suite-v1/{set}.txt");
        let dump = dir.0.join(format!("{profile}-{set}-{tinylm}.dump")).to_string_lossy().into_owned();
        let mut a = args(profile, tinylm, &rows);
        a.extend(["--dump", &dump, "--no-reading-decode", "--no-recur", "--no-tone3", "--no-word-boost"]);
        let o = run(&a);
        assert!(o.status.success(), "{}", text(&o.stderr));
        let line = text(&o.stdout);
        assert!(line.contains(&format!("{{'n': {n}, 'top1': {top1}, 'oracle@64': {o64}, 'top1_sha256': '{sha}'}}")), "{profile} {tinylm} {set}: {line}");
        assert!(!line.contains("+rd") && !line.contains("+rx"), "{line}");
        // macOS only: the dump carries f64 values that the Linux libm rounds differently in the last bit (as in colloquial.rs)
        #[cfg(target_os = "macos")]
        if !tinylm {
            let want = DUMP_BEFORE.iter().find(|d| d.0 == profile && d.1 == set).unwrap().2;
            assert_eq!(core::eval::sha256_hex(&std::fs::read(&dump).unwrap()), want, "{profile} {set}: dump");
        }
    }
}

/// The shipped list's hash, as the tag prints it.
fn exempt_sha8() -> String {
    core::eval::sha256_hex(&std::fs::read(root().join("data/lexicon/std-exempt.tsv")).unwrap())[..8].to_string()
}

/// By default every one of the eight settings ends its tag `+rd+rx:<sha8 of std-exempt.tsv>+rm+rn` (the numbers of these two public sets do not move, formal
/// typing76 with the small model aside, `FORMAL_TYPING76_DEFAULT`: the term acts on other rows, see the next test).
#[test]
fn every_setting_ends_its_tag_with_rd_and_rx() {
    let want = format!("+rd+rx:{}+rm+rn{}+t3c  {{'n': ", exempt_sha8(), cli::common::word_boost_mark());
    for (profile, tinylm, set, _n, _top1, _o64, sha) in BEFORE {
        let rows = format!("eval/bench/suite-v1/{set}.txt");
        let o = run(&args(profile, tinylm, &rows));
        assert!(o.status.success(), "{}", text(&o.stderr));
        let line = text(&o.stdout);
        assert!(line.contains(&want), "{profile} {tinylm} {set}: {line}");
        let sha = if (profile, tinylm, set) == ("formal", true, "typing76") { FORMAL_TYPING76_DEFAULT } else { sha };
        assert!(line.contains(sha), "{profile} {tinylm} {set}: public sets are not moved by the term: {line}");
    }
}

/// The effect on a public row, through the CLI (main's sentence, after wikitune): 以敵偽人員的名字命名 has the decoder first 以狄為… without the term in the written
/// setting (formal; chat has it right already) and the right sentence with it; the scores file's `ng` of the first candidate is the decoder's path score with the term in it, the dump's (not the score without). 搞完這波 (row 37
/// of eval/dev/user-reported.txt) keeps 波 as the first: ㄅㄛ 波 is one of the exempt pairs.
#[test]
fn the_default_decoder_first_carries_the_term_and_ng_is_its_score() {
    let dir = tmp("on");
    let rows = dir.0.join("rows.txt");
    let src = std::fs::read_to_string(root().join("eval/dev/user-reported.txt")).unwrap();
    std::fs::write(&rows, format!("|以敵偽人員的名字命名|ㄧˇ ㄉㄧˊ ㄨㄟˋ ㄖㄣˊ ㄩㄢˊ ㄉㄜ˙ ㄇㄧㄥˊ ㄗˋ ㄇㄧㄥˋ ㄇㄧㄥˊ\n{}\n", src.lines().nth(36).unwrap())).unwrap();
    let rows = rows.to_string_lossy().into_owned();
    let go = |profile: &str, off: bool| {
        let (d, s) = (dir.0.join(format!("{profile}-{off}.dump")).to_string_lossy().into_owned(), dir.0.join(format!("{profile}-{off}.scores")).to_string_lossy().into_owned());
        let mut a = args(profile, true, &rows);
        a.extend(["--dump", &d, "--tinylm-scores", &s]);
        if off {
            a.push("--no-reading-decode");
        }
        let o = run(&a);
        assert!(o.status.success(), "{}", text(&o.stderr));
        let dump = std::fs::read_to_string(d).unwrap();
        let firsts: Vec<(String, f64)> = dump.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f[1] == "1").map(|f| (f[2].to_string(), f[3].parse().unwrap())).collect();
        let scores = std::fs::read_to_string(s).unwrap();
        let ng0: Vec<f64> = scores.lines().map(|l| l.split("\"ng\": [").nth(1).unwrap().split([',', ']']).next().unwrap().parse().unwrap()).collect();
        (firsts, ng0)
    };
    for profile in ["chat", "formal"] {
        let (off, off_ng) = go(profile, true);
        let (on, on_ng) = go(profile, false);
        assert_eq!(off[0].0.starts_with("以狄為"), profile == "formal", "{profile}: premise, without the term {}", off[0].0);
        assert_eq!(on[0].0, "以敵偽人員的名字命名", "{profile}: the term makes the decoder first right");
        assert_eq!((on[0].1, off[0].1), (on_ng[0], off_ng[0]), "{profile}: ng is the decoder's score (with the term, or without)");
        // chat has the right sentence either way, and its words all read standard readings (term 0): the same score; formal's first path changed
        assert_eq!(on[0].1 != off[0].1, profile == "formal", "{profile}: the term is in the score");
        assert_eq!((off[1].0.as_str(), on[1].0.as_str()), ("搞完這波", "搞完這波"), "{profile}: the exempt pair keeps 波");
    }
}

/// The only-reading pairs (tools/std_exempt.py's second rule): ㄏㄞ ㄏㄞ (row 188 of eval/dev/user-reported.txt) is 嗨嗨 for the n-gram decoder alone in both
/// settings. The lexicon scores 嗨's only dictionary reading ㄏㄞ at the floor, so the term charged each 嗨 and the overlay's 咍咍 was first in chat by 3.3
/// (above the rerank's τ, so the semantic correction never saw it); `ㄏㄞ 嗨` in std-exempt.tsv costs nothing. Without the term 咍咍 is not first either
/// (premise: the charge was the cause, not the overlay word alone).
#[test]
fn the_only_dictionary_reading_of_a_character_is_not_charged() {
    let dir = tmp("sole");
    let rows = dir.0.join("rows.txt");
    std::fs::write(&rows, format!("{}\n", std::fs::read_to_string(root().join("eval/dev/user-reported.txt")).unwrap().lines().nth(187).unwrap())).unwrap();
    let rows = rows.to_string_lossy().into_owned();
    for profile in ["chat", "formal"] {
        for off in [false, true] {
            let d = dir.0.join(format!("{profile}-{off}.dump")).to_string_lossy().into_owned();
            let mut a = args(profile, false, &rows);
            a.extend(["--dump", &d]);
            if off {
                a.push("--no-reading-decode");
            }
            let o = run(&a);
            assert!(o.status.success(), "{}", text(&o.stderr));
            let dump = std::fs::read_to_string(d).unwrap();
            assert_eq!(dump.lines().next().unwrap().split('\t').nth(2), Some("嗨嗨"), "{profile}, term off {off}");
        }
    }
}

/// `--reading-table` / `--dump-reading-table` (evaluation only; experiments/reading-counts-b3 in the research repository). The defining property: the table
/// `--dump-reading-table` wrote, read back by `--reading-table`, is the built-in table, so a run with it has the picks (dump, rowstats) and the summary line of a
/// run without the option, but for the tag's `+rt:<sha8 of the file>` after `+rd+rx:...+rm+rn`; without the option the tag has no `+rt` and the other tests above
/// pin the output. Eight settings (chat and formal, with and without `--tinylm`, dev302 and typing76).
#[test]
fn a_reading_table_of_the_built_in_values_changes_nothing() {
    let dir = tmp("table");
    let t0 = dir.0.join("t0.tsv").to_string_lossy().into_owned();
    let o = run(&["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--packs", "acg", "--dump-reading-table", &t0]);
    assert!(o.status.success() && o.stdout.is_empty(), "{}", text(&o.stderr));
    let table = std::fs::read_to_string(&t0).unwrap();
    assert!(table.lines().count() > 1000 && table.lines().all(|l| l.split('\t').count() == 3 && l.split('\t').nth(2).unwrap().parse::<f64>().unwrap() <= 0.0));
    assert_eq!(table.lines().filter(|l| l.starts_with("莎\t")).count(), 2, "莎 reads ㄕㄚ and ㄙㄨㄛ at the same score; both rows are in");
    // the dump does not overwrite
    let o = run(&["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--dump-reading-table", &t0]);
    assert!(!o.status.success() && text(&o.stderr).contains("not overwritten"), "{}", text(&o.stderr));
    let sha8 = core::eval::sha256_hex(table.as_bytes())[..8].to_string();
    for (profile, tinylm, set, _n, _top1, _o64, _sha) in BEFORE {
        let rows = format!("eval/bench/suite-v1/{set}.txt");
        let go = |rt: bool| {
            let stem = format!("{profile}-{tinylm}-{set}-{rt}");
            let (d, r) = (dir.0.join(format!("{stem}.dump")).to_string_lossy().into_owned(), dir.0.join(format!("{stem}.r")).to_string_lossy().into_owned());
            let mut a = args(profile, tinylm, &rows);
            a.extend(["--dump", &d, "--rowstats", &r]);
            if rt {
                a.extend(["--reading-table", &t0]);
            }
            let o = run(&a);
            assert!(o.status.success(), "{}", text(&o.stderr));
            (text(&o.stdout), std::fs::read(d).unwrap(), std::fs::read(r).unwrap())
        };
        let (off, on) = (go(false), go(true));
        assert!(!off.0.contains("+rt") && on.0.contains(&format!("+rd+rx:{}+rm+rn+rt:{sha8}{}+t3c  {{", exempt_sha8(), cli::common::word_boost_mark())), "{}", on.0);
        assert_eq!(on.0.replace(&format!("+rt:{sha8}"), ""), off.0, "{profile} {tinylm} {set}: summary");
        assert!(on.1 == off.1 && on.2 == off.2, "{profile} {tinylm} {set}: dump / rowstats");
    }
}

/// A table that gives every pair t = 0 is a different run (row 127 of eval/dev/user-reported.txt, formal: 比較急 gives its first place to 比較吃), a pair the file
/// lacks reads 0 (the empty file is that table), and a bad file or option stops the run naming the line or the option.
#[test]
fn a_reading_table_is_the_decoders_t_and_a_bad_one_stops_the_run() {
    let dir = tmp("table-bad");
    let t0 = dir.0.join("t0.tsv").to_string_lossy().into_owned();
    let o = run(&["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--packs", "acg", "--dump-reading-table", &t0]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let table = std::fs::read_to_string(&t0).unwrap();
    let src = std::fs::read_to_string(root().join("eval/dev/user-reported.txt")).unwrap();
    let rows = dir.0.join("rows.txt");
    std::fs::write(&rows, format!("{}\n", src.lines().nth(126).unwrap())).unwrap();
    let rows = rows.to_string_lossy().into_owned();
    let write = |name: &str, body: String| {
        let p = dir.0.join(name);
        std::fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    };
    let zero = write("zero.tsv", table.lines().map(|l| format!("{}\t0.0\n", l.rsplit_once('\t').unwrap().0)).collect());
    let empty = write("empty.tsv", String::new());
    let first = |extra: &[&str]| {
        let d = dir.0.join("one.dump").to_string_lossy().into_owned();
        let mut a = args("formal", false, &rows);
        a.extend(["--dump", &d]);
        a.extend(extra);
        let o = run(&a);
        assert!(o.status.success(), "{}", text(&o.stderr));
        std::fs::read_to_string(d).unwrap().lines().find(|l| l.split('\t').nth(1) == Some("1")).unwrap().split('\t').nth(2).unwrap().to_string()
    };
    assert_eq!(first(&[]), "這個代辦還有哪些要做的我認為比較急");
    assert_eq!(first(&["--reading-table", &zero]), "這個代辦還有哪些要做的我認為比較吃");
    assert_eq!(first(&["--reading-table", &empty]), "這個代辦還有哪些要做的我認為比較吃");
    let bad = |name: &str, body: &str, want: &str| {
        let f = write(name, body.to_string());
        let mut a = args("formal", false, &rows);
        a.extend(["--reading-table", &f]);
        let o = run(&a);
        assert!(!o.status.success() && o.stdout.is_empty() && text(&o.stderr).contains(want), "{name}: {}", text(&o.stderr));
    };
    bad("malformed.tsv", "莎\tㄕㄚ\t-1.0\n莎\tㄙㄨㄛ\n", "line 2:");
    bad("unknown-reading.tsv", "莎\tㄕㄚ\t-1.0\n莎\tㄅㄅ\t0\n", "line 2:");
    bad("unknown-char.tsv", "\u{10ffff}\tㄕㄚ\t-1.0\n", "line 1:");
    bad("twice.tsv", "莎\tㄕㄚ\t-1.0\n莎\tㄕㄚ\t-2.0\n", "line 2:");
    for opt in ["--reading-table", "--dump-reading-table"] {
        let o = run(&["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--rows", &rows, "--no-reading-decode", opt, &t0]);
        assert!(!o.status.success() && text(&o.stderr).contains("need the reading term"), "{opt}: {}", text(&o.stderr));
    }
    let o = run(&["--lm", "data/lm/bigram.sjlm", "--profile", "chat", "--rows", &rows, "--reading-table", &t0, "--dump-reading-table", &dir.0.join("x.tsv").to_string_lossy()]);
    assert!(!o.status.success() && text(&o.stderr).contains("cannot be combined"), "{}", text(&o.stderr));
}
