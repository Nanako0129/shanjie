//! `shanjie-replay` (docs/spec/evaluation.md §4): rows typed key by key through the real engine, set up like the App.
//! Research tool, not shipped. Output is numbers only: the summary line on stdout, `--rowstats`, `--keys`, `--key-times` and `--firsts` files.
//!
//! shanjie-replay (--rows FILE | --dev N) [--profile chat|formal] [--no-tinylm] [--learn off|on] [--rerank each|final]
//!                [--learn-file FILE] [--learn-guard on|off] [--correct] [--colloquial FILE | --no-colloquial] [--no-reading-decode] [--rowstats FILE] [--keys FILE]
//!                [--firsts FILE] [--packs LIST] [--rerank-level conservative|standard|aggressive] [--sinit-stretches FILE]
//!                [--no-recur] [--no-pool-recur] [--no-tone3] [--no-word-boost | --word-boost V] [--key-times FILE] [--pred [--pred-async-now | --pred-async-drop]] [--lexicon-bin FILE [--predidx-bin FILE]]
//!
//! `--lexicon-bin FILE` (measurement only, docs/spec/lexicon-binary.md §5) maps the always-on lexicon from that `.sjlx` (its source files' SHA-256 held against
//! the checkout's data/lexicon, the folder the replay always reads) instead of building it from the text; the output is unchanged. Every run prints
//! `lexicon: source=mmap` or `lexicon: source=text` on stderr.
//! `--predidx-bin FILE` (measurement only, docs/spec/prediction-index-binary.md §6; needs `--lexicon-bin`) maps the core part of the prediction index
//! from that `.sjpi` instead of building it when the model loads; a file that fails a check ends the run with the check's name. Every run prints
//! `predidx: source=mmap` or `predidx: source=text` on stderr.
//!
//! A row's reading may hold the marks `，。？！：、` as tokens of their own (sent as the App sends them, so the mark stays in the composition).
//! `--rerank-level` (default standard, the App's) is evaluation only (`EPS_SINIT_FINE` 4, `EPS_SINIT_MID` 4 and `EPS_SINIT_COARSE` 2 are constants: docs/spec/learning.md §7.4);
//! `--sinit-stretches FILE` writes the per-stretch numbers of the rule 10 stretches (`cli::replay::format_sinit_stretches`); each shows in the summary tag only when given, and with `--learn on` a `sinit:` line of counters goes to stderr.
//! `--packs LIST` (research only; a comma list of acg, it, quotes, meme, beauty) replaces the App's default `acg,it,meme,beauty`; omitted, output is unchanged.
//! `--strict` (evaluation only) compares the first display, the sent text and the `--correct` target character for character, not through
//! `core::eval::char_map` and eval/variants.tsv; the tag ends `+strict` only then, and without it the output is unchanged.
//!
//! `--pred` (latency measurement) turns the prediction row on, recomputed after every key as the App does (`Engine::set_prediction(true)`); the tag then reads `+pred` where it
//! reads `+nopred`. Without it the replay runs with the row off and the output is what it was.
//! `--pred-async-now` and `--pred-async-drop` (acceptance only, docs/spec/evaluation.md §4.6; both need `--pred`, and not together) turn on `Engine::set_pred_async`: the engine plans the
//! row instead of computing it in the call. `now` takes the job after every key and every `apply_rerank`, runs and applies it before anything is recorded (the background thread is always in
//! time); `drop` takes it and never applies it (never in time: only the catch-ups of the keys that read the row remain). Both must leave `--rowstats` byte for byte as `--pred` alone has
//! it; the tag reads `+pred+async:now` or `+pred+async:drop` so a run is never taken for another.
//!
//! The engine is the App's: with the small model on, `data/lm/colloquial.sjlm` is loaded when the file exists (`Shell.build()` always loads it
//! after the small model), `--colloquial FILE` loads that table instead and `--no-colloquial` leaves it out. Loaded, the models line and the
//! summary tag name it (`colloquial.sjlm:<sha8>`, `+colloq:<sha8>`).
//!
//! The engine's n-gram decoder carries the reading term (docs/spec/decoder.md §5), built by `Engine::load_lm`; the summary tag of every setting ends
//! `+rd+rx:<sha8 of std-exempt.tsv>+rm+rn` (the table the engine really loaded; `+rm` is the reading-mass rule). `--no-reading-decode` (research only,
//! `Engine::set_reading_decode(false)`) leaves the term out and the tag without these marks. There is no reading-channel term in the fusion any more.
//!
//! The decoder also adds the context recurrence term (docs/spec/decoder.md §4.6), from each row's context through
//! `Engine::set_left_context`; the tag then has `+recur` before the reading marks. `--no-recur` (evaluation only, `Engine::set_recur(false)`) leaves it out
//! and the mark with it. With the small model on, the rerank jobs also weigh the context recurrence on the pool (docs/spec/semantic-rerank.md §3.1.1) and the
//! tag reads `+recur+pr`; `--no-pool-recur` (evaluation only, `Engine::set_pool_recur(false)`) leaves that weight out and the tag reads `+recur`
//! (`--no-recur` turns both off). `--key-times FILE` writes the microseconds of every `Engine::key` call and of each row's `set_left_context`
//! (`cli::replay::format_key_times`); the summary line does not change.
//!
//! The word boost (docs/spec/decoder.md §4.8) is on when `data/lexicon/word-boost.tsv` is there (the engine reads it, as in the App): the tag then has
//! `+wb:<first 8 hex of the file's SHA-256>` right after the reading marks. `--no-word-boost` (evaluation only, `Engine::set_word_boost(false, …)`) leaves the
//! term and the mark out, the output of a data folder without the file; `--word-boost V` (evaluation only, V > 0, not with `--no-word-boost`, needs the
//! file) replaces `WORD_BOOST` and the mark becomes `+wb:<sha8>:bV` off the default.
//! Third-tone and colloquial sandhi (docs/spec/decoder.md §6.6) are on, as in the App, and the tag ends `+t3c` after the reading marks; `--no-tone3` (evaluation only,
//! `Engine::set_tone3(false)`) turns it off and leaves the mark out.
use cli::common::{dev_rows, format_rowstats, load_lenient, read_rows, root};
use cli::replay::{build_engine_packs, format_key_times, format_keys, format_sinit_stretches, replay_row, sinit_line, summary_line, Cfg, PredAsync, Rerank, RowIn};
use core::engine::{PACK_ACG, PACK_BEAUTY, PACK_IT, PACK_MEME, PACK_QUOTES};
use core::eval::sha256_hex;
use core::learn_store::{Opened, FILE};
use core::lm::Profile;
use core::tinylm::RerankLevel;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Whether two paths are the same file (same device and inode, so hard links and symlinks count); a path that does not exist is not.
fn same_file(a: &str, b: &str) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => (x.dev(), x.ino()) == (y.dev(), y.ino()),
        _ => false,
    }
}

