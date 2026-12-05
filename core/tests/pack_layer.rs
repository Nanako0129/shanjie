//! The pack layer (docs/spec/lexicon-and-packs.md §1): `Lexicon::with_layer` over a core reads exactly as the lexicon parsed from the core's text
//! followed by the layer's rows. Small texts with the cases that decide the order: ties, a row in a reading the core has, a new reading with a
//! new syllable, a word the core has under another reading, a variant-order row whose more-typed spelling the layer brings, repeats and bad rows.
//! Then the real data (every pack mask: the lexicon, the capped lexicon, the prediction index, the digit words, the legal tails, the colloquial
//! word set and the reading table, with the core's parts built once and shared as the engine shares them) and random small lexicons.
//! The packs' rows are pack rows: no colloquial row among them, and no word of theirs equal to a word of the core's colloquial rows (the two
//! ways to build the lexicon then agree on everything; docs/spec/lexicon-and-packs.md §1.5).
use core::colloquial::Colloquial;
use core::digits::{DigitTable, Legal};
use core::engine::{capped_core_streamed, capping_overlay, load_reading_decode, read_packs_detailed, Layout, PACK_FILES, PACK_OOV};
use core::lm::{CappedCore, CappedLexicon, Demote, Lm, Profile};
use core::predict::{compat_words, predict, predict_digits, units_str, Index, Mode, Unit};
use core::tone3::COLLOQ_TAG;
use core::{Error, Lexicon, OverlayLayer, VariantOrder};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const BASE: &str = "ㄅㄚ 八 -3\nㄅㄚ 巴 -4\nㄅㄚ-ㄅㄚ 爸爸 -4\nㄇㄚ 媽 -3\nㄇㄚ 嗎 -5\n";
const OVERLAY: &str = "ㄅㄚ\t吧\t-4\twikt\nㄇㄚ-ㄇㄚ\t媽媽\t-4\tmanual\n";

fn keys(l: &Lexicon) -> Vec<Vec<String>> {
    let mut k: Vec<Vec<String>> = (0..l.reading_count()).map(|r| l.reading_syllables(r).into_iter().map(String::from).collect()).collect();
    k.sort();
    k
}

/// Everything `one` (one text) and `two` (core + layer) answer: syllables, readings, entries with their scores, each word's winning row, the manual set.
fn assert_same(one: &Lexicon, two: &Lexicon, what: &str) {
    assert_eq!((one.max_len, one.syllables(), keys(one)), (two.max_len, two.syllables(), keys(two)), "{what}: syllables and readings");
    assert_eq!(**one.manual(), **two.manual(), "{what}: manual set");
    for k in keys(one) {
        let bits = |l: &Lexicon| l.entries(&k).into_iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>();
        assert_eq!(bits(one), bits(two), "{what}: entries of {k:?}");
        for (w, _) in one.entries(&k) {
            assert_eq!(one.word_info(w).map(|(r, s)| (r, s.to_bits())), two.word_info(w).map(|(r, s)| (r, s.to_bits())), "{what}: by_word of {w}");
        }
    }
}

fn both(pack: &str, variants: &str) -> (Result<Lexicon, Error>, Result<Lexicon, Error>) {
    let v = VariantOrder::parse(variants).unwrap();
    let one = Lexicon::parse_with_variants(BASE, Some(&format!("{OVERLAY}{pack}")), Some(&v));
    let two = Lexicon::parse_with_variants(BASE, Some(OVERLAY), Some(&v)).and_then(|core| core.with_layer(pack));
    (one, two)
}

#[test]
fn the_layer_reads_as_the_lexicon_parsed_from_one_text() {
    let cases = [
        ("no row", "", ""),
        ("a row in a reading the core has, tied with a core row (the core row stays first)", "ㄅㄚ\t叭\t-4\tacg\n", ""),
        ("a row above every core row of its reading", "ㄇㄚ\t麻\t-1\tacg\n", ""),
        ("a new reading with a new syllable, two tied rows in file order", "ㄆㄧㄚ-ㄅㄚ\t啪八\t-5\tacg\nㄆㄧㄚ-ㄅㄚ\t啪巴\t-5\tit\n", ""),
        ("a word the core has under another reading, scoring higher there", "ㄇㄚ\t八\t-2\tacg\n", ""),
        ("a word the core has under another reading, tied (the core row keeps winning)", "ㄇㄚ\t八\t-3\tacg\n", ""),
        ("a manual row in the layer", "ㄅㄚ-ㄇㄚ\t八媽\t-5\tmanual\n", ""),
        ("a row beside the two spellings of a variant-order row", "ㄅㄚ\t捌\t-2\tacg\n", "ㄅㄚ\t巴\t八\tt\n"),
    ];
    for (what, pack, variants) in cases {
        let (one, two) = both(pack, variants);
        assert_same(&one.unwrap(), &two.unwrap(), what);
    }
}

#[test]
fn a_layer_never_moves_a_variant_limit() {
    // 巴 is the less-typed spelling of 八 under ㄅㄚ. A layer row cannot be a second row of either spelling there (a repeat), so the layer
    // never moves the limit; a row beside them sorts among them.
    let (one, two) = both("ㄅㄚ\t八\t-1\tacg\n", "ㄅㄚ\t巴\t八\tt\n");
    assert_eq!((one.err(), two.err()), (Some(Error::OverlayDuplicate { word_len: 1 }), Some(Error::OverlayDuplicate { word_len: 1 })), "the same (reading, word) twice is refused both ways");
    let v = VariantOrder::parse("ㄅㄚ\t巴\t八\tt\n").unwrap();
    let core = Lexicon::parse_with_variants("ㄅㄚ 八 -3\nㄅㄚ-ㄇㄚ 巴媽 -4\n", Some("ㄅㄚ\t巴\t-2\twikt\n"), Some(&v)).unwrap();
    let key = ["ㄅㄚ".to_string()];
    assert_eq!(core.entries(&key), vec![("八", -3.0), ("巴", -3.01)], "premise: the core holds 巴 under 八");
    let layered = core.with_layer("ㄇㄚ\t巴\t-1\tacg\n").unwrap();
    assert_eq!(layered.entries(&key), vec![("八", -3.0), ("巴", -3.01)], "another reading's row does not move the limit");
    assert_eq!(layered.word_info("巴").map(|x| x.1), Some(-1.0), "the layer's row wins by_word");
    let beside = core.with_layer("ㄅㄚ\t叭\t-3.005\tacg\n").unwrap();
    assert_eq!(beside.entries(&key), vec![("八", -3.0), ("叭", -3.005), ("巴", -3.01)], "a layer row between the two spellings");
}

#[test]
fn repeats_and_bad_rows_are_the_same_errors() {
    for (what, pack, want) in [
        ("a repeat of a core row", "ㄅㄚ\t八\t-9\tacg\n", Error::OverlayDuplicate { word_len: 1 }),
        ("a repeat inside the layer", "ㄆㄧㄚ\t啪\t-5\tacg\nㄆㄧㄚ\t啪\t-6\tit\n", Error::OverlayDuplicate { word_len: 1 }),
        ("a bad row", "ㄆㄧㄚ\t啪\t-5\n", Error::BadOverlayRow { line_len: 8 }),
        ("a repeat before a bad row is the one reported", "ㄅㄚ-ㄅㄚ\t爸爸\t-5\tacg\nbad\n", Error::OverlayDuplicate { word_len: 2 }),
        ("a repeat after a bad row is never read", "bad\nㄅㄚ\t八\t-9\tacg\n", Error::BadOverlayRow { line_len: 3 }),
    ] {
        let (one, two) = both(pack, "");
        assert_eq!((one.err(), two.err()), (Some(want.clone()), Some(want)), "{what}");
    }
}

#[test]
fn the_core_is_shared_and_untouched_by_a_layer() {
    let core = Lexicon::parse_with(BASE, Some(OVERLAY)).unwrap();
    let before: Vec<_> = keys(&core).into_iter().map(|k| (k.clone(), core.entries(&k).into_iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>())).collect();
    let a = core.with_layer("ㄅㄚ\t叭\t-1\tacg\nㄆㄧㄚ\t啪\t-5\tacg\n").unwrap();
    let b = a.with_layer("ㄇㄚ\t麻\t-1\tit\n").unwrap();
    assert!(a.same_core(&core) && b.same_core(&core), "one core under every layer");
    assert!(a.has(&["ㄆㄧㄚ".to_string()], "啪") && !b.has(&["ㄆㄧㄚ".to_string()], "啪"), "a layer replaces the layer before it");
    assert!(!b.has_syllable("ㄆㄧㄚ") && b.entries(&["ㄅㄚ".to_string()]).iter().all(|e| e.0 != "叭"));
    let after: Vec<_> = keys(&core).into_iter().map(|k| (k.clone(), core.entries(&k).into_iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>())).collect();
    assert_eq!(before, after, "the core answers as before");
    assert_same(&core, &b.with_layer("").unwrap(), "an empty layer is the core");
}

/// docs/spec/prediction.md §2.4: inside the layer's part of the prediction index, equal scores, word lengths and readings are ordered by the words'
/// bytes, not by the words' `wix` (the layer's own words are numbered after the core's, so `wix` puts a copied core entry before a pack entry whatever
/// their bytes say). One reading, a copied core entry and a pack entry with the same score, the pack's word lower in bytes: both builds list the pack
/// entry first, in the bucket and in `predict`.
#[test]
fn the_layer_part_of_the_index_breaks_ties_by_the_words_bytes() {
    let lm = Lm::load(&root().join("data/lm/bigram.sjlm")).expect("model");
    let (high, low) = ("䶵", "㐀"); // U+4DB5 > U+3400 in bytes, and the model has neither
    assert!(lm.count(high) == 0 && lm.count(low) == 0 && high > low, "premise");
    let base = "ㄅㄚ 八 -3\nㄇㄚ 媽 -3\n";
    let overlay = format!("ㄅㄚ\t{high}\t-4\twikt\n");
    let pack = format!("ㄅㄚ\t{low}\t-4\tacg\n");
    let core = Arc::new(Lexicon::parse_with(base, Some(&overlay)).unwrap());
    let one = Arc::new(Lexicon::parse_with(base, Some(&format!("{overlay}{pack}"))).unwrap());
    let layered = Arc::new(core.with_layer(&pack).unwrap());
    let cap = |l: &Arc<Lexicon>| CappedLexicon::with_packs(l.clone(), &format!("{overlay}{pack}"), "", &lm, None).unwrap();
    let (ca, cb) = (cap(&one), cap(&layered));
    let (ia, ib) = (ca.predict_index(&lm), cb.predict_index(&lm));
    let u = [Unit { chars: vec!['ㄅ'], done: false, tone: None }];
    let words = |i: &Index| compat_words(i, &u).into_iter().map(|(w, s, _)| (w.to_string(), s.to_bits())).collect::<Vec<_>>();
    let (a, b) = (words(ia), words(ib));
    let order: Vec<&str> = a.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(a, b, "the bucket in the same order both ways");
    let (p_low, p_high) = (order.iter().position(|w| *w == low).unwrap(), order.iter().position(|w| *w == high).unwrap());
    assert!(p_low < p_high && a[p_low].1 == a[p_high].1, "premise: tied scores, the lower word first: {order:?}");
    let row = |i: &Index| predict(i, &lm, lm.scoring(Profile::Chat), "<s>", &u, Mode::P, 50).into_iter().map(|(w, s, t, r)| (w, s.to_bits(), t, r)).collect::<Vec<_>>();
    assert_eq!(row(ia), row(ib), "predict in the same order both ways");
}