/// A private (0700) per-run directory holding the copy of the `--learn-file`; removed when dropped, also on error paths.
struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Result<TempDir, String> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("shanjie-replay-learn-{}-{nanos}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("cannot create temporary directory ({:?})", e.kind()))?;
        Ok(TempDir(dir))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha8(p: &Path) -> Result<String, String> {
    Ok(sha256_hex(&fs::read(p).map_err(|e| format!("cannot read model file ({:?})", e.kind()))?)[..8].to_string())
}

fn run() -> Result<(), String> {
    let (mut rows_file, mut dev, mut profile_name) = (None::<String>, None::<usize>, "chat".to_string());
    let (mut tl, mut learn, mut cfg) = (true, false, Cfg { correct: false, rerank: Rerank::Each, pred_async: PredAsync::Off, strict: false });
    let (mut rowstats, mut keys, mut firsts) = (None::<String>, None::<String>, None::<String>);
    let (mut sinit_stretches, mut key_times, mut recur) = (None::<String>, None::<String>, true);
    let mut pool_recur = true;
    let mut tone3 = true;
    // docs/spec/decoder.md §4.8: `--no-word-boost` and `--word-boost V` (both evaluation only).
    let (mut word_boost, mut word_boost_value) = (true, None::<f64>);
    let mut pred = false;
    let (mut learn_file, mut guard) = (None::<String>, true);
    let (mut colloquial, mut no_colloquial, mut reading_decode) = (None::<String>, false, true);
    let (mut packs_mask, mut packs_given) = (cli::replay::PACKS, false);
    let mut level = None::<RerankLevel>;
    let (mut lexicon_bin, mut predidx_bin) = (None::<PathBuf>, None::<PathBuf>);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| "missing option value".to_string());
        match a.as_str() {
            "--rows" => rows_file = Some(val()?),
            "--dev" => dev = Some(val()?.parse().map_err(|_| "bad number for --dev")?),
            "--profile" => profile_name = val()?,
            "--no-tinylm" => tl = false,
            "--learn" => {
                learn = match val()?.as_str() {
                    "off" => false,
                    "on" => true,
                    _ => return Err("--learn must be off or on".into()),
                }
            }
            "--rerank" => {
                cfg.rerank = match val()?.as_str() {
                    "each" => Rerank::Each,
                    "final" => Rerank::Final,
                    _ => return Err("--rerank must be each or final".into()),
                }
            }
            "--learn-file" => learn_file = Some(val()?),
            "--learn-guard" => {
                guard = match val()?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--learn-guard must be on or off".into()),
                }
            }
            "--correct" => cfg.correct = true,
            "--strict" => cfg.strict = true,
            "--colloquial" => colloquial = Some(val()?),
            "--no-colloquial" => no_colloquial = true,
            "--no-reading-decode" => reading_decode = false,
            "--no-recur" => recur = false,
            "--no-word-boost" => word_boost = false,
            "--word-boost" => word_boost_value = Some(val()?.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).ok_or("--word-boost takes a number above 0")?),
            "--no-pool-recur" => pool_recur = false,
            "--no-tone3" => tone3 = false,
            "--pred" => pred = true,
            "--pred-async-now" | "--pred-async-drop" => {
                if cfg.pred_async != PredAsync::Off {
                    return Err("--pred-async-now and --pred-async-drop cannot be combined".into());
                }
                cfg.pred_async = if a == "--pred-async-now" { PredAsync::Now } else { PredAsync::Drop };
            }
            "--key-times" => key_times = Some(val()?),
            "--lexicon-bin" => lexicon_bin = Some(PathBuf::from(val()?)),
            "--predidx-bin" => predidx_bin = Some(PathBuf::from(val()?)),
            "--rerank-level" => {
                level = Some(match val()?.as_str() {
                    "conservative" => RerankLevel::Conservative,
                    "standard" => RerankLevel::Standard,
                    "aggressive" => RerankLevel::Aggressive,
                    _ => return Err("--rerank-level must be conservative, standard or aggressive".into()),
                })
            }
            "--rowstats" => rowstats = Some(val()?),
            "--keys" => keys = Some(val()?),
            "--firsts" => firsts = Some(val()?),
            "--sinit-stretches" => sinit_stretches = Some(val()?),
            "--packs" => {
                // Like shanjie-eval: a repeated `--packs` adds to the earlier ones; the first one replaces the default.
                let base = if packs_given { packs_mask } else { 0 };
                packs_given = true;
                packs_mask = base | val()?
                    .split(',')
                    .map(|n| match n {
                        "acg" => Ok(PACK_ACG),
                        "it" => Ok(PACK_IT),
                        "quotes" => Ok(PACK_QUOTES),
                        "meme" => Ok(PACK_MEME),
                        "beauty" => Ok(PACK_BEAUTY),
                        _ => Err("--packs is a comma list of acg, it, quotes, meme, beauty"),
                    })
                    .try_fold(0, |m, b| b.map(|b| m | b))?
            }
            _ => return Err("unknown argument".into()),
        }
    }
    if word_boost_value.is_some() && !word_boost {
        return Err("--word-boost cannot be combined with --no-word-boost".into());
    }
    if cfg.pred_async != PredAsync::Off && !pred {
        return Err("--pred-async-now and --pred-async-drop need --pred".into());
    }
    let profile = match profile_name.as_str() {
        "chat" => Profile::Chat,
        "formal" => Profile::Formal,
        _ => return Err("--profile must be chat or formal".into()),
    };
    let root = root();
    let len = load_lenient()?;
    // An output that is the rows file would be emptied before the rows are read, and one that is the learning file would empty
    // it: refuse, comparing the files themselves (device and inode). `--firsts` could print learned words of the private file.
    for (opt, f) in [("--rowstats", &rowstats), ("--keys", &keys), ("--firsts", &firsts), ("--sinit-stretches", &sinit_stretches), ("--key-times", &key_times)] {
        for (what, src) in [("--rows", &rows_file), ("--learn-file", &learn_file)] {
            if let (Some(f), Some(src)) = (f, src) {
                if same_file(f, src) {
                    eprintln!("error: {opt} is the same file as {what}");
                    std::process::exit(2);
                }
            }
        }
    }
    if learn_file.is_some() && firsts.is_some() {
        return Err("--firsts cannot be combined with --learn-file (first displays can contain learned words)".into());
    }
    // The CLI's own readers (shared in cli::common), so the rows and their numbers are shanjie-eval's.
    let rows: Vec<RowIn> = match (&rows_file, dev) {
        (Some(f), None) => read_rows(f)?,
        (None, Some(n)) => dev_rows(n)?,
        _ => return Err("need exactly one of --rows, --dev".into()),
    }
    .into_iter()
    .map(|(sent, syls, ctx)| RowIn { ctx, sent, syls })
    .collect();
    let name = match (&rows_file, dev) {
        (Some(f), _) => Path::new(f).file_name().map_or(String::new(), |s| s.to_string_lossy().into_owned()),
        (_, n) => format!("dev{}", n.unwrap_or(0)),
    };
    let (lm_path, tl_path) = (root.join("data/lm/bigram.sjlm"), root.join("data/lm/tinylm.sjtl"));
    // The model hashes make the result traceable to its files: all on stderr, the two that decide the choice in the summary tag.
    let lm8 = sha8(&lm_path)?;
    let tl8 = if tl { Some(sha8(&tl_path)?) } else { None };
    // The App always loads the table after the small model, so the default is to load it when it is there (and the small model is on).
    let colloquial: Option<PathBuf> = match (colloquial, no_colloquial) {
        (Some(_), true) => return Err("--colloquial and --no-colloquial cannot be combined".into()),
        (Some(f), false) => Some(PathBuf::from(f)),
        (None, true) => None,
        (None, false) => Some(root.join("data/lm/colloquial.sjlm")).filter(|p| tl && p.is_file()),
    };
    let co8 = colloquial.as_deref().map(sha8).transpose()?;
    let others: Vec<String> = ["classes.sjc", "kn.sjkn", "trigram.sjt3", "trigram-chat.sjt3"]
        .iter()
        .filter(|f| lm_path.with_file_name(f).is_file())
        .map(|f| Ok(format!("{f}:{}", sha8(&lm_path.with_file_name(f))?)))
        .collect::<Result<_, String>>()?;
    eprintln!(
        "models: bigram.sjlm:{lm8} {} tinylm.sjtl:{}{}",
        others.join(" "),
        tl8.as_deref().unwrap_or("none"),
        co8.as_ref().map_or(String::new(), |h| format!(" colloquial.sjlm:{h}"))
    );
    let packs = format!(
        "{}{}{}{}{}",
        if packs_mask & PACK_ACG != 0 { "+acg" } else { "" },
        if packs_mask & PACK_QUOTES != 0 { "+quotes" } else { "" },
        if packs_mask & PACK_IT != 0 { "+it" } else { "" },
        if packs_mask & PACK_MEME != 0 { "+meme" } else { "" },
        if packs_mask & PACK_BEAUTY != 0 { "+beauty" } else { "" }
    );
    if lexicon_bin.as_deref().is_some_and(|p| !p.is_file()) {
        return Err("--lexicon-bin: file not found".into());
    }
    if predidx_bin.is_some() && lexicon_bin.is_none() {
        return Err("--predidx-bin needs --lexicon-bin (the file is bound to the mapped lexicon)".into());
    }
    if predidx_bin.as_deref().is_some_and(|p| !p.is_file()) {
        return Err("--predidx-bin: file not found".into());
    }
    core::engine::set_lexicon_bin(lexicon_bin);
    core::engine::set_predidx_bin(predidx_bin);
    // The engine's error carries no reason; on a failure the lexicon is loaded once more on its own to name it (`bad lexicon-core.sjlx (Hash)`,
    // a stale or other source file), as shanjie-eval does.
    let mut e = build_engine_packs(&root, &lm_path, tl.then_some(tl_path.as_path()), colloquial.as_deref(), profile, learn, false, packs_mask).map_err(|err| {
        match core::engine::load_lexicon_packs_detailed(&root.join("data/lexicon"), None) {
            Err(why) => format!("{err}: {why}"),
            Ok(_) => err,
        }
    })?;
    eprintln!("lexicon: source={}", e.lexicon_source());
    eprintln!("predidx: source={}", e.predidx_source());
    e.set_learn_guard(guard);
    e.set_reading_decode(reading_decode);
    e.set_recur(recur);
    if word_boost_value.is_some() && !e.word_boost_loaded() {
        return Err("--word-boost needs data/lexicon/word-boost.tsv".into());
    }
    e.set_word_boost(word_boost, word_boost_value.unwrap_or(core::lm::WORD_BOOST));
    e.set_pool_recur(pool_recur);
    e.set_tone3(tone3).map_err(|_| "set_tone3 failed")?;
    if pred {
        e.set_prediction(true).map_err(|_| "set_prediction failed")?;
        e.set_pred_async(cfg.pred_async != PredAsync::Off);
    }
    let pred_tag = match (pred, cfg.pred_async) {
        (false, _) => "+nopred",
        (true, PredAsync::Off) => "+pred",
        (true, PredAsync::Now) => "+pred+async:now",
        (true, PredAsync::Drop) => "+pred+async:drop",
    };
    let tag = format!(
        "replay-{profile_name}+ctx{packs}{}+noen+lm:{lm8}{}{}{}{}{}{}{}{}{}{}{}",
        pred_tag,
        tl8.as_ref().map_or("-notinylm".to_string(), |h| format!("+tl:{h}")),
        if learn { "+learn" } else { "" },
        if cfg.rerank == Rerank::Final { "+rerank:final" } else { "" },
        if cfg.correct { "+correct" } else { "" },
        if learn_file.is_some() { "+learnfile" } else { "" },
        if guard { "" } else { "+noguard" },
        co8.as_ref().map_or(String::new(), |h| format!("+colloq:{h}")),
        match level {
            Some(RerankLevel::Conservative) => "+level:conservative",
            Some(RerankLevel::Aggressive) => "+level:aggressive",
            _ => "",
        },
        // docs/spec/semantic-rerank.md §3.1.1: the CLI's rule, `+pr` only where the pool weight acts (the decoder's term and a small model).
        match (recur, pool_recur && tl) {
            (false, _) => "",
            (true, false) => "+recur",
            (true, true) => "+recur+pr",
        },
        e.reading_tag() + &e.word_boost_tag(),
        if tone3 { "+t3c" } else { "" },
    );
    let tag = if cfg.strict { format!("{tag}+strict") } else { tag };
    if let Some(l) = level {
        e.set_rerank_level(l).map_err(|_| "set_rerank_level failed")?;
    }
    // The file is copied (bytes only) into a private temporary directory under the name the store loads; core opens, and with
    // `--learn on` writes, only the copy. Anything but a normal load is an error: a replay without the learnings would mislead.
    if let Some(f) = &learn_file {
        // Bytes only (no mode, flags, ACLs or xattrs of the source), read before any output file is created. The learner is in
        // memory after `learning_open`, so the copy is removed right away; with `--learn on` later saves fail harmlessly
        // against the missing directory.
        let bytes = fs::read(f).map_err(|e| format!("cannot read --learn-file ({:?})", e.kind()))?;
        let tmp = TempDir::new()?;
        let mut copy = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(tmp.0.join(FILE)).map_err(|e| format!("cannot write temporary copy ({:?})", e.kind()))?;
        copy.write_all(&bytes).map_err(|e| format!("cannot write temporary copy ({:?})", e.kind()))?;
        drop(copy);
        let opened = e.learning_open(&tmp.0).map_err(|err| format!("learning_open failed ({err:?})"))?;
        if let Err(err) = fs::remove_dir_all(&tmp.0) {
            eprintln!("warning: cannot remove temporary directory ({:?})", err.kind());
        }
        let Opened::Loaded { skipped } = opened else { return Err("--learn-file is not a valid learning file".into()) };
        let n = e.learner().records().len();
        eprintln!("learning file: {n} records, {skipped} lines skipped");
        if n == 0 {
            return Err("--learn-file has no usable records".into());
        }
    }
    // Opened after the rows are read, like the CLI's outputs are not touched by a failed start.
    let create = |f: Option<String>| f.map(|f| fs::File::create(f).map_err(|e| format!("cannot create output file ({:?})", e.kind()))).transpose();
    let (rowstats, keys, firsts, sinit_stretches, key_times) = (create(rowstats)?, create(keys)?, create(firsts)?, create(sinit_stretches)?, create(key_times)?);
    let mut outs = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        outs.push(replay_row(&mut e, &r.ctx, &r.syls, &r.sent, &len, cfg).map_err(|m| format!("row {}: {m}", i + 1))?);
    }
    let write = |f: Option<fs::File>, text: String| -> Result<(), String> {
        use std::io::Write;
        f.map_or(Ok(()), |mut f| f.write_all(text.as_bytes()).map_err(|e| format!("cannot write output file ({:?})", e.kind())))
    };
    write(rowstats, format_rowstats(&outs.iter().zip(&rows).map(|(o, r)| (o.first_ok, o.first.clone(), r.sent.clone())).collect::<Vec<_>>()))?;
    write(keys, format_keys(&outs))?;
    write(firsts, outs.iter().map(|o| format!("{}\n", o.first)).collect())?;
    write(sinit_stretches, format_sinit_stretches(&outs))?;
    write(key_times, format_key_times(&outs))?;
    // Marks typed in a row are not counted, so picks per 100 characters stays comparable with the same text split at the marks.
    let gold_chars = rows.iter().map(|r| r.sent.chars().filter(|&c| !cli::replay::is_mark(c)).count()).sum();
    println!("{}", summary_line(&name, &tag, &outs, gold_chars));
    #[cfg(feature = "phase-timing")]
    eprint!("{}", core::phase::report());
    if learn {
        eprintln!("{}", sinit_line(&outs));
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