/// docs/spec/lexicon-and-packs.md §1.5: the colloquial syllables (those only a colloquial row has) are a number space of their own, and a syllable a pack
/// brings in is numbered in the lexicon's, so the two never meet. The core has a colloquial-only syllable S, and a pack row with a reading of its own new
/// syllable N (the first new syllable: its number equals S's colloquial number) and another whose reading uses S (S is then a syllable of the lexicon).
/// Everything is compared with the lexicon parsed from one text, by the syllables' text: readings, entries with the colloquial switch on and off,
/// membership, the syllables, the fuzzy views.
#[test]
fn the_colloquial_syllable_numbers_and_the_layers_never_meet() {
    let (s, n) = ("ㄆㄧㄚ", "ㄎㄨㄟˊ");
    let overlay = format!("{OVERLAY}{s}\t甲\t-2\t{COLLOQ_TAG}\n");
    let pack = format!("{n}\t丙\t-3\tacg\n{s}-ㄅㄚ\t乙八\t-3\tacg\n");
    let one = Lexicon::parse_with(BASE, Some(&format!("{overlay}{pack}"))).unwrap();
    let core = Lexicon::parse_with(BASE, Some(&overlay)).unwrap();
    let layered = core.with_layer(&pack).unwrap();
    assert!(!core.has_syllable(s) && one.has_syllable(s) && layered.has_syllable(s) && layered.has_syllable(n), "premise: S is no syllable of the core, a pack row makes it one");
    assert_eq!(core.entries_with(&[s.to_string()], true), vec![("甲", -2.0)], "premise: the colloquial row is found under S");
    let names = |l: &Lexicon| l.syllables().to_vec();
    let (mut a, mut b) = (names(&one), names(&layered));
    a.sort();
    b.sort();
    assert_eq!(a, b, "the syllables, by text");
    assert_same(&one, &layered, "one text against core + layer");
    let (key_s, key_n, key_sb) = ([s.to_string()], [n.to_string()], [s.to_string(), "ㄅㄚ".to_string()]);
    for (what, key, switch) in [("S, switch on", &key_s[..], true), ("S, switch off", &key_s[..], false), ("N, switch on", &key_n[..], true), ("N, switch off", &key_n[..], false), ("S-ㄅㄚ, on", &key_sb[..], true), ("S-ㄅㄚ, off", &key_sb[..], false)] {
        let e = |l: &Lexicon| l.entries_with(key, switch).into_iter().map(|(w, x)| (w.to_string(), x.to_bits())).collect::<Vec<_>>();
        assert_eq!(e(&one), e(&layered), "entries_with {what}");
        for w in ["甲", "乙八", "丙"] {
            assert_eq!(one.has_with(key, w, switch), layered.has_with(key, w, switch), "has_with {what} {w}");
        }
    }
    // The numbers would meet here: N is the layer's first new syllable and S's colloquial number is the core's first, the same value.
    assert_eq!(layered.entries_with(&key_n, true).iter().map(|e| e.0).collect::<Vec<_>>(), ["丙"], "no colloquial row under N");
    assert_eq!(layered.entries_with(&key_s, true).iter().map(|e| e.0).collect::<Vec<_>>(), ["甲"], "no pack row under S alone");
    for syl in layered.syllables().to_vec().iter().map(String::as_str).chain(["ㄒㄧㄠ"]) {
        assert_eq!(one.sound_alts(syl, 0b1111), layered.sound_alts(syl, 0b1111), "sound alternatives of {syl}");
        assert_eq!(one.adjacent_alts(syl), layered.adjacent_alts(syl), "adjacent alternatives of {syl}");
    }
}

/// docs/spec/decoder.md §2.5: the third-tone rows are capped like any other word, on the layered path too. A colloquial word the model never saw is scored
/// its row's score minus the unseen penalty (1.0, `UNSEEN_OVERLAY_PENALTY`), whichever way the lexicon was built and whatever packs sit over it.
#[test]
fn a_colloquial_word_the_model_never_saw_is_capped_on_every_path() {
    let lm = Lm::load(&root().join("data/lm/bigram.sjlm")).expect("model");
    let word = "䶵";
    assert_eq!(lm.count(word), 0, "premise: the model never saw it");
    let overlay = format!("{OVERLAY}ㄅㄚ\t{word}\t-1\t{COLLOQ_TAG}\n");
    let pack = "ㄇㄚ\t麻\t-2\tacg\n";
    let cap_text = format!("{overlay}{pack}");
    let key = ["ㄅㄚ".to_string()];
    let one = Arc::new(Lexicon::parse_with(BASE, Some(&cap_text)).unwrap());
    let core = Lexicon::parse_with(BASE, Some(&overlay)).unwrap();
    let layered = Arc::new(core.with_layer(pack).unwrap());
    let core_capped = Arc::new(CappedCore::build(&core, &overlay, "", &lm, None, None));
    let by_text = CappedLexicon::with_packs(layered.clone(), &cap_text, "", &lm, None).unwrap();
    let over_core = CappedLexicon::layered(layered.clone(), core_capped, &lm, None).unwrap();
    for (what, c) in [("one text", CappedLexicon::with_packs(one.clone(), &cap_text, "", &lm, None).unwrap()), ("layered, texts", by_text), ("layered, over a capped core", over_core)] {
        assert_eq!(c.best_lp_delta_with(&key, word, true), Some((-2.0, 0.0)), "{what}: the colloquial row is capped (-1 - 1.0)");
        assert_eq!(c.best_lp_delta_with(&key, word, false), None, "{what}: invisible with the switch off");
    }
}

// ---- the real data and random lexicons: one text against core + layer ----

/// The checkout; or `SHANJIE_TEST_ROOT` (scripts/test-predidx-mapped.sh): a mirror of it whose data/lexicon also holds `lexicon-core.sjlx` and
/// `predidx-core.sjpi`, so every engine of this file maps the lexicon and the core part of the prediction index (docs/spec/prediction-index-binary.md §7).
fn root() -> PathBuf {
    std::env::var_os("SHANJIE_TEST_ROOT").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf(), PathBuf::from)
}

fn join(mut a: String, b: &str) -> String {
    if !a.is_empty() && !a.ends_with('\n') {
        a.push('\n');
    }
    a.push_str(b);
    a
}

fn read(p: std::path::PathBuf) -> String {
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The first difference, or how many things were compared.
type Check = Result<usize, String>;

fn keys_of(l: &Lexicon) -> Vec<Vec<String>> {
    (0..l.reading_count()).map(|r| l.reading_syllables(r).into_iter().map(String::from).collect()).collect()
}

fn bits(v: Vec<(&str, f64)>) -> Vec<(&str, u64)> {
    v.into_iter().map(|(w, s)| (w, s.to_bits())).collect()
}

/// The lexicon: syllables (ids are positions), readings, entries, each word's winning row, the manual set.
fn same_lexicon(a: &Lexicon, b: &Lexicon) -> Check {
    if a.max_len != b.max_len || a.syllables() != b.syllables() || a.reading_count() != b.reading_count() || **a.manual() != **b.manual() {
        return Err(format!("lexicon header: max_len {} {}, syllables {} {}, readings {} {}, manual {} {}", a.max_len, b.max_len, a.syllables().len(), b.syllables().len(), a.reading_count(), b.reading_count(), a.manual().len(), b.manual().len()));
    }
    let (mut n, mut words) = (0, HashSet::new());
    for k in keys_of(a) {
        let (x, y) = (bits(a.entries(&k)), bits(b.entries(&k)));
        if x != y {
            return Err(format!("entries of {}: {x:?} / {y:?}", k.join("-")));
        }
        n += x.len();
        words.extend(x.iter().map(|e| e.0));
    }
    for w in &words {
        let (x, y) = (a.word_info(w).map(|(r, s)| (r, s.to_bits())), b.word_info(w).map(|(r, s)| (r, s.to_bits())));
        if x != y {
            return Err(format!("by_word of {w}: {x:?} / {y:?}"));
        }
        if a.is_overlay_only(w) != b.is_overlay_only(w) {
            return Err(format!("is_overlay_only of {w}: {} / {}", a.is_overlay_only(w), b.is_overlay_only(w)));
        }
    }
    // The colloquial rows (the third-tone switch on): the rows themselves, the entries and the membership under every reading that has a row and under
    // every reading of the lexicon. Syllables are matched by their text: the numbering of the colloquial syllables differs by design.
    if a.colloq_rows() != b.colloq_rows() {
        return Err("the colloquial rows differ".into());
    }
    let mut n = n + words.len();
    for k in keys_of(a).into_iter().chain(a.colloq_rows().into_iter().map(|r| r.0)) {
        let (x, y) = (bits(a.entries_with(&k, true)), bits(b.entries_with(&k, true)));
        if x != y {
            return Err(format!("entries_with colloquial of {}: {x:?} / {y:?}", k.join("-")));
        }
        for (w, _) in &x {
            if a.has_with(&k, w, true) != b.has_with(&k, w, true) {
                return Err(format!("has_with colloquial {w} under {}", k.join("-")));
            }
        }
        n += x.len();
    }
    Ok(n)
}

/// The capped lexicon: every reading's capped entries, each entry's demotion, the forced words, `readings()`.
fn same_capped(a: &CappedLexicon, b: &CappedLexicon, lm: &Lm) -> Check {
    let mut n = 0;
    for k in keys_of(a.base()) {
        let (x, y) = (bits(a.entries(&k)), bits(b.entries(&k)));
        if x != y {
            return Err(format!("capped entries of {}: {x:?} / {y:?}", k.join("-")));
        }
        for (w, _) in &x {
            let d = |c: &CappedLexicon| c.best_lp_delta(&k, w).map(|(s, d)| (s.to_bits(), d.to_bits()));
            if d(a) != d(b) || a.is_pack(w) != b.is_pack(w) {
                return Err(format!("demotion or forced mark of {w} under {}", k.join("-")));
            }
        }
        n += x.len();
    }
    // The colloquial rows are capped like any other word, and the unseen ceiling (when there is one) reaches them too.
    for (k, w) in a.base().colloq_rows() {
        let d = |c: &CappedLexicon| c.best_lp_delta_with(&k, &w, true).map(|(s, d)| (s.to_bits(), d.to_bits()));
        if d(a) != d(b) {
            return Err(format!("colloquial-switch score of {w} under {}", k.join("-")));
        }
        n += 1;
    }
    let list = |c: &CappedLexicon| c.readings(lm).map(|(k, v)| (k.join("-"), v.into_iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>())).collect::<HashMap<_, _>>();
    if list(a) != list(b) {
        return Err("readings() differs".into());
    }
    Ok(n)
}

/// The prefixes of the syllables' zhuyin characters: the index's bucket keys.
fn prefixes(l: &Lexicon) -> Vec<Vec<char>> {
    let mut out = BTreeSet::new();
    for s in l.syllables() {
        let c: Vec<char> = s.chars().filter(|c| !"ˊˇˋ˙".contains(*c)).collect();
        (1..=c.len()).for_each(|j| {
            out.insert(c[..j].to_vec());
        });
    }
    out.into_iter().collect()
}

/// The prediction index: every bucket in index order (word, score, model id), and `predict` after two history words.
fn same_index(a: &Index, b: &Index, lex: &Lexicon, lm: &Lm, deep: bool) -> Check {
    let mut n = 0;
    for p in prefixes(lex) {
        let u = [Unit { chars: p.clone(), done: false, tone: None }];
        let row = |i: &Index| compat_words(i, &u).into_iter().map(|(w, s, id)| (w.to_string(), s.to_bits(), id)).collect::<Vec<_>>();
        let (x, y) = (row(a), row(b));
        if x != y {
            let at = x.iter().zip(&y).position(|(p, q)| p != q).unwrap_or(x.len().min(y.len()));
            return Err(format!("bucket {}: lengths {} {}, first difference at {at}: {:?} / {:?}", p.iter().collect::<String>(), x.len(), y.len(), x.get(at), y.get(at)));
        }
        n += x.len();
        for v in ["<s>", "我"].iter().take(if deep { 2 } else { 0 }) {
            let row = |i: &Index| predict(i, lm, lm.scoring(Profile::Chat), v, &u, Mode::PA, 200).into_iter().map(|(w, s, t, r)| (w, s.to_bits(), t, r)).collect::<Vec<_>>();
            if row(a) != row(b) {
                return Err(format!("predict after {v} for {}", p.iter().collect::<String>()));
            }
        }
    }
    Ok(n)
}

fn same_legal(a: &Legal, b: &Legal, lex: &Lexicon) -> Check {
    let key = |c: char| Layout::Standard.key_of_symbol(c);
    let mut n = 0;
    for s in lex.syllables() {
        if a.has_han_syllable(s) != b.has_han_syllable(s) {
            return Err(format!("han syllable {s}"));
        }
        n += 1;
    }
    for p in prefixes(lex) {
        let Some(keys) = p.iter().map(|&c| key(c)).collect::<Option<Vec<char>>>() else { continue };
        for closing in [None, Some(' ')] {
            let k: Vec<char> = keys.iter().copied().chain(closing).collect();
            if a.tail_units(&k).map(|u| units_str(&u)) != b.tail_units(&k).map(|u| units_str(&u)) {
                return Err(format!("legal tail {}", k.iter().collect::<String>()));
            }
            n += 1;
        }
    }
    Ok(n)
}


/// What every mask shares, built once (what `Engine::share` hands over), and the texts.
struct Real {
    dir: PathBuf,
    base: String,
    /// The always-on files' texts with the kind of their rows: overlay-add.tsv, sandhi-add.tsv, names-add.tsv.
    always: Vec<(String, OverlayLayer)>,
    variants: VariantOrder,
    protect: String,
    demote: Demote,
    digits: DigitTable,
    lm: Lm,
    core_lex: Lexicon,
    /// The capped core as the engine builds it (the overlay words read from the files as bits of the core's word index), and from the files' text.
    core_capped: Arc<CappedCore>,
    core_capped_text: Arc<CappedCore>,
    colloq_table: Arc<core::colloquial::ColloquialTable>,
    rd_core: core::reading::ReadingDecode,
}

fn real() -> Real {
    let dir = root().join("data/lexicon");
    let always = vec![(read(dir.join("overlay-add.tsv")), OverlayLayer::Overlay), (read(dir.join("sandhi-add.tsv")), OverlayLayer::Sandhi), (read(dir.join("names-add.tsv")), OverlayLayer::Names)];
    let variants = VariantOrder::parse(&read(dir.join("variant-order.tsv"))).unwrap();
    let core_lex = Lexicon::parse_layers(&read(dir.join("mcbpmf-data.txt")), &always.iter().map(|(t, l)| (t.as_str(), *l)).collect::<Vec<_>>(), Some(&variants)).unwrap();
    real_with(core_lex)
}

/// The always-on core mapped from a `lexicon-core.sjlx` built from data/lexicon (docs/spec/lexicon-binary.md §7), loaded the engine's way: from a
/// data folder of links to data/lexicon's files plus the image (the image never goes into data/lexicon itself). The folder is removed again.
#[cfg(unix)]
fn mapped_core() -> Lexicon {
    let dir = root().join("data/lexicon");
    let tmp = std::env::temp_dir().join(format!("shanjie-pack-layer-mapped-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    for e in std::fs::read_dir(&dir).unwrap() {
        let e = e.unwrap();
        std::os::unix::fs::symlink(e.path(), tmp.join(e.file_name())).unwrap();
    }
    core::lexbin::write_atomic(&tmp.join(core::engine::LEXICON_BIN_FILE), &core::lexbin::build_image(&dir).unwrap()).unwrap();
    let (lex, _) = core::engine::load_lexicon_packs_detailed(&tmp, None).unwrap();
    std::fs::remove_dir_all(&tmp).unwrap();
    assert_eq!(lex.core_source(), "mmap");
    lex.core_view()
}

fn real_with(core_lex: Lexicon) -> Real {
    let (dir, lmdir) = (root().join("data/lexicon"), root().join("data/lm"));
    let lm = Lm::load(&lmdir.join("bigram.sjlm")).expect("model");
    let base = read(dir.join("mcbpmf-data.txt"));
    let always = vec![(read(dir.join("overlay-add.tsv")), OverlayLayer::Overlay), (read(dir.join("sandhi-add.tsv")), OverlayLayer::Sandhi), (read(dir.join("names-add.tsv")), OverlayLayer::Names)];
    let variants = VariantOrder::parse(&read(dir.join("variant-order.tsv"))).unwrap();
    let demote = Demote::parse(&read(dir.join("demote.tsv"))).unwrap();
    let core_capped_text = Arc::new(CappedCore::build(&core_lex, &capping_overlay(&dir, "").unwrap(), "", &lm, Some(&demote), None));
    let core_capped = Arc::new(capped_core_streamed(&core_lex, &dir, &lm, Some(&demote)).unwrap());
    // The mapped run (`root`): the mapped core gets the mapped index, as `load_lm` gives it; without the file this does nothing.
    if core_lex.core_source() == "mmap" {
        core::engine::attach_predidx(&core_lex, &core_capped, &dir, &lm).unwrap();
    }
    let colloq_table = Arc::new(core::colloquial::ColloquialTable::load(&lmdir.join("colloquial.sjlm")).unwrap());
    let rd_core = load_reading_decode(&core_lex, &dir).unwrap();
    Real { protect: read(dir.join("rerank-protect.tsv")), digits: DigitTable::parse(&read(dir.join("digits.tsv"))).expect("digits.tsv"), dir, base, always, variants, demote, lm, core_lex, core_capped, core_capped_text, colloq_table, rd_core }
}

/// The seven comparisons of one mask; the first difference of each that differs.
fn check_mask(r: &Real, mask: u32) -> Vec<String> {
    let (pdir, lmdir, lm) = (root().join("data/packs"), root().join("data/lm"), &r.lm);
    let pack_text = read_packs_detailed(&pdir, mask).unwrap();
    let oov = read_packs_detailed(&pdir, mask & PACK_OOV).unwrap();
    // A: one text. B: the layer over the shared core, capped from what the layer knows (the engine's path).
    let rest = read_packs_detailed(&pdir, mask & !PACK_OOV).unwrap();
    let mut layers: Vec<(&str, OverlayLayer)> = r.always.iter().map(|(t, l)| (t.as_str(), *l)).collect();
    layers.extend([(oov.as_str(), OverlayLayer::PackOov), (rest.as_str(), OverlayLayer::PackOther)]);
    let a = Arc::new(Lexicon::parse_layers(&r.base, &layers, Some(&r.variants)).unwrap().with_protected(&r.protect).unwrap());
    let ca = CappedLexicon::with_packs(a.clone(), &capping_overlay(&r.dir, &pack_text).unwrap(), &oov, lm, Some(&r.demote)).unwrap();
    let b = Arc::new(r.core_lex.with_layer_exempt(&pack_text, oov.len()).unwrap().with_protected(&r.protect).unwrap());
    let cb = CappedLexicon::layered(b.clone(), r.core_capped.clone(), lm, Some(&r.demote)).unwrap();
    // The same over the capped core built from the files' text, and the text route on the layered lexicon (the evaluation CLI's); with the unseen
    // ceiling the texts are what `with_packs_ceil` takes (the core's part and the layer's part both get it).
    let cb_text = CappedLexicon::layered(b.clone(), r.core_capped_text.clone(), lm, Some(&r.demote)).unwrap();
    let overlay_text = capping_overlay(&r.dir, &pack_text).unwrap();
    let cw = CappedLexicon::with_packs(b.clone(), &overlay_text, &oov, lm, Some(&r.demote)).unwrap();
    let ceil = Some(0.5);
    let ca_ceil = CappedLexicon::with_packs_ceil(a.clone(), &overlay_text, &oov, lm, Some(&r.demote), ceil).unwrap();
    let cb_ceil = CappedLexicon::with_packs_ceil(b.clone(), &overlay_text, &oov, lm, Some(&r.demote), ceil).unwrap();
    let mut bad = Vec::new();
    let mut note = |what: &str, c: Check| {
        if let Err(e) = c {
            bad.push(format!("mask {mask} {what}: {e}"));
        }
    };
    note("lexicon", same_lexicon(&a, &b));
    note("capped", same_capped(&ca, &cb, lm));
    note("capped over the text-built core", same_capped(&ca, &cb_text, lm));
    note("capped by the text route on the layered lexicon", same_capped(&ca, &cw, lm));
    note("capped with the unseen ceiling", same_capped(&ca_ceil, &cb_ceil, lm));
    note("the unseen ceiling is in play", if ca.readings(lm).zip(ca_ceil.readings(lm)).any(|(x, y)| x.1 != y.1) { Ok(0) } else { Err("it changed no score".into()) });
    let (ia, ib) = (ca.predict_index(lm), cb.predict_index(lm));
    note("index", same_index(ia, ib, &a, lm, true));
    let all = r.digits.all_words();
    let (wa, wb) = (ia.digit_words(&all), ib.digit_words_shared(&all));
    let mut dw = if wa.rows() == wb.rows() { Ok(wa.rows().len()) } else { Err("the best entries differ".to_string()) };
    for v in ["<s>", "我", "第", "有"] {
        let row = |i: &Index, w| predict_digits(i, lm, &r.digits, w, lm.scoring(Profile::Chat), v, &[], 5000).into_iter().map(|(w, s, r)| (w, s.to_bits(), r)).collect::<Vec<_>>();
        if row(ia, &wa) != row(ib, &wb) {
            dw = Err(format!("the row after digits and {v} differs"));
        }
    }
    note("digit words", dw);
    note("legal tails", same_legal(&Legal::new(ca.readings(lm)), &cb.legal(lm), &a));
    let ka = Colloquial::load_from_dir(&lmdir.join("colloquial.sjlm"), &r.dir, Some(&pack_text)).unwrap();
    let kb = Colloquial::with_table_lexicon(r.colloq_table.clone(), b.clone());
    let words: HashSet<&str> = keys_of(&a).iter().flat_map(|k| a.entries(k)).map(|e| e.0).collect();
    note("colloquial k", words.iter().find(|w| ka.k(&[**w]) != kb.k(&[**w])).map_or(Ok(words.len()), |w| Err(format!("k of {w}: text {} layer {} one-text lexicon {} layered lexicon {}", ka.k(&[*w]), kb.k(&[*w]), a.is_overlay_only(w), b.is_overlay_only(w)))));
    // The reading table of the core against the one built from the whole lexicon (the shipping packs have no one-syllable row).
    let rd_a = load_reading_decode(&a, &r.dir).unwrap();
    let mut rd = Ok(0);
    for k in keys_of(&a).iter().filter(|k| k.len() == 1) {
        for (w, _) in a.entries(k) {
            if rd_a.logp(&a, &k[0], w).map(f64::to_bits) != r.rd_core.logp(&b, &k[0], w).map(f64::to_bits) {
                rd = Err(format!("{w} {}", k[0]));
            }
        }
    }
    note("reading table", rd);
    bad
}

/// docs/spec/lexicon-and-packs.md §1: for every pack mask the lexicon with the packs as a layer answers as the lexicon parsed from one text.
#[test]
#[cfg_attr(debug_assertions, ignore = "builds 64 lexicons of the real data and walks every prediction bucket: far too slow in an opt-level 1 debug build; the release core job and make test-rust run it")]
fn every_pack_mask_reads_as_the_lexicon_parsed_from_one_text() {
    let bad = all_masks(&real());
    assert!(bad.is_empty(), "{} of 224 comparisons differ:\n{}", bad.len(), bad.join("\n"));
}

/// docs/spec/lexicon-binary.md §8: the same 32 masks with the core mapped from `lexicon-core.sjlx`, and that core against the one built from the
/// text (syllables, every reading's entries and scores bit for bit, every word's by_word answer, the manual set).
#[cfg(unix)]
#[test]
#[cfg_attr(debug_assertions, ignore = "builds 64 lexicons of the real data and walks every prediction bucket: far too slow in an opt-level 1 debug build; the release core job and make test-rust run it")]
fn every_pack_mask_reads_as_the_lexicon_parsed_from_one_text_over_the_mapped_core() {
    let r = real_with(mapped_core());
    assert_eq!(r.core_capped.index_source(), if std::env::var_os("SHANJIE_TEST_ROOT").is_some() { "mmap" } else { "text" });
    let dir = root().join("data/lexicon");
    let always: Vec<(String, OverlayLayer)> = vec![(read(dir.join("overlay-add.tsv")), OverlayLayer::Overlay), (read(dir.join("sandhi-add.tsv")), OverlayLayer::Sandhi), (read(dir.join("names-add.tsv")), OverlayLayer::Names)];
    let text = Lexicon::parse_layers(&r.base, &always.iter().map(|(t, l)| (t.as_str(), *l)).collect::<Vec<_>>(), Some(&r.variants)).unwrap();
    assert_eq!((text.core_source(), r.core_lex.core_source()), ("text", "mmap"));
    if let Err(e) = same_lexicon(&text, &r.core_lex) {
        panic!("the mapped core differs from the text-built core: {e}");
    }
    let bad = all_masks(&r);
    assert!(bad.is_empty(), "{} of 224 comparisons differ over the mapped core:\n{}", bad.len(), bad.join("\n"));
}

/// `check_mask` for every pack mask, on up to 8 threads; the differences.
fn all_masks(r: &Real) -> Vec<String> {
    let next = std::sync::atomic::AtomicU32::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut bad = Vec::new();
                    loop {
                        let mask = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if mask > 31 {
                            return bad;
                        }
                        bad.extend(check_mask(r, mask));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    })
}

/// The words of the pack rows `pack_text` that equal a word of a colloquial row of `core` (the one case where the two ways to build the lexicon cap
/// a word differently, docs/spec/lexicon-and-packs.md §1.5).
fn colloq_clash(core: &Lexicon, pack_text: &str) -> Vec<String> {
    let colloq: HashSet<String> = core.colloq_rows().into_iter().map(|r| r.1).collect();
    pack_text.lines().filter_map(|l| l.split('\t').nth(1)).filter(|w| colloq.contains(*w)).map(String::from).collect()
}

/// The guard sees what it guards: a pack word equal to a word of a colloquial row of the core is reported, an unrelated one is not.
#[test]
fn the_guard_sees_a_pack_word_equal_to_a_colloquial_word() {
    let core = Lexicon::parse_with(BASE, Some(&format!("{OVERLAY}ㄅㄚ\t叭\t-4\t{COLLOQ_TAG}\n"))).unwrap();
    assert_eq!(colloq_clash(&core, "ㄇㄚ\t麻\t-1\tacg\nㄇㄚ\t叭\t-1\tacg\n"), ["叭"]);
    assert!(colloq_clash(&core, "ㄇㄚ\t麻\t-1\tacg\n").is_empty());
}

/// The paths the shipping data never takes are only covered by the random lexicons and the small texts: a pack word the core has too (the cap
/// then touches core readings), a one-syllable pack row (the reading table is then built again), a colloquial row among the packs' rows (the layer
/// refuses it), and a pack word equal to a word of the core's colloquial rows (the two ways to build the lexicon then cap that word differently: the
/// one-text lexicon caps the colloquial row by the pack's rule, the layer leaves it as the core capped it). The day a pack has any of them, this says
/// which pack and which word.
#[test]
fn no_shipping_pack_has_a_word_of_the_core_or_a_one_syllable_row_or_a_colloquial_row_or_a_word_of_one() {
    let dir = root().join("data/lexicon");
    let always = join(join(read(dir.join("overlay-add.tsv")), &read(dir.join("sandhi-add.tsv"))), &read(dir.join("names-add.tsv")));
    let core = Lexicon::parse_with(&read(dir.join("mcbpmf-data.txt")), Some(&always)).unwrap();
    let colloq: HashSet<String> = core.colloq_rows().into_iter().map(|r| r.1).collect();
    assert!(colloq.len() > 5, "premise: the core has colloquial rows ({})", colloq.len());
    for (_, f) in PACK_FILES {
        let text = read(root().join("data/packs").join(f));
        let l = core.with_layer(&text).unwrap();
        assert_eq!((l.layer_shared_words(), l.layer_has_single()), (0, false), "{f}: (words the always-on lexicon has too, a one-syllable row)");
        let tagged = text.lines().filter(|l| l.split('\t').nth(3) == Some(COLLOQ_TAG)).count();
        assert_eq!(tagged, 0, "{f}: colloquial rows among the pack rows");
        let clash = colloq_clash(&core, &text);
        assert!(clash.is_empty(), "{f}: words equal to a word of a colloquial row of the core: {clash:?}");
    }
}

/// A colloquial row among the packs' rows fails the layer's build with its own error naming the row; the lexicon parsed from one text takes it.
#[test]
fn the_layer_refuses_a_colloquial_row_the_one_text_lexicon_takes() {
    let colloq_row = format!("ㄅㄚ\t叭\t-4\t{COLLOQ_TAG}\n");
    let core = Lexicon::parse_with(BASE, Some(OVERLAY)).unwrap();
    let pack = format!("ㄇㄚ\t麻\t-1\tacg\n{colloq_row}");
    assert_eq!(core.with_layer(&pack).err(), Some(Error::LayerColloqRow { row: 2 }), "the row's number over the layer's rows");
    assert_eq!(core.with_layer_exempt(&pack, 0).err(), Some(Error::LayerColloqRow { row: 2 }));
    let text = format!("{OVERLAY}{pack}");
    let one = Lexicon::parse_with(BASE, Some(&text)).unwrap();
    assert!(one.is_overlay_only("叭"), "parsed from one text, a colloquial pack row is an overlay-only word");
    assert!(!core.with_layer("ㄇㄚ\t麻\t-1\tacg\n").unwrap().is_overlay_only("叭"));
}

/// docs/spec/decoder.md §2.3: both spellings of every variant-order row are rows of the always-on lexicon, so the table holds whatever packs are on.
#[test]
fn every_shipped_variant_order_row_holds_without_a_pack() {
    let dir = root().join("data/lexicon");
    let always = join(join(read(dir.join("overlay-add.tsv")), &read(dir.join("sandhi-add.tsv"))), &read(dir.join("names-add.tsv")));
    let table = read(dir.join("variant-order.tsv"));
    let rows = table.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).count();
    let core = Lexicon::parse_with_variants(&read(dir.join("mcbpmf-data.txt")), Some(&always), Some(&VariantOrder::parse(&table).unwrap())).unwrap();
    assert!(rows > 10 && core.variant_rows().count() == rows, "{rows} rows, {} hold", core.variant_rows().count());
}

#[test]
fn a_variant_order_row_naming_a_spelling_only_the_layer_has_fails_the_load() {
    let v = VariantOrder::parse("ㄅㄚ\t叭\t八\tt\n").unwrap();
    let pack = "ㄅㄚ\t叭\t-5\tacg\n";
    assert!(Lexicon::parse_with_variants(BASE, Some(&format!("{OVERLAY}{pack}")), Some(&v)).is_ok(), "premise: parsed from one text the row holds");
    let core = Lexicon::parse_with_variants(BASE, Some(OVERLAY), Some(&v));
    assert_eq!(core.err(), Some(Error::BadVariantOrder { line: 1 }), "the always-on lexicon is built first, and the row does not hold there");
}

// ---- random small lexicons ----

struct Rng(u64);
impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.next(v.len())]
    }
}

const SYLS: [&str; 7] = ["ㄅㄚ", "ㄅㄚˋ", "ㄇㄚ", "ㄇㄚˇ", "ㄉㄚˋ", "ㄒㄧㄠˇ", "ㄓㄨㄥ"];
const PACK_SYLS: [&str; 9] = ["ㄅㄚ", "ㄅㄚˋ", "ㄇㄚ", "ㄇㄚˇ", "ㄉㄚˋ", "ㄒㄧㄠˇ", "ㄓㄨㄥ", "ㄆㄧㄚ", "ㄎㄨㄟˊ"];
const CHARS: [&str; 12] = ["大", "小", "中", "人", "山", "水", "天", "地", "明", "白", "好", "我"];
const SCORES: [&str; 6] = ["-3", "-4", "-4", "-5.5", "-6", "-4"];

fn row(r: &mut Rng, syls: &[&str]) -> (String, String) {
    let n = 1 + r.next(3);
    ((0..n).map(|_| r.pick(syls)).collect::<Vec<_>>().join("-"), (0..n).map(|_| r.pick(&CHARS)).collect())
}


/// One seed's rounds: (built both ways, the first differences).
fn fuzz(lm: &Lm, rounds: usize, seed: u64) -> (usize, bool) {
    let mut r = Rng(seed);
    let (mut ok, mut built, mut errors, mut layered_rows) = (true, 0, HashMap::<String, usize>::new(), 0);
    for round in 0..rounds {
        let nan = r.next(40) == 0;
        let score = |r: &mut Rng| if nan && r.next(6) == 0 { "nan" } else { r.pick(&SCORES) }.to_string();
        let mut base = String::new();
        let mut pairs: Vec<(String, String)> = Vec::new();
        for _ in 0..(10 + r.next(30)) {
            let (k, w) = row(&mut r, &SYLS);
            base += &format!("{k} {w} {}\n", score(&mut r));
            pairs.push((k, w));
        }
        let mut overlay = String::new();
        for _ in 0..r.next(12) {
            let (k, w) = row(&mut r, &SYLS);
            // Mostly a row the lexicon does not have yet under the reading (a repeat is an error of the core, the same both ways).
            if pairs.contains(&(k.clone(), w.clone())) && r.next(20) != 0 {
                continue;
            }
            overlay += &format!("{k}\t{w}\t{}\t{}\n", score(&mut r), r.pick(&["wikt", "manual", "names"]));
            pairs.push((k, w));
        }
        // Colloquial rows of the core (docs/spec/decoder.md §8.7), some under a syllable only the packs and these rows have, some under a reading the
        // core has: the packs' rows never hold a word of them (the layer's build and the one-text build then cap those words alike).
        let mut colloq_words: HashSet<String> = HashSet::new();
        for _ in 0..r.next(4) {
            let syls: &[&str] = if r.next(2) == 0 { &SYLS } else { &PACK_SYLS };
            let (k, w) = row(&mut r, syls);
            overlay += &format!("{k}\t{w}\t{}\t{COLLOQ_TAG}\n", score(&mut r));
            colloq_words.insert(w);
        }
        // The pack rows: the forced-tag pack first (as the engine reads it), then another; sometimes a word the core has, a repeat, a bad row.
        let (mut oov, mut rest) = (String::new(), String::new());
        for i in 0..r.next(14) {
            let (mut k, mut w) = row(&mut r, &PACK_SYLS);
            if r.next(5) == 0 {
                let p = &pairs[r.next(pairs.len())];
                (k, w) = if r.next(3) == 0 { p.clone() } else if p.0.split('-').count() == k.split('-').count() { (k, p.1.clone()) } else { (p.0.clone(), w.chars().cycle().take(p.0.split('-').count()).collect()) };
            }
            if colloq_words.contains(&w) {
                continue;
            }
            let line = if r.next(60) == 0 { format!("{k}\t{w}\n") } else { format!("{k}\t{w}\t{}\t{}\n", score(&mut r), if i % 2 == 0 { r.pick(&["acg", "acg-oov", "acg"]) } else { r.pick(&["it", "manual", "beauty", "acg-oov"]) }) };
            if i % 2 == 0 { oov += &line } else { rest += &line }
        }
        let pack = format!("{oov}{rest}");
        // Variant rows over two words of one reading of the core.
        let mut vt = String::new();
        let mut used: Vec<&str> = Vec::new();
        for _ in 0..r.next(3) {
            let (k, less) = &pairs[r.next(pairs.len())];
            if let Some((_, more)) = pairs.iter().find(|(k2, w2)| k2 == k && w2 != less) {
                if !used.contains(&less.as_str()) && !used.contains(&more.as_str()) {
                    vt += &format!("{k}\t{less}\t{more}\tfuzz\n");
                    used.extend([less.as_str(), more.as_str()]);
                }
            }
        }
        let Ok(variants) = VariantOrder::parse(&vt) else { continue };
        let a = Lexicon::parse_with_variants(&base, Some(&format!("{overlay}{pack}")), Some(&variants));
        let b = Lexicon::parse_with_variants(&base, Some(&overlay), Some(&variants)).and_then(|c| c.with_layer_exempt(&pack, oov.len()));
        let (a, b) = match (a, b) {
            (Err(x), Err(y)) if x == y => {
                *errors.entry(format!("{x}").split(" (").next().unwrap().to_string()).or_default() += 1;
                continue;
            }
            (Ok(a), Ok(b)) => (Arc::new(a), Arc::new(b)),
            (x, y) => {
                ok = false;
                println!("pack-layer check: fuzz round={round} seed={seed} RESULT DIFFERS {:?} / {:?}\nbase:\n{base}overlay:\n{overlay}pack:\n{pack}variants:\n{vt}", x.err(), y.err());
                continue;
            }
        };
        built += 1;
        layered_rows += b.layer_stats().0;
        let mut fail = |what: &str, e: String| {
            ok = false;
            println!("pack-layer check: fuzz round={round} seed={seed} {what} DIFFERENT {e}\nbase:\n{base}overlay:\n{overlay}pack:\n{pack}variants:\n{vt}");
        };
        if let Err(e) = same_lexicon(&a, &b) {
            fail("lexicon", e);
            continue;
        }
        // A demotion row on some entry (one reading, or every reading).
        let (dk, dw) = &pairs[r.next(pairs.len())];
        let demote = Demote::parse(&format!("{}\t{dw}\t1.5\tfuzz\tfuzz\n", if r.next(2) == 0 { "*" } else { dk })).unwrap();
        let cap_text = format!("{overlay}{pack}");
        let ca = CappedLexicon::with_packs(a.clone(), &cap_text, &oov, &lm, Some(&demote));
        let core = Arc::new(CappedCore::build(&b.core_view(), &overlay, "", &lm, Some(&demote), None));
        let cb = CappedLexicon::layered(b.clone(), core, &lm, Some(&demote));
        let cw = CappedLexicon::with_packs(b.clone(), &cap_text, &oov, &lm, Some(&demote));
        let (Some(ca), Some(cb), Some(cw)) = (ca, cb, cw) else {
            fail("capped", "one side refused the demotion table".into());
            continue;
        };
        if let Err(e) = same_capped(&ca, &cb, &lm).and(same_capped(&ca, &cw, &lm)) {
            fail("capped", e);
            continue;
        }
        // The unseen ceiling reaches both parts alike.
        let ceil = Some(0.5);
        match (CappedLexicon::with_packs_ceil(a.clone(), &cap_text, &oov, &lm, Some(&demote), ceil), CappedLexicon::with_packs_ceil(b.clone(), &cap_text, &oov, &lm, Some(&demote), ceil)) {
            (Some(x), Some(y)) => {
                if let Err(e) = same_capped(&x, &y, &lm) {
                    fail("capped with the unseen ceiling", e);
                    continue;
                }
            }
            _ => {
                fail("capped with the unseen ceiling", "one side refused the demotion table".into());
                continue;
            }
        }
        if nan {
            continue; // a score that is not a number has no place in the index's order
        }
        if let Err(e) = same_index(ca.predict_index(&lm), cb.predict_index(&lm), &a, &lm, true) {
            fail("index", e);
        }
        if let Err(e) = same_legal(&Legal::new(ca.readings(&lm)), &cb.legal(&lm), &a) {
            fail("legal", e);
        }
    }
    let mut errs: Vec<_> = errors.into_iter().collect();
    errs.sort();
    println!("pack-layer check: fuzz rounds={rounds} seed={seed} built_both_ways={built} same_error={errs:?} layer_entries_total={layered_rows} result={}", if ok { "same" } else { "DIFFERENT" });
    (built, ok)
}


/// Ties, repeats, bad rows, variant rows, words of both parts, forced words, scores that are not numbers: both ways give the same lexicon,
/// capped lexicon, index and legal tails, or the same error.
#[test]
fn random_small_lexicons_read_the_same_both_ways() {
    let lm = Lm::load(&root().join("data/lm/bigram.sjlm")).expect("model");
    for seed in [11, 12] {
        let (built, ok) = fuzz(&lm, 2000, seed);
        assert!(ok, "seed {seed}: a round differs (printed above)");
        assert!(built > 500, "seed {seed}: only {built} rounds built both ways");
    }
}
