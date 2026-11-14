use crate::eval::*;
use crate::*;

fn lex(s: &str) -> Lexicon {
    Lexicon::parse(s).unwrap()
}
fn v(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}
fn top(l: &Lexicon, syls: &[&str]) -> Vec<String> {
    decode(l, &v(syls), &mut NoLearning).unwrap().iter().map(|(_, w)| w.concat()).collect()
}

#[test]
fn lexicon_parse_rules() {
    let l = lex("# c\n_ skip\na 甲 -1.0\nb 乙\na-b 甲乙 -2 extra\na-b 甲 -1\na-b 甲乙 -2.0\na 丙 -3\na 丁 -1.0\na 甲 -1.0\n");
    // comment, underscore, wrong column count, length mismatch skipped
    assert_eq!(l.reading_count(), 2); // only a and a-b survive
    assert_eq!(l.entries(&v(&["a", "b"])).len(), 1);
    assert_eq!(l.max_len, 2);
    // duplicates kept, stable sort by score desc: 甲 -1, 丁 -1, 甲 -1 (file order), 丙 -3
    let a: Vec<&str> = l.entries(&v(&["a"])).iter().map(|(w, _)| *w).collect();
    assert_eq!(a, ["甲", "丁", "甲", "丙"]);
    // by_word: first occurrence wins on a tie
    assert_eq!(l.word_info("甲").unwrap().1, -1.0);
}

#[test]
fn by_word_strictly_greater_replaces() {
    let l = lex("a 甲 -2.0\nb 甲 -1.0\nc 甲 -1.0\n");
    assert_eq!(l.word_info("甲").unwrap().0, v(&["b"]));
}

#[test]
fn to_syllables_strict_greater_and_none() {
    let l = lex("a 甲 -1.0\nb 乙 -1.0\na-b 甲乙 -2.0\n");
    // tie between 甲+乙 and 甲乙: first found (L=1 at i=1, then at i=2 L=1 -> -2.0; L=2 -2.0 not strictly greater)
    assert_eq!(l.to_syllables("甲乙").unwrap(), v(&["a", "b"]));
    assert!(l.to_syllables("甲丙").is_none());
}

/// Fails if sorting becomes unstable or a replaced candidate moves to the end.
#[test]
fn decode_tie_and_replacement_order() {
    let l = lex("a 甲 -1.0\na 丙 -1.5\nb 乙 -1.0\nb 丁 -1.0\na-b 丙乙 -2.0\n");
    // all of 甲乙, 丙乙(replaced in place), 甲丁 score -2.0; insertion order decides.
    assert_eq!(top(&l, &["a", "b"]), ["甲乙", "丙乙", "甲丁", "丙丁"]);
    // swapping file order of tied words flips the winner (stable by_reading sort)
    let l2 = lex("a 甲 -1.0\nb 丁 -1.0\nb 乙 -1.0\n");
    assert_eq!(top(&l2, &["a", "b"])[0], "甲丁");
}

#[test]
fn beam_truncates_to_32() {
    let s: String = (0..12).map(|i| format!("a {} -1.0\n", char::from_u32(0x4e00 + i).unwrap())).collect();
    let l = lex(&s);
    let n = decode(&l, &v(&["a", "a", "a"]), &mut NoLearning).unwrap().len();
    assert_eq!(n, BEAM);
}

#[test]
fn replacement_needs_strictly_greater_score() {
    // 甲+乙 and 甲乙 tie at -2.0; the first-inserted split must survive (docs/spec/decoder.md §4.1, strict >).
    // The surface string is identical either way, so only the word split shows it — and learners key on it.
    let l = lex("a 甲 -1.0\nb 乙 -1.0\na-b 甲乙 -2.0\n");
    assert_eq!(decode(&l, &v(&["a", "b"]), &mut NoLearning).unwrap()[0].1, ["甲", "乙"]);
}

#[test]
fn per_key_expands_twelve_words() {
    let text: String = "一二三四五六七八九十百千萬".chars().enumerate()
        .map(|(i, c)| format!("a {c} -{}.0\n", i + 1)).collect();
    assert_eq!(decode(&lex(&text), &v(&["a"]), &mut NoLearning).unwrap().len(), PER_KEY);
    assert_eq!(PER_KEY, 12);
}

#[test]
fn learners_follow_prototype() {
    let l = lex("a 甲 -1.0\na 乙 -2.0\n");
    let key = v(&["a"]);
    let mut g = GlobalBoost::new(&l);
    g.observe("<s>", &key, "乙");
    assert!((g.bonus("x", &key, "乙") - 1.01).abs() < 1e-12);
    let mut c = ContextKeyed::new(&l);
    c.observe("p", &key, "乙");
    assert_eq!(c.bonus("q", &key, "乙"), 0.0);
    assert!(c.bonus("p", &key, "乙") > 1.0);
    let mut p = Promotion::new(&l);
    p.observe("", &key, "乙");
    assert_eq!(p.bonus("", &key, "乙"), 0.5);
    p.observe("", &key, "乙");
    p.observe("", &key, "乙");
    assert!((p.bonus("", &key, "乙") - 1.01).abs() < 1e-12);
}

#[test]
fn python_round_and_repr() {
    assert_eq!(pyround(1.0, 3), "1.0");
    assert_eq!(pyround(0.0, 3), "0.0");
    assert_eq!(pyround(41.0 / 64.0, 3), "0.641");
    assert_eq!(pyround(0.5, 1), "0.5");
    // 0.125 is exactly representable: Python round(0.125, 2) == 0.12 (half-even)
    assert_eq!(pyround(0.125, 2), "0.12");
    // 2.675 is below the tie in binary: Python round(2.675, 2) == 2.67
    assert_eq!(pyround(2.675, 2), "2.67");
}

/// docs/spec/evaluation.md §3.3: word pairs first, then single characters where the row syllable is in the
/// pair's reading condition; the order is observable on a table where each step undoes the other.
#[test]
fn forms_apply_order_and_reading_condition() {
    let f = Forms::parse("# h\nword\t溼地\t濕地\nchar\t濕\t溼\tㄕ,ㄕ˙\n").unwrap();
    // word step first: 濕地 is not a word key, so the char step makes 溼地; the other order would end at 濕地
    assert_eq!(f.apply("濕地", &v(&["ㄕ", "ㄉㄧˋ"])), "溼地");
    assert_eq!(f.apply("溼地", &v(&["ㄕ", "ㄉㄧˋ"])), "溼地");
    // the reading condition decides per position; a syllable count that differs from the sentence skips the char step only
    assert_eq!(f.apply("濕", &v(&["ㄒㄧˊ"])), "濕");
    assert_eq!(f.apply("濕", &v(&["ㄕ˙"])), "溼");
    assert_eq!(f.apply("濕a", &v(&["ㄕ"])), "濕a");
    assert_eq!(f.apply("溼地a", &v(&["ㄕ"])), "濕地a");
    // the skip is reported by `apply_checked`, which is where the CLI's count comes from
    assert!(f.apply_checked("濕", &v(&["ㄕ"])).1 && !f.apply_checked("濕a", &v(&["ㄕ"])).1);
    // malformed, duplicate or multi-character `char` lines are errors carrying only the line number
    for bad in ["word\t甲\n", "char\t濕\t溼\n", "char\t濕濕\t溼\tㄕ\n", "char\t濕\t溼\t\n", "other\ta\tb\n", "word\ta\tb\nword\ta\tc\n", "word\t甲乙\t丙\n", "char\t濕\t溼\tㄕ\nchar\t濕\t沉\tㄕ\n"] {
        assert!(matches!(Forms::parse(bad), Err(Error::BadForms { .. })), "{bad:?}");
    }
}

/// The shipped table (eval/forms.tsv) on the cases of docs/spec/evaluation.md §3, judged as the scorer does: Lenient, then Forms.
#[test]
fn forms_shipped_table_cases() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let f = Forms::parse(&std::fs::read_to_string(root.join("eval/forms.tsv")).unwrap()).unwrap();
    let l = Lenient::parse(&std::fs::read_to_string(root.join("eval/variants.tsv")).unwrap()).unwrap();
    let same = |a: &str, b: &str, syls: &[&str]| f.apply(&l.apply(a), &v(syls)) == f.apply(&l.apply(b), &v(syls));
    assert!(same("潮濕", "潮溼", &["ㄔㄠˊ", "ㄕ"]));
    assert!(!same("潮濕", "潮溼", &["ㄔㄠˊ", "ㄒㄧˊ"]), "濕 read ㄒㄧˊ is not swapped");
    assert!(!same("沈", "沉", &["ㄕㄣˇ"]), "surname 沈 stays strict");
    assert!(same("沈", "沉", &["ㄔㄣˊ"]));
    assert!(same("姐姐", "姊姊", &["ㄐㄧㄝˇ", "ㄐㄧㄝ˙"]));
    assert!(!same("小姐", "小姊", &["ㄒㄧㄠˇ", "ㄐㄧㄝˇ"]));
}

#[test]
fn lenient_comparison() {
    assert_eq!(char_map("她妳它牠嘗周臺裏"), "他你他他嚐週台裡");
    assert_eq!(char_map("abc甲"), "abc甲");
    // longest match wins; the char map runs first; untouched text passes through
    let l = Lenient::parse("# note\n甲乙\t丙丁\n甲乙戊\t己己己\n台北\t北台\n").unwrap();
    assert_eq!(l.apply("甲乙戊甲乙x"), "己己己丙丁x");
    assert_eq!(l.apply("臺北"), "北台");
    assert_eq!(l.apply("abc"), "abc");
    // malformed or duplicate lines are errors carrying only the line number
    assert_eq!(Lenient::parse("# h\n甲乙\n").err(), Some(Error::BadVariants { line: 2 }));
    assert_eq!(Lenient::parse("甲乙\t丙\t丁\n").err(), Some(Error::BadVariants { line: 1 }));
    assert_eq!(Lenient::parse("甲乙\t丙丁\n甲乙\t戊己\n").err(), Some(Error::BadVariants { line: 2 }));
    // an empty table leaves only the char map
    assert_eq!(Lenient::parse("# only a header\n").unwrap().apply("臺甲乙"), "台甲乙");
}

#[test]
fn three_column_rows_and_check_readings() {
    let l = lex("a 甲 -1.0\nb 乙 -1.0\n");
    let rows = parse_rows("# c\n\n|甲乙\nctx|甲乙|a b\n|甲乙|b a\n").unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows[0].reading.is_none());
    assert_eq!(rows[1].ctx, "ctx");
    assert_eq!(rows[1].reading, Some(v(&["a", "b"])));
    // second reading disagrees with to_syllables: caught
    assert_eq!(check_readings(&l, &rows), (2, 1));
    // confirmed reading is used as-is (not run through to_syllables)
    let (m, _) = evaluate(&l, &Lenient::parse("").unwrap(), &rows[1..2], |_| {}).unwrap();
    assert_eq!(m.sent_acc, 1.0);
    // rows with a reading survive the usable() filter even if to_syllables fails
    let r = parse_rows("|丙|a\n").unwrap();
    assert_eq!(usable(&l, r).len(), 1);
}

#[test]
fn r2_errors_never_contain_input() {
    const MARK: &str = "ZQXMARKER";
    // bad score token carrying the marker, with a marker reading and word as well
    let e = Lexicon::parse(&format!("{MARK} {MARK} {MARK}\n")).err().unwrap();
    assert!(!format!("{e} {e:?}").contains(MARK));
    assert!(!e.to_string().contains(MARK));
    assert!(!lex_err_text(&format!("{MARK}-{MARK} 甲乙 {MARK}")).contains(MARK));
    // empty lexicon
    assert!(!Lexicon::parse("").err().unwrap().to_string().contains(MARK));
    // decode with an unknown syllable
    let l = lex("a 甲 -1.0\n");
    let e = decode(&l, &v(&[MARK]), &mut NoLearning).unwrap_err();
    assert!(!e.to_string().contains(MARK));
    // row with no separator
    let e = parse_rows(&format!("{MARK}\n")).err().unwrap();
    assert!(!e.to_string().contains(MARK));
    // reading failure on a sentence
    let e = row_syllables(&l, &parse_rows(&format!("|{MARK}\n")).unwrap()[0]).unwrap_err();
    assert!(!e.to_string().contains(MARK));
}

fn lex_err_text(s: &str) -> String {
    Lexicon::parse(s).err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn overlay_duplicate_of_base_entry_is_error() {
    let e = Lexicon::parse_with("a 甲 -1.0\n", Some("a\t甲\t-2.0\twikt\n")).err().unwrap();
    assert_eq!(e, Error::OverlayDuplicate { word_len: 1 });
    assert!(!e.to_string().contains('甲'));
}

#[test]
fn overlay_tie_sorts_base_first_then_file_order() {
    let l = Lexicon::parse_with("a 甲 -1.0\na 丙 -3.0\n", Some("a\t乙\t-1.0\twikt\na\t丁\t-1.0\twikt\na\t戊\t-0.5\twikt\n")).unwrap();
    let a: Vec<&str> = l.entries(&v(&["a"])).iter().map(|(w, _)| *w).collect();
    assert_eq!(a, ["戊", "甲", "乙", "丁", "丙"]);
}

// L 的前置守門：重構前先固定這三個行為，golden 碰不到它們。

#[test]
fn learner_word_score_takes_last_duplicate() {
    // dict(by_reading[key])[word]：同讀音重複的詞取最後一筆（-3.0），不是第一筆（-2.0）
    let l = lex("a 甲 -1.0\na 乙 -2.0\na 乙 -3.0\n");
    let key = v(&["a"]);
    let mut g = GlobalBoost::new(&l);
    g.observe("<s>", &key, "乙");
    assert!((g.bonus("x", &key, "乙") - 2.01).abs() < 1e-12);
}

#[test]
fn overlay_duplicate_within_overlay_is_error() {
    let e = Lexicon::parse_with("a 甲 -1.0\n", Some("a\t乙\t-2.0\twikt\na\t乙\t-3.0\tzhwiki\n")).err().unwrap();
    assert_eq!(e, Error::OverlayDuplicate { word_len: 1 });
}

#[test]
fn overlay_bad_rows_report_length_only() {
    const MARK: &str = "ZQXMARKER";
    for row in [format!("{MARK}\t{MARK}\n"), format!("a\t{MARK}\t{MARK}\ttag\n")] {
        let e = Lexicon::parse_with("a 甲 -1.0\n", Some(&row)).err().unwrap();
        assert_eq!(e, Error::BadOverlayRow { line_len: row.trim_end_matches('\n').chars().count() });
        assert!(!format!("{e} {e:?}").contains(MARK));
    }
}

/// The tolerance tables are built at the first lookup that needs them, not for every lexicon. A lookup that the flags
/// and the span allow no tolerant reading for does not build them (the candidate window asks on every open, with the flags 0 as ever).
#[test]
fn tolerance_tables_are_built_on_first_use() {
    let l = lex("ㄓ 之 -1.0\nㄗ 子 -1.0\nㄅㄝ 憋 -1.0\n");
    assert!(l.tol.get().is_none(), "parsing builds nothing");
    assert!(l.tolerant_words(&v(&["ㄗ"]), 0, &[]).is_empty());
    assert!(l.tolerant_words(&v(&["ㄗ"]), fuzzy::FUZZY_ADJACENT, &[]).is_empty(), "bit 4 alone tolerates no known syllable");
    assert!(l.tol.get().is_none(), "flags 0 (or the adjacent bit) and known syllables: no table");
    assert_eq!(l.tolerant_words(&v(&["ㄗ"]), 0b10, &[]).iter().map(|x| x.0).collect::<Vec<_>>(), ["之"]);
    assert!(l.tol.get().is_some(), "a sound pair needs them");
}

/// At the table: an adjacent-key alternative needs a one-syllable entry. ㄅㄩ is the slip of ㄅㄝ (typed with its neighbour)
/// and ㄅㄩˊ the slip of ㄅㄝˊ; ㄅㄝ has a one-syllable entry, ㄅㄝˊ stands in a two-syllable word only.
#[test]
fn an_adjacent_alternative_without_a_one_syllable_entry_is_dropped() {
    let l = lex("ㄅㄝ 憋 -1.0\nㄅㄝˊ-ㄅㄚ 甲乙 -1.0\n");
    assert!(l.has_syllable("ㄅㄝˊ") && l.entries(&v(&["ㄅㄝˊ"])).is_empty(), "premise: ㄅㄝˊ has no one-syllable entry");
    assert_eq!(l.adjacent_alts("ㄅㄩ"), ["ㄅㄝ"]);
    assert!(l.adjacent_alts("ㄅㄩˊ").is_empty(), "the slip of ㄅㄝˊ alone has no alternative that a one-syllable span could read");
}

// Variant order (docs/spec/decoder.md §2.3): the table's format rules, the order it gives, the failures it makes.

#[test]
fn variant_order_format_rules() {
    let ok = "# c\n\na-b\t甲甲\t乙乙\tt\nc\t丁\t戊\tt\n";
    assert_eq!(VariantOrder::parse(ok).unwrap().rows.len(), 2);
    for (bad, line) in [
        ("a\t甲\t乙\n", 1),                          // 3 fields
        ("a\t甲\t乙\tt\textra\n", 1),                // 5 fields
        ("a\t甲\t甲\tt\n", 1),                       // less == more
        ("a\t 甲\t乙\tt\n", 1),                      // surrounding whitespace
        ("a\t甲\t乙\t\n", 1),                        // empty field
        ("a\t甲\t乙\tt\na\t甲\t丙\tt\n", 2),         // the same (reading, less) twice: the second row
        ("a\t甲\t乙\tt\nb\t乙\t丙\tt\n", 1),         // a chain: row 1's more is row 2's less
    ] {
        assert_eq!(VariantOrder::parse(bad).err(), Some(Error::BadVariantOrder { line }), "{bad:?}");
    }
}

#[test]
fn variant_order_puts_the_common_spelling_first_and_leaves_a_lower_one_alone() {
    let table = VariantOrder::parse("a\t甲\t乙\tt\nb\t丙\t丁\tt\nc\t戊\t己\tt\n").unwrap();
    let base = "a 甲 -0.2\na 乙 -0.5\na 庚 -3.0\nb 丙 -1.0\nb 丁 -1.0\nc 戊 -9.0\nc 己 -1.0\n";
    let l = Lexicon::parse_with_variants(base, None, Some(&table)).unwrap();
    // 甲 was above 乙 and is now 0.01 below it; 庚 (not in the table) stays; the tie goes to the common spelling; 戊 was already lower: unchanged.
    assert_eq!(l.entries(&v(&["a"])), [("乙", -0.5), ("甲", -0.5 - VARIANT_GAP), ("庚", -3.0)]);
    assert_eq!(l.entries(&v(&["b"])).iter().map(|(w, _)| *w).collect::<Vec<_>>(), ["丁", "丙"]);
    assert_eq!(l.entries(&v(&["c"])), [("己", -1.0), ("戊", -9.0)]);
    assert_eq!(l.best_word_score("甲"), Some(-0.5 - VARIANT_GAP), "by_word follows the overridden score");
    // Without the table the lexicon is what it was.
    assert_eq!(Lexicon::parse_with(base, None).unwrap().entries(&v(&["a"]))[0], ("甲", -0.2));
}

#[test]
fn variant_order_names_a_spelling_the_lexicon_lacks_is_an_error() {
    let base = "a 甲 -0.2\na 乙 -0.5\nb 丙 -1.0\n";
    for row in ["a\t甲\t不在\tt\n", "a\t不在\t乙\tt\n", "b\t甲\t乙\tt\n", "z\t甲\t乙\tt\n"] {
        let table = VariantOrder::parse(row).unwrap();
        assert_eq!(Lexicon::parse_with_variants(base, None, Some(&table)).err(), Some(Error::BadVariantOrder { line: 1 }), "{row:?}");
    }
}

// ---- pack-switch: the two rewrites that must not change a result (docs/spec/lexicon-and-packs.md §4.2) ----

fn data_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// Every field of two lexicons, the scores bit for bit.
fn assert_same_lexicon(a: &Lexicon, b: &Lexicon, what: &str) {
    assert_eq!(a.max_len, b.max_len, "{what}: max_len");
    assert_eq!(*a.manual, *b.manual, "{what}: manual set");
    assert!(a.layer.is_none() && b.layer.is_none(), "{what}: no layer");
    let (a, b) = (&*a.core, &*b.core);
    assert_eq!(a.syl_ids, b.syl_ids, "{what}: syl_ids");
    assert_eq!(a.syl_names, b.syl_names, "{what}: syl_names");
    assert_eq!(a.key_pool, b.key_pool, "{what}: key_pool");
    assert_eq!(a.readings.len(), b.readings.len(), "{what}: reading count");
    for (i, (x, y)) in a.readings.iter().zip(&b.readings).enumerate() {
        assert_eq!((x.key_off, x.key_len, x.start), (y.key_off, y.key_len, y.start), "{what}: reading {i}");
    }
    assert_eq!(a.ents.len(), b.ents.len(), "{what}: entry count");
    for (i, (x, y)) in a.ents.iter().zip(&b.ents).enumerate() {
        assert_eq!((x.off, x.len, x.score.to_bits()), (y.off, y.len, y.score.to_bits()), "{what}: entry {i}");
    }
    assert_eq!(a.words, b.words, "{what}: words");
    assert_eq!(a.by_word, b.by_word, "{what}: by_word");
    assert_eq!(a.colloq.len(), b.colloq.len(), "{what}: colloquial reading count");
    for (i, (x, y)) in a.colloq.iter().zip(&b.colloq).enumerate() {
        assert_eq!((x.key_off, x.key_len, x.start), (y.key_off, y.key_len, y.start), "{what}: colloquial reading {i}");
    }
    assert_eq!(a.colloq_syls, b.colloq_syls, "{what}: colloquial syllables");
    assert_eq!(a.main_ents, b.main_ents, "{what}: main_ents");
    assert_eq!(a.overlay_bits, b.overlay_bits, "{what}: overlay_bits");
    assert_eq!(a.overlay_extra, b.overlay_extra, "{what}: overlay_extra");
    assert_eq!(a.variants, b.variants, "{what}: variant rows");
}

/// Both ways of the variant-order step on the same small texts: the same lexicon, or the same error.
fn assert_variant_steps_agree(base: &str, table: &str) -> Result<Lexicon, Error> {
    let t = VariantOrder::parse(table).unwrap();
    let (new, old) = (Lexicon::parse_with_variants(base, None, Some(&t)), Lexicon::parse_applying(base, None, Some(&t), apply_variant_order_scanning));
    match (&new, &old) {
        (Ok(n), Ok(o)) => assert_same_lexicon(n, o, "small"),
        (Err(n), Err(o)) => assert_eq!(n, o),
        _ => panic!("one way failed, the other did not: {:?} / {:?}", new.as_ref().err(), old.as_ref().err()),
    }
    new
}

#[test]
fn variant_order_one_pass_equals_the_scanning_step_on_small_tables() {
    // Two rows under one reading (and a third under another): each keeps to its own `less`.
    let l = assert_variant_steps_agree("a 甲 -1.0\na 乙 -0.5\na 丙 -0.2\na 丁 -4.0\nb 戊 -1\nb 甲 -3\n", "a\t乙\t甲\tt\na\t丙\t丁\tt\nb\t戊\t甲\tt\n").unwrap();
    let es: Vec<(&str, f64)> = l.entries(&v(&["a"])).to_vec();
    assert_eq!(es.iter().map(|e| e.0).collect::<Vec<_>>(), ["甲", "乙", "丁", "丙"], "{es:?}");
    // `more` twice in the reading: its highest score counts, whichever row comes first in the file.
    let l = assert_variant_steps_agree("a 甲 -3.0\na 甲 -1.0\na 乙 -0.5\n", "a\t乙\t甲\tt\n").unwrap();
    assert_eq!(l.entries(&v(&["a"]))[0].0, "甲");
    assert!((l.entries(&v(&["a"])).iter().find(|e| e.0 == "乙").unwrap().1 - (-1.0 - VARIANT_GAP)).abs() < 1e-12, "the gap is kept to the highest 甲");
    // `less` under two readings, the table naming one: the other stays.
    let l = assert_variant_steps_agree("a 甲 -1.0\na 乙 -0.5\nb 甲 -1.0\nb 乙 -0.5\n", "b\t乙\t甲\tt\n").unwrap();
    assert_eq!(l.entries(&v(&["a"]))[0].0, "乙");
    assert_eq!(l.entries(&v(&["b"]))[0].0, "甲");
    // `less` twice in a reading: both rows are lowered.
    assert_variant_steps_agree("a 甲 -1.0\na 乙 -0.5\na 乙 -0.4\n", "a\t乙\t甲\tt\n").unwrap();
    // An unknown syllable, and a spelling not found under the reading: the same error and line as the scanning step.
    assert_eq!(assert_variant_steps_agree("a 甲 -1\na 乙 -2\n", "z\t乙\t甲\tt\n").err(), Some(Error::BadVariantOrder { line: 1 }));
    assert_eq!(assert_variant_steps_agree("a 甲 -1\na 乙 -2\n", "a\t乙\t不在\tt\n").err(), Some(Error::BadVariantOrder { line: 1 }));
    // Both errors in one table: the row whose turn comes first is reported, in either order.
    assert_eq!(assert_variant_steps_agree("a 甲 -1\na 乙 -2\n", "a\t乙\t不在\tt\nz\t乙\t甲\tt\n").err(), Some(Error::BadVariantOrder { line: 1 }));
    assert_eq!(assert_variant_steps_agree("a 甲 -1\na 乙 -2\n", "z\t乙\t甲\tt\na\t乙\t不在\tt\n").err(), Some(Error::BadVariantOrder { line: 1 }));
    assert_eq!(assert_variant_steps_agree("a 甲 -1\na 乙 -2\n", "a\t乙\t甲\tt\nz\t乙\t甲\tt\na\t丙\t不在\tt\n").err(), Some(Error::BadVariantOrder { line: 2 }));
}

/// The texts `Engine::new_with_packs` parses (docs/spec/c-abi.md §8): base, the overlay rows (overlay, sandhi, names, the packs of `mask`), the variant-order table.
fn real_lexicon_texts(mask: u32) -> (String, String, VariantOrder, std::time::Duration) {
    let t0 = std::time::Instant::now();
    let (dir, packs) = (data_root().join("data/lexicon"), data_root().join("data/packs"));
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let mut overlay = read("overlay-add.tsv");
    for part in [read("sandhi-add.tsv"), read("names-add.tsv"), engine::read_packs_detailed(&packs, mask).unwrap()] {
        if !overlay.is_empty() && !overlay.ends_with('\n') {
            overlay.push('\n');
        }
        overlay.push_str(&part);
    }
    (read("mcbpmf-data.txt"), overlay, VariantOrder::parse(&read("variant-order.tsv")).unwrap(), t0.elapsed())
}

#[test]
fn variant_order_one_pass_equals_the_scanning_step_on_the_real_lexicon() {
    for mask in [0, engine::PACK_ALL] {
        let (base, overlay, table, _) = real_lexicon_texts(mask);
        let new = Lexicon::parse_with_variants(&base, Some(&overlay), Some(&table)).unwrap();
        let old = Lexicon::parse_applying(&base, Some(&overlay), Some(&table), apply_variant_order_scanning).unwrap();
        assert!(new.core.variants.len() > 10, "the shipped table has rows");
        assert_same_lexicon(&new, &old, &format!("mask {mask}"));
    }
}

fn spread(mut ms: Vec<f64>) -> (f64, f64, f64) {
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (ms[0], ms[ms.len() / 2], ms[ms.len() - 1])
}

/// Release only (`#[ignore]`; docs/spec/lexicon-and-packs.md §4.2): the lexicon built from text, the step as it was and as it is, alternating in one process, 10 each.
/// `cargo test --release --locked -p core --lib tests::timing_variant_order_one_pass -- --ignored --nocapture --exact`
#[test]
#[ignore]
fn timing_variant_order_one_pass() {
    for mask in [0, 29] {
        let (base, overlay, table, load) = real_lexicon_texts(mask);
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for _ in 0..10 {
            let t = std::time::Instant::now();
            let a = Lexicon::parse_applying(&base, Some(&overlay), Some(&table), apply_variant_order_scanning).unwrap();
            old.push(t.elapsed().as_secs_f64() * 1e3);
            let t = std::time::Instant::now();
            let b = Lexicon::parse_with_variants(&base, Some(&overlay), Some(&table)).unwrap();
            new.push(t.elapsed().as_secs_f64() * 1e3);
            assert_eq!(a.core.ents.len(), b.core.ents.len());
        }
        let (o, n) = (spread(old), spread(new));
        println!("pack-switch timing: variant_order mask {mask} old min/median/max {:.0}/{:.0}/{:.0} ms  new min/median/max {:.0}/{:.0}/{:.0} ms  (load {:.0} ms)", o.0, o.1, o.2, n.0, n.1, n.2, load.as_secs_f64() * 1e3);
        assert!(n.1 <= o.1 * 0.85, "mask {mask}: the median must be at least 15% less (old {:.0}, new {:.0})", o.1, n.1);
    }
}

/// The capped lexicon of the shipping masks, for `Legal::new`.
fn real_capped(mask: u32) -> (lm::Lm, lm::CappedLexicon) {
    let (dir, packs) = (data_root().join("data/lexicon"), data_root().join("data/packs"));
    let (lex, pack_text) = engine::load_lexicon_packs(&dir, Some((&packs, mask))).unwrap();
    let overlay = engine::capping_overlay(&dir, &pack_text).unwrap();
    let demote = lm::Demote::parse(&std::fs::read_to_string(dir.join("demote.tsv")).unwrap()).unwrap();
    let lm = lm::Lm::load(&data_root().join("data/lm/bigram.sjlm")).unwrap();
    let oov = engine::read_packs_detailed(&packs, mask & engine::PACK_OOV).unwrap();
    let capped = lm::CappedLexicon::with_packs(lex, &overlay, &oov, &lm, Some(&demote)).unwrap();
    (lm, capped)
}

#[test]
fn legal_once_per_syllable_equals_the_each_reading_step() {
    // Small: one syllable in several readings, a reading with no Han word (a letter word only), a toned and a toneless syllable.
    let rows: Vec<(Vec<&str>, Vec<(&str, f64)>)> = vec![
        (vec!["ㄅ"], vec![("ㄅ", -1.0)]),
        (vec!["ㄆ", "ㄚˊ"], vec![("爬", -1.0)]),
        (vec!["ㄚˊ"], vec![("牙", -1.0), ("a", -2.0)]),
        (vec!["ㄚˊ", "ㄅ"], vec![("ab", -1.0)]),
    ];
    let (a, b) = (digits::Legal::new(rows.clone().into_iter()), digits::Legal::new_each(rows.into_iter()));
    assert!(a.sets() == b.sets(), "small: the two sets differ");
    assert!(a.has_han_syllable("ㄚˊ") && !a.has_han_syllable("ㄅ"), "premise: a letter-word reading does not count");
    for mask in [0, 29] {
        let (lm, capped) = real_capped(mask);
        let (a, b) = (digits::Legal::new(capped.readings(&lm)), digits::Legal::new_each(capped.readings(&lm)));
        assert!(a.sets().0.len() > 100 && a.sets().1.len() > 100, "mask {mask}: the sets are not empty");
        assert!(a.sets() == b.sets(), "mask {mask}: the two sets differ");
    }
}

/// Release only (`#[ignore]`): `Legal::new` on the capped lexicon of mask 29, as it was and as it is, alternating, 10 each.
/// `cargo test --release --locked -p core --lib tests::timing_legal_once_per_syllable -- --ignored --nocapture --exact`
#[test]
#[ignore]
fn timing_legal_once_per_syllable() {
    let t0 = std::time::Instant::now();
    let (lm, capped) = real_capped(29);
    let load = t0.elapsed().as_secs_f64() * 1e3;
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for _ in 0..10 {
        let t = std::time::Instant::now();
        let a = digits::Legal::new_each(capped.readings(&lm));
        old.push(t.elapsed().as_secs_f64() * 1e3);
        let t = std::time::Instant::now();
        let b = digits::Legal::new(capped.readings(&lm));
        new.push(t.elapsed().as_secs_f64() * 1e3);
        assert!(a.sets() == b.sets());
    }
    let (o, n) = (spread(old), spread(new));
    println!("pack-switch timing: legal_new mask 29 old min/median/max {:.0}/{:.0}/{:.0} ms  new min/median/max {:.0}/{:.0}/{:.0} ms  (load {load:.0} ms)", o.0, o.1, o.2, n.0, n.1, n.2);
    assert!(n.1 <= o.1 * 0.5, "the median must be at least 50% less (old {:.0}, new {:.0})", o.1, n.1);
}

/// docs/spec/evaluation.md §3.6: forms-v2 puts the extra table's word pairs and forms.tsv's in one set, so one longest-match pass sees both.
#[test]
fn forms_v2_extra_pairs_join_one_longest_match() {
    let base = || Forms::parse("# h\nword\t甲乙\t丙丁\nchar\t濕\t溼\tㄕ\n").unwrap();
    let extra = "# h\nword\t甲乙戊\t己己己\tㄧ ㄧ ㄧ\t3/7\t字條 0\n";
    let f = base().with_extra(extra).unwrap();
    // the longer extra pair wins over the shorter forms.tsv pair on the same start; the shorter one still applies elsewhere
    assert_eq!(f.apply("甲乙戊", &v(&["a", "b", "c"])), "己己己");
    assert_eq!(f.apply("甲乙", &v(&["a", "b"])), "丙丁");
    assert_eq!(base().apply("甲乙戊", &v(&["a", "b", "c"])), "丙丁戊", "without the extra table forms.tsv alone applies");
    // the single-character pairs are forms.tsv's, with their reading condition
    assert_eq!(f.apply("濕", &v(&["ㄕ"])), "溼");
    assert_eq!(f.apply("濕", &v(&["ㄒㄧˊ"])), "濕");
    // an empty extra table (only the header) changes nothing
    assert_eq!(base().with_extra("# header only\n").unwrap().apply("甲乙", &v(&["a", "b"])), "丙丁");
    // malformed lines, duplicate spellings and spellings already in forms.tsv are errors carrying only the line number
    for bad in [
        "word\t甲\t乙\tㄧ\t1/1\n", // five fields
        "word\t甲\t乙乙\tㄧ\t1/1\t字條\n",
        "word\t甲\t乙\t\t1/1\t字條\n",
        "word\t甲\t乙\tㄧ\t1\t字條\n",
        "word\t甲\t乙\tㄧ\ta/1\t字條\n",
        "word\t甲\t乙\tㄧ\t1/1\t\n",
        "char\t甲\t乙\tㄧ\t1/1\t字條\n",
        "word\t甲乙\t戊戊\tㄧ ㄧ\t1/1\t字條\n",
        "word\t甲\t乙\tㄧ\t1/1\t字條\nword\t甲\t丙\tㄧ\t1/1\t字條\n",
        "\n",
    ] {
        assert!(matches!(base().with_extra(bad), Err(Error::BadFormsExtra { .. })), "{bad:?}");
    }
    assert_eq!(base().with_extra("# h\nword\t甲乙\t戊戊\tㄧ ㄧ\t1/1\t字條\n").err(), Some(Error::BadFormsExtra { line: 2 }));
}

/// docs/spec/evaluation.md §3.7: the accept file's lines, and its tie to the rows' original text.
#[test]
fn accept_file_parse_and_check() {
    let rows = ["|你好|ㄋㄧˇ ㄏㄠˇ".to_string(), "|再見|ㄗㄞˋ ㄐㄧㄢˋ".to_string()];
    let sha = |i: usize| sha256_hex(rows[i].as_bytes());
    let text = format!("# h\n2\t{}\t再建\t字條 0\n2\t{}\t在見\t字條 1\n1\t{}\t妳好\t字條 2\n", sha(1), sha(1), sha(0));
    let a = Accept::parse(&text).unwrap();
    assert_eq!(a.get(1), ["再建".to_string(), "在見".to_string()]);
    assert_eq!(a.get(0), ["妳好".to_string()]);
    assert!(a.get(2).is_empty());
    assert!(a.check(&rows).is_ok());
    // a row changed, or the set got shorter: the file does not belong to these rows
    let changed = ["|你好嗎|ㄋㄧˇ ㄏㄠˇ ˙ㄇㄚ".to_string(), rows[1].clone()];
    assert_eq!(a.check(&changed).err(), Some(Error::AcceptMismatch { row: 1 }));
    assert_eq!(a.check(&rows[..1]).err(), Some(Error::AcceptMismatch { row: 2 }));
    // an empty file (only a header) is valid and ties to nothing
    assert!(Accept::parse("# only\n").unwrap().check(&[]).is_ok());
    // malformed lines carry only the line number
    let s = sha(0);
    for bad in [
        format!("1\t{s}\t妳好\n"),
        format!("0\t{s}\t妳好\t字條\n"),
        format!("01\t{s}\t妳好\t字條\n"),
        format!("+1\t{s}\t妳好\t字條\n"),
        format!("x\t{s}\t妳好\t字條\n"),
        format!("1\t{}\t妳好\t字條\n", s.to_uppercase()),
        format!("1\t{}\t妳好\t字條\n", &s[..63]),
        format!("1\t{s}\t\t字條\n"),
        format!("1\t{s}\t妳好\t\n"),
        format!("1\t{s}\t妳好\t字條\n1\t{s}\t妳好\t字條\n"),
        format!("1\t{s}\t妳好\t字條\n1\t{}\t你好嗎\t字條\n", sha(1)),
    ] {
        assert!(matches!(Accept::parse(&bad), Err(Error::BadAccept { .. })), "{bad:?}");
    }
    assert_eq!(Accept::parse(&format!("# h\n1\t{s}\t妳好\t字條\nbad\n")).err(), Some(Error::BadAccept { line: 3 }));
}

/// docs/spec/evaluation.md §3.5: the three layers of judge-v2. 她/他 are one character after L1; 潮溼/潮濕 only meet in forms; the acceptable
/// sentence of L3 matches a candidate only after both layers have been put through it too.
#[test]
fn judge_v2_layers() {
    let l = Lenient::parse("# h\n").unwrap();
    let f = Forms::parse("# h\nchar\t濕\t溼\tㄕ\n").unwrap().with_extra("# h\nword\t布局\t佈局\tㄅㄨˋ ㄐㄩˊ\t30/70\t字條 0\n").unwrap();
    let syls = v(&["ㄔㄠˊ", "ㄕ"]);
    // L1: 她 -> 他
    let ta = v(&["ㄊㄚ", "ㄏㄣˇ", "ㄏㄠˇ"]);
    let j = Judge2::new(&f, &l, "她很好", &ta, &[]);
    assert!(j.ok("他很好") && !j.ok("他很壞"));
    // L2: the single-character pair at its reading, and an extra word pair
    let j = Judge2::new(&f, &l, "潮濕", &syls, &[]);
    assert!(j.ok("潮溼") && j.ok("潮濕") && !j.ok("朝濕"));
    let bu = v(&["ㄅㄨˋ", "ㄐㄩˊ"]);
    let j = Judge2::new(&f, &l, "佈局", &bu, &[]);
    assert!(j.ok("布局") && !j.ok("佈居"));
    // L3: wrong under L1 and L2, right only against the acceptable sentence; the acceptable sentence differs from the candidate by an L1 character
    let syls = v(&["ㄋㄧˇ", "ㄏㄠˇ"]);
    assert!(!Judge2::new(&f, &l, "你好", &syls, &[]).ok("泥好"));
    let acc = ["泥好".to_string()];
    assert!(Judge2::new(&f, &l, "你好", &syls, &acc).ok("泥好"));
    let acc = ["妳好嗎".to_string(), "泥她".to_string()];
    let j = Judge2::new(&f, &l, "你好", &syls, &acc);
    assert!(j.ok("泥他") && !j.ok("泥好"), "the acceptable sentence and the candidate both go through L1");
    // the gold sentence itself stays right, and a candidate that is only close is not
    assert!(j.ok("你好") && !j.ok("你"));
    // a word pair and a single-character pair in one sentence: the character step still runs after a word pair matched
    let f = Forms::parse("# h\nchar\t沈\t沉\tㄔㄣˊ\n").unwrap().with_extra("# h\nword\t串連\t串聯\tㄔㄨㄢˋ ㄌㄧㄢˊ\t3/7\t字條 0\n").unwrap();
    let syls = v(&["ㄔㄨㄢˋ", "ㄌㄧㄢˊ", "ㄔㄣˊ"]);
    assert!(Judge2::new(&f, &l, "串聯沉", &syls, &[]).ok("串連沈"));
    let other = v(&["ㄔㄨㄢˋ", "ㄌㄧㄢˊ", "ㄕㄣˇ"]);
    assert!(!Judge2::new(&f, &l, "串聯沉", &other, &[]).ok("串連沈"), "the character pair needs its reading");
}

/// A lexicon built layer by layer (`Builder::feed_*`), as `engine::load_lexicon_split` does.
fn layered(base: &str, layers: &[(&str, OverlayLayer)]) -> Result<Lexicon, Error> {
    let mut b = Builder::default();
    b.feed_base(base);
    for (t, l) in layers {
        b.feed_overlay(t, *l);
    }
    b.finish(None, apply_variant_order)
}

/// The k words: overlay-add.tsv and pack rows count, sandhi, names and `--extra-overlay` rows do not; any base row of the word (under any
/// reading) takes it out; a colloquial-tagged word counts like the rows of its layer, also when the lexicon dropped the row.
#[test]
fn overlay_only_follows_the_layers() {
    let base = "a 基 -1.0\nb 共 -1.0\n";
    let ovl = "a\t疊\t-1.0\t0\nd\t共\t-1.0\t0\nc\t異讀\t-1.0\t0\n";
    let sandhi = "a\t三\t-1.0\t0\n";
    let names = "a\t名\t-1.0\t0\nd\t疊名\t-1.0\t0\n";
    let pack = "a\t包\t-1.0\tacg\n";
    let extra = "a\t外\t-1.0\t0\n";
    let l = layered(base, &[(ovl, OverlayLayer::Overlay), (sandhi, OverlayLayer::Sandhi), (names, OverlayLayer::Names), (pack, OverlayLayer::PackOther), (extra, OverlayLayer::Extra)]).unwrap();
    for (w, want) in [("基", false), ("共", false), ("疊", true), ("異讀", true), ("三", false), ("名", false), ("疊名", false), ("包", true), ("外", false), ("無", false)] {
        assert_eq!(l.is_overlay_only(w), want, "{w}");
    }
    // a word under another reading in the base is not overlay-only, and a later layer's row does not change that
    let l = layered("a 詞 -1.0\n", &[("b\t詞\t-1.0\t0\n", OverlayLayer::Overlay), ("c\t詞\t-1.0\t0\n", OverlayLayer::PackOther)]).unwrap();
    assert!(!l.is_overlay_only("詞"));
    // the same word in the overlay and in the names: still counted (the overlay row is one of its rows)
    let l = layered("", &[("a\t詞\t-1.0\t0\n", OverlayLayer::Overlay), ("b\t詞\t-1.0\t0\n", OverlayLayer::Names)]).unwrap();
    assert!(l.is_overlay_only("詞"));
}

#[test]
fn overlay_only_of_colloquial_rows() {
    let colloq = tone3::COLLOQ_TAG;
    let base = "a 甲 -1.0\nb 乙 -1.0\n";
    // 甲 is in the base (not counted); 新 is also an overlay row (counted once through it); 兩字 has one character for one syllable
    // fewer than its reading says, so the lexicon drops the colloquial row (counted from the extra list); 名單 comes from names (not counted)
    let ovl = format!("a\t甲\t-1.0\t{colloq}\na\t新\t-1.0\t0\na\t新\t-2.0\t{colloq}\na-b\t兩字\t-1.0\t0\nc\t兩字\t-1.0\t{colloq}\na-b\t孤立\t-1.0\t{colloq}\n");
    let names = format!("a\t名單\t-1.0\t{colloq}\n");
    let l = layered(base, &[(&ovl, OverlayLayer::Overlay), (&names, OverlayLayer::Names)]).unwrap();
    let ok = |w: &str| l.is_overlay_only(w);
    assert!(!ok("甲") && ok("新") && ok("兩字") && ok("孤立") && !ok("名單"));
    // 孤立 is no entry of the lexicon (the row has two syllables for one character), so it sits in the extra list only
    assert!(l.word_info("孤立").is_none());
    assert_eq!(l.core.overlay_extra.len(), 1);
    // a pack row does the same
    let l = layered(base, &[(&format!("a\t只包\t-1.0\t{colloq}\n"), OverlayLayer::PackOther)]).unwrap();
    assert!(l.is_overlay_only("只包"));
}

#[test]
fn layered_build_equals_the_joined_text() {
    let base = "a 基 -1.0\nb 共 -1.0\na-b 共同 -2.0\n";
    let layers = [
        ("a\t疊\t-1.0\tmanual\nd\t共\t-1.5\t0\nc\t異\t-1.0\tcolloq\n", OverlayLayer::Overlay),
        ("a\t三\t-1.0\t0", OverlayLayer::Sandhi),
        ("a\t名\t-1.0\t0\n", OverlayLayer::Names),
        ("c\t包\t-3.0\tacg\n", OverlayLayer::PackOther),
        ("a\t外\t-1.0\t0\n", OverlayLayer::Extra),
    ];
    let joined: String = layers.iter().map(|(t, _)| if t.ends_with('\n') { t.to_string() } else { format!("{t}\n") }).collect();
    let one = Lexicon::parse_with(base, Some(&joined)).unwrap();
    let many = layered(base, &layers).unwrap();
    assert_eq!(one.core.words, many.core.words);
    assert_eq!(one.core.by_word, many.core.by_word);
    assert_eq!(one.core.key_pool, many.core.key_pool);
    assert_eq!(one.core.main_ents, many.core.main_ents);
    assert_eq!(one.core.ents.iter().map(|e| (e.off, e.len, e.score.to_bits())).collect::<Vec<_>>(), many.core.ents.iter().map(|e| (e.off, e.len, e.score.to_bits())).collect::<Vec<_>>());
    assert_eq!(*one.manual(), *many.manual());
}

/// A bad overlay row stops the reading of every later layer; a duplicate before it is reported first; a bad base score comes before both.
#[test]
fn layered_error_order() {
    let bad = "no tabs here\n";
    let dup = "a\t基\t-1.0\t0\n";
    let r = layered("a 基 -1.0\n", &[(dup, OverlayLayer::Overlay), (bad, OverlayLayer::Names)]);
    assert_eq!(r.err(), Some(Error::OverlayDuplicate { word_len: 1 }));
    let r = layered("a 基 -1.0\n", &[(bad, OverlayLayer::Overlay), (dup, OverlayLayer::PackOther)]);
    assert_eq!(r.err(), Some(Error::BadOverlayRow { line_len: 12 }));
    let r = layered("a 基 x\n", &[(bad, OverlayLayer::Overlay)]);
    assert_eq!(r.err(), Some(Error::BadScore { token_len: 1 }));
    // `parse_with` (one overlay text) gives the same answers
    assert_eq!(Lexicon::parse_with("a 基 -1.0\n", Some(&format!("{dup}{bad}"))).err(), Some(Error::OverlayDuplicate { word_len: 1 }));
}

// ---- ITEM-F2 differential oracle: `Builder::finish` as it was at c837ac4f (the `Raw` version, stable sorts, `winners`/`pos`) ----
// Kept verbatim (renamed `OracleRaw`/`OracleBuilder`) so the test below proves the counted, in-place `Builder::finish` builds the same lexicon, or the same error.

/// File-order row while parsing: an `Ent` plus where its reading ids sit in the key pool.
struct OracleRaw {
    ent: Ent,
    key_off: u32,
    key_len: u32,
}

#[derive(Default)]
struct OracleBuilder {
    syl_ids: HashMap<String, u32>,
    syl_names: Vec<String>,
    key_pool: Vec<u32>,
    raw: Vec<OracleRaw>,
    words: String,
    src: Vec<u8>,
    base_n: usize,
    base_pool: u32,
    bad_base: Option<Error>,
    bad_row: Option<Error>,
    manual: ManualSet,
    colloq: Vec<(String, String, f64, bool)>,
}

impl OracleBuilder {
    fn push(&mut self, reading: &str, word: &str, score: f64, src: u8) {
        let key_off = self.key_pool.len() as u32;
        for s in reading.split('-') {
            let id = match self.syl_ids.get(s) {
                Some(&i) => i,
                None => {
                    let i = self.syl_names.len() as u32;
                    self.syl_names.push(s.to_string());
                    self.syl_ids.insert(s.to_string(), i);
                    i
                }
            };
            self.key_pool.push(id);
        }
        let ent = Ent { off: self.words.len() as u32, len: word.len() as u32, score };
        self.words.push_str(word);
        self.raw.push(OracleRaw { ent, key_off, key_len: self.key_pool.len() as u32 - key_off });
        self.src.push(src);
    }

    /// The rows of mcbpmf-data.txt (`reading word score`, whitespace separated; `#` / `_` lines, other field counts and rows without one
    /// syllable per character are skipped).
    fn feed_base(&mut self, text: &str) {
        for line in text.lines() {
            if matches!(line.chars().next(), Some('#') | Some('_')) {
                continue;
            }
            let mut it = line.split_whitespace();
            let (Some(reading), Some(word), Some(score), None) = (it.next(), it.next(), it.next(), it.next()) else {
                continue;
            };
            if word.chars().count() != reading.split('-').count() {
                continue;
            }
            let Ok(score) = score.parse::<f64>() else {
                self.bad_base = Some(Error::BadScore { token_len: score.chars().count() });
                break;
            };
            self.push(reading, word, score, SRC_BASE);
        }
        self.base_n = self.raw.len();
        self.base_pool = self.words.len() as u32;
    }

    /// Overlay rows `reading\tword\tscore\ttag` of one layer, appended in file order.
    fn feed_overlay(&mut self, text: &str, layer: OverlayLayer) {
        if self.bad_base.is_some() || self.bad_row.is_some() {
            return;
        }
        let counts = matches!(layer, OverlayLayer::Overlay | OverlayLayer::PackOov | OverlayLayer::PackOther);
        // The rows carry `tone3::DELTA_NEUTRAL`; the evaluation CLI's `--neutral-delta` moves them with the constant (0.0 otherwise).
        let shift = tone3::DELTA_NEUTRAL - tone3::neutral_delta();
        for line in text.lines() {
            match overlay_row(line) {
                Some((r, w, s, tag)) if tag == tone3::COLLOQ_TAG => self.colloq.push((r.to_string(), w.to_string(), s + shift, counts)),
                Some((r, w, s, tag)) => {
                    self.push(r, w, s, if counts { SRC_OVL_PACK } else { 0 });
                    if tag == MANUAL_TAG {
                        self.manual.push(w, r);
                    }
                }
                None => {
                    self.bad_row = Some(Error::BadOverlayRow { line_len: line.chars().count() });
                    break;
                }
            }
        }
    }

    fn finish(self, variants: Option<&VariantOrder>) -> Result<Lexicon, Error> {
        let OracleBuilder { syl_ids, syl_names, key_pool, mut raw, words, src, base_n, base_pool: oracle_base_pool, bad_base, bad_row, manual, colloq: colloq_rows } = self;
        if let Some(e) = bad_base {
            return Err(e);
        }
        let n = raw.len();
        // Variant order, on the file-order rows, before by_word and the per-reading sort read the scores.
        oracle_apply_variant_order(&mut raw, &words, &key_pool, &syl_ids, variants.map_or(&[][..], |v| &v.rows[..]))?;
        let key = |f: u32| {
            let r = &raw[f as usize];
            &key_pool[r.key_off as usize..(r.key_off + r.key_len) as usize]
        };
        let word = |f: u32| {
            let e = &raw[f as usize].ent;
            &words[e.off as usize..(e.off + e.len) as usize]
        };
        // by_word: per distinct word, the first row in file order holding the maximum (strict `>` replaces).
        let mut widx: Vec<u32> = (0..n as u32).collect();
        widx.sort_by(|&a, &b| word(a).cmp(word(b)));
        let mut winners: Vec<u32> = Vec::new();
        // Per distinct word (`by_word` index `wi`): the bit of `overlay_only` (some overlay or pack row, no base row) and of "has a base row".
        let mut overlay_bits = vec![0u64; n / 64 + 1];
        let mut base_bits = vec![0u64; n / 64 + 1];
        let mut i = 0;
        while i < n {
            let mut cur = widx[i];
            let mut flags = src[cur as usize];
            let mut j = i + 1;
            while j < n && word(widx[j]) == word(cur) {
                flags |= src[widx[j] as usize];
                if raw[widx[j] as usize].ent.score > raw[cur as usize].ent.score {
                    cur = widx[j];
                }
                j += 1;
            }
            let wi = winners.len();
            if flags & SRC_BASE != 0 {
                base_bits[wi >> 6] |= 1 << (wi & 63);
            } else if flags & SRC_OVL_PACK != 0 {
                overlay_bits[wi >> 6] |= 1 << (wi & 63);
            }
            winners.push(cur);
            i = j;
        }
        drop(widx);
        drop(src);

        // Group rows by reading (stable: file order kept inside a group).
        let mut order: Vec<u32> = (0..n as u32).collect();
        order.sort_by(|&a, &b| key(a).cmp(key(b)));
        let mut dup: Option<u32> = None;
        let mut readings: Vec<Reading> = Vec::new();
        let mut fkeys: Vec<u32> = Vec::new();
        let mut max_len = 0;
        let mut s = 0;
        while s < n {
            let mut e = s + 1;
            while e < n && key(order[e]) == key(order[s]) {
                e += 1;
            }
            // An overlay row repeating any earlier row of the same reading (base or overlay) is a duplicate.
            for p in s..e {
                let f = order[p];
                if f as usize >= base_n && (s..p).any(|q| word(order[q]) == word(f)) {
                    dup = Some(dup.map_or(f, |d| d.min(f)));
                    break;
                }
            }
            order[s..e].sort_by(|&a, &b| {
                raw[b as usize].ent.score.partial_cmp(&raw[a as usize].ent.score).unwrap_or(std::cmp::Ordering::Equal)
            });
            let k = key(order[s]);
            readings.push(Reading { key_off: fkeys.len() as u32, key_len: k.len() as u32, start: s as u32 });
            fkeys.extend_from_slice(k);
            max_len = max_len.max(k.len());
            s = e;
        }
        drop(key_pool);
        if let Some(f) = dup {
            return Err(Error::OverlayDuplicate { word_len: word(f).chars().count() });
        }
        if let Some(e) = bad_row {
            return Err(e);
        }
        if n == 0 {
            return Err(Error::EmptyLexicon);
        }
        let mut pos = vec![0u32; n];
        for (p, &f) in order.iter().enumerate() {
            pos[f as usize] = p as u32;
        }
        let by_word: Vec<u32> = winners.iter().map(|&f| pos[f as usize]).collect();
        drop(winners);
        drop(pos);
        let mut ents: Vec<Ent> = order.iter().map(|&f| raw[f as usize].ent).collect();
        drop(order);
        drop(raw);
        let main_ents = ents.len();
        overlay_bits.truncate(by_word.len() / 64 + 1);
        // The colloquial-tagged rows of overlay-add.tsv and the packs count for `overlay_only` too, unless the base has the word.
        let mut overlay_extra: Vec<Box<str>> = Vec::new();
        {
            let at = |p: u32| {
                let e = &ents[p as usize];
                &words[e.off as usize..(e.off + e.len) as usize]
            };
            for (_, w, _, _) in colloq_rows.iter().filter(|r| r.3) {
                match by_word.binary_search_by(|&p| at(p).cmp(w.as_str())) {
                    Ok(wi) if base_bits[wi >> 6] >> (wi & 63) & 1 == 0 => overlay_bits[wi >> 6] |= 1 << (wi & 63),
                    Ok(_) => {}
                    Err(_) => overlay_extra.push(w.as_str().into()),
                }
            }
        }
        drop(base_bits);
        overlay_extra.sort();
        overlay_extra.dedup();
        let (mut fkeys, mut words) = (fkeys, words);
        // The colloquial rows: their own syllable numbers after the lexicon's, their readings sorted by key (file order kept under one), best score first.
        let mut colloq_syls: HashMap<String, u32> = HashMap::new();
        let mut rows: Vec<(Vec<u32>, Ent)> = Vec::with_capacity(colloq_rows.len());
        for (reading, word, score, _) in colloq_rows.iter().map(|(r, w, s, c)| (r.as_str(), w.as_str(), *s, *c)) {
            let mut key = Vec::new();
            for s in reading.split('-') {
                let next = (syl_names.len() + colloq_syls.len()) as u32;
                key.push(syl_ids.get(s).copied().unwrap_or_else(|| *colloq_syls.entry(s.to_string()).or_insert(next)));
            }
            if word.chars().count() != key.len() {
                continue;
            }
            rows.push((key, Ent { off: words.len() as u32, len: word.len() as u32, score }));
            words.push_str(word);
        }
        drop(colloq_rows);
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.score.partial_cmp(&a.1.score).unwrap_or(std::cmp::Ordering::Equal)));
        let mut colloq: Vec<Reading> = Vec::new();
        for (i, (key, ent)) in rows.iter().enumerate() {
            if i == 0 || rows[i - 1].0 != *key {
                colloq.push(Reading { key_off: fkeys.len() as u32, key_len: key.len() as u32, start: ents.len() as u32 });
                fkeys.extend_from_slice(key);
            }
            ents.push(*ent);
        }
        drop(rows);
        let mut core = crate::Core { max_len, syl_ids, syl_names, key_pool: fkeys, readings, ents, words, by_word, manual, variants: Vec::new(), colloq, colloq_syls, main_ents, overlay_bits, overlay_extra: overlay_extra.into_boxed_slice(), base_pool: oracle_base_pool };
        let found: Vec<(usize, VariantRow)> = variants.map_or(&[][..], |v| &v.rows[..]).iter().filter_map(|(_, v)| Some((core.find(&core.ids(&v.reading))?, v.clone()))).collect();
        core.variants = found;
        core.words.shrink_to_fit();
        Ok(Lexicon::over(Arc::new(core)))
    }
}

/// `apply_variant_order` of c837ac4f (one pass), on `OracleRaw` rows.
fn oracle_apply_variant_order(raw: &mut [OracleRaw], words: &str, key_pool: &[u32], syl_ids: &HashMap<String, u32>, var_rows: &[(usize, VariantRow)]) -> Result<(), Error> {
    // One pass over the rows collects, per distinct reading a variant row names, the rows under it (file order); the rows are then
    // applied in table order, reading the scores as the earlier rows left them. (An unknown syllable is reported when its row's turn comes.)
    let var_ids: Vec<Option<Vec<u32>>> = var_rows.iter().map(|(_, v)| v.reading.iter().map(|s| syl_ids.get(s).copied()).collect()).collect();
    let mut bucket_of: HashMap<&[u32], usize> = HashMap::new();
    for ids in var_ids.iter().flatten() {
        let next = bucket_of.len();
        bucket_of.entry(ids.as_slice()).or_insert(next);
    }
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); bucket_of.len()];
    if !bucket_of.is_empty() {
        for (f, r) in raw.iter().enumerate() {
            if let Some(&bi) = bucket_of.get(&key_pool[r.key_off as usize..(r.key_off + r.key_len) as usize]) {
                buckets[bi].push(f);
            }
        }
    }
    for ((line, v), ids) in var_rows.iter().zip(&var_ids) {
        let bad = Error::BadVariantOrder { line: *line };
        let Some(ids) = ids else { return Err(bad) };
        let rows = &buckets[bucket_of[ids.as_slice()]];
        let at = |w: &str| -> Vec<usize> {
            rows.iter()
                .copied()
                .filter(|&f| {
                    let r = &raw[f];
                    r.ent.len as usize == w.len() && &words[r.ent.off as usize..(r.ent.off + r.ent.len) as usize] == w
                })
                .collect()
        };
        let (less, more) = (at(&v.less), at(&v.more));
        let top = more.iter().map(|&f| raw[f].ent.score).fold(f64::NEG_INFINITY, f64::max);
        if less.is_empty() || more.is_empty() {
            return Err(bad);
        }
        for f in less {
            raw[f].ent.score = raw[f].ent.score.min(top - VARIANT_GAP);
        }
    }
    Ok(())
}

/// Both builders on the same layers: the oracle as it was, and the real `Builder`.
fn oracle_and_new(base: &str, layers: &[(&str, OverlayLayer)], variants: Option<&VariantOrder>) -> (Result<Lexicon, Error>, Result<Lexicon, Error>) {
    let mut o = OracleBuilder::default();
    o.feed_base(base);
    for (t, l) in layers {
        o.feed_overlay(t, *l);
    }
    let mut b = Builder::default();
    b.feed_base(base);
    for (t, l) in layers {
        b.feed_overlay(t, *l);
    }
    (o.finish(variants), b.finish(variants, apply_variant_order))
}

/// The built tables hold no spare room: `ents` (the colloquial rows counted in before it is filled), the key pool and the readings.
fn assert_allocated_exactly(l: &Lexicon, what: &str) {
    let l = &*l.core;
    assert_eq!(l.ents.capacity(), l.ents.len(), "{what}: ents capacity");
    assert_eq!(l.key_pool.capacity(), l.key_pool.len(), "{what}: key_pool capacity");
    assert_eq!(l.readings.capacity(), l.readings.len(), "{what}: readings capacity");
    assert_eq!(l.by_word.capacity(), l.by_word.len(), "{what}: by_word capacity");
}

fn assert_oracle_agrees(base: &str, layers: &[(&str, OverlayLayer)], variants: Option<&VariantOrder>, what: &str) -> Result<Lexicon, Error> {
    let (old, new) = oracle_and_new(base, layers, variants);
    match (&old, &new) {
        (Ok(o), Ok(n)) => assert_same_lexicon(n, o, what),
        (Err(o), Err(n)) => assert_eq!(n, o, "{what}: error"),
        _ => panic!("{what}: oracle {:?}, new {:?}", old.as_ref().err(), new.as_ref().err()),
    }
    new
}

/// A distinct one-character word.
fn han(i: u32) -> char {
    char::from_u32(0x4E00 + i).unwrap()
}

/// The (a)(b)(c) inputs of the contract, each in file order that is not reading order. Returns (base, overlay) texts.
/// (a) reading `a`: 40 rows with distinct words, 40 rows of reading `b` between them in the file; an overlay row repeats a base row of `a`
/// when `dup` (it comes after that base row in the file).
fn synthetic_a(dup: bool) -> (String, String) {
    let mut base = String::new();
    for i in 0..40u32 {
        base.push_str(&format!("b {} -{}.0\n", han(0x100 + i), i % 5));
        base.push_str(&format!("a {} -{}.5\n", han(i), i % 3));
    }
    let overlay = if dup { format!("a\t{}\t-9.0\t0\n", han(7)) } else { "a\t新\t-9.0\t0\n".to_string() };
    (base, overlay)
}

/// (b) reading `a`: 48 rows of one score `-2.0` interleaved with rows of a higher and a lower score (the score sequence is not monotone).
fn synthetic_b() -> String {
    let mut base = String::new();
    for i in 0..48u32 {
        base.push_str(&format!("a {} -2.0\n", han(i)));
        base.push_str(&format!("a {} -{}.0\n", han(0x100 + i), 1 + (i % 2)));
        if i % 3 == 0 {
            base.push_str(&format!("a {} -{}.0\n", han(0x200 + i), 3 + (i % 4)));
        }
        base.push_str("a 零 -2.0\n");
    }
    base
}

/// (c) the word 共 under 40 readings `r00`..`r39` with one score (more under other words), the file order the reverse of the readings' order.
fn synthetic_c() -> (String, String) {
    let mut base = String::new();
    for i in (0..40u32).rev() {
        base.push_str(&format!("r{:02} 共 -1.0\n", i));
        base.push_str(&format!("r{:02} {} -1.0\n", i, han(i)));
    }
    // the overlay gives the same word again at the same score under more readings (not at the base's)
    let mut overlay = String::new();
    for i in (40..60).rev() {
        overlay.push_str(&format!("r{:02}\t共\t-1.0\t0\n", i));
    }
    (base, overlay)
}

#[test]
fn builder_finish_equals_the_c837ac4f_oracle() {
    // The shipped data. First the real loader (`load_lexicon_core`, which streams the always-on files into the builder) against the oracle on the
    // always-on layers: there is no pack in it, so it is compared once. Then, with no pack and with every pack, the in-memory way (`feed_base`,
    // `feed_overlay`) against the oracle. The lexicon with the packs as a layer (`Lexicon::with_layer_exempt`) is not laid out like the one-text one;
    // `core/tests/pack_layer.rs` compares the two, by what they answer, for every mask.
    let (dir, packs) = (data_root().join("data/lexicon"), data_root().join("data/packs"));
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let table = VariantOrder::parse(&read("variant-order.tsv")).unwrap();
    let (base, overlay, sandhi, names) = (read("mcbpmf-data.txt"), read("overlay-add.tsv"), read("sandhi-add.tsv"), read("names-add.tsv"));
    let mut always = OracleBuilder::default();
    always.feed_base(&base);
    for (t, l) in [(&overlay[..], OverlayLayer::Overlay), (&sandhi[..], OverlayLayer::Sandhi), (&names[..], OverlayLayer::Names)] {
        always.feed_overlay(t, l);
    }
    let old = always.finish(Some(&table)).unwrap().with_protected(&read("rerank-protect.tsv")).unwrap();
    let (new, _) = engine::load_lexicon_packs_detailed(&dir, None).unwrap();
    assert!(new.core.variants.len() > 10 && new.core.ents.len() > 500_000, "the shipped data");
    assert_same_lexicon(&new, &old, "shipped data, the loader");
    assert_allocated_exactly(&new, "shipped data, the loader");
    for mask in [0, engine::PACK_ALL] {
        let pack_text = engine::read_packs_detailed(&packs, mask).unwrap();
        let layers = [(&overlay[..], OverlayLayer::Overlay), (&sandhi[..], OverlayLayer::Sandhi), (&names[..], OverlayLayer::Names), (&pack_text[..], OverlayLayer::PackOther)];
        let (old2, new2) = oracle_and_new(&base, &layers, Some(&table));
        assert_same_lexicon(&new2.unwrap(), &old2.unwrap(), &format!("shipped data fed as text, mask {mask}"));
    }

    // (a) one reading group of 40 rows, interleaved with 40 rows of another reading; the duplicate is an overlay row after its base row
    let (base, overlay) = synthetic_a(true);
    let r = assert_oracle_agrees(&base, &[(&overlay, OverlayLayer::Overlay)], None, "a, duplicate");
    assert_eq!(r.err(), Some(Error::OverlayDuplicate { word_len: 1 }));
    let (base, overlay) = synthetic_a(false);
    assert_oracle_agrees(&base, &[(&overlay, OverlayLayer::Overlay)], None, "a, no duplicate").unwrap();
    // (b) 48+ rows of one reading and one score among higher and lower scores
    let b = synthetic_b();
    assert_oracle_agrees(&b, &[], None, "b").unwrap();
    // (c) one word, one score, 60 readings, file order the reverse of the readings' order
    let (base, overlay) = synthetic_c();
    let l = assert_oracle_agrees(&base, &[(&overlay, OverlayLayer::Overlay)], None, "c").unwrap();
    // the winner is the first of them in the file: reading r39 (the base text starts with it)
    let l = &*l.core;
    let word_of = |p: u32| &l.words[l.ents[p as usize].off as usize..(l.ents[p as usize].off + l.ents[p as usize].len) as usize];
    let pos = l.by_word[l.by_word.binary_search_by(|&p| word_of(p).cmp("共")).unwrap()];
    let ri = l.readings.partition_point(|r| r.start <= pos) - 1;
    let key = &l.key_pool[l.readings[ri].key_off as usize..(l.readings[ri].key_off + l.readings[ri].key_len) as usize];
    assert_eq!(key.iter().map(|&s| l.syl_names[s as usize].as_str()).collect::<Vec<_>>(), ["r39"]);

    // the layers' flags and the colloquial rows go through the same code: a mixed input with both
    let ovl = format!("a\t疊\t-1.0\tmanual\nd\t共\t-1.5\t0\nc\t異\t-1.0\t{c}\nz\t只在補位\t-1.0\t{c}\n", c = tone3::COLLOQ_TAG);
    let l = assert_oracle_agrees("a 基 -1.0\nb 共 -1.0\na-b 共同 -2.0\n", &[(&ovl, OverlayLayer::Overlay), ("a\t三\t-1.0\t0", OverlayLayer::Sandhi), ("a\t名\t-1.0\t0\n", OverlayLayer::Names), ("c\t包\t-3.0\tacg\n", OverlayLayer::PackOther), ("a\t外\t-1.0\t0\n", OverlayLayer::Extra)], None, "mixed").unwrap();
    assert_allocated_exactly(&l, "mixed");

    // the error paths (`Result`s equal)
    let bad = "no tabs here\n";
    let dup = "a\t基\t-1.0\t0\n";
    assert_eq!(assert_oracle_agrees("a 基 -1.0\n", &[(dup, OverlayLayer::Overlay), (bad, OverlayLayer::Names)], None, "dup then bad").err(), Some(Error::OverlayDuplicate { word_len: 1 }));
    assert_eq!(assert_oracle_agrees("a 基 -1.0\n", &[(bad, OverlayLayer::Overlay), (dup, OverlayLayer::PackOther)], None, "bad then dup").err(), Some(Error::BadOverlayRow { line_len: 12 }));
    assert_eq!(assert_oracle_agrees("a 基 x\n", &[(bad, OverlayLayer::Overlay)], None, "bad base").err(), Some(Error::BadScore { token_len: 1 }));
    assert_eq!(assert_oracle_agrees("# nothing\n", &[], None, "empty").err(), Some(Error::EmptyLexicon));
    let vt = VariantOrder::parse("a\t乙\t不在\tt\n").unwrap();
    assert_eq!(assert_oracle_agrees("a 甲 -1\na 乙 -2\n", &[], Some(&vt), "variant").err(), Some(Error::BadVariantOrder { line: 1 }));
}

// ---- ITEM-F4: the streamed reading table, and the order and repetition of the loads ----

/// `mcbpmf-data.txt` read line by line gives the reading table the whole text gives, on the shipped data with no pack and with all five: the dump of the
/// table (every single-character pair of a character with two readings, `{:?}` of the t) and the summary tag.
#[test]
fn reading_table_streamed_equals_the_whole_text() {
    let (dir, packs) = (data_root().join("data/lexicon"), data_root().join("data/packs"));
    let (base, exempt) = (std::fs::read_to_string(dir.join("mcbpmf-data.txt")).unwrap(), std::fs::read_to_string(dir.join(engine::READING_EXEMPT_FILE)).unwrap());
    for mask in [0, engine::PACK_ALL] {
        let (lex, _) = engine::load_lexicon_packs(&dir, Some((&packs, mask))).unwrap();
        let whole = reading::ReadingDecode::new(&lex, &base).with_exempt(&exempt).unwrap().with_mass(&lex, &base).with_syllable_norm(&lex);
        let streamed = engine::load_reading_decode(&lex, &dir).unwrap();
        let (a, b) = (whole.dump_table(&lex), streamed.dump_table(&lex));
        assert!(a.lines().count() > 100 && a == b, "mask {mask}: the dump of the table");
        assert_eq!(whole.tag(), streamed.tag(), "mask {mask}: the tag");
        // and through a file that holds the text with `\r\n` line ends: the same table
        let crlf = std::env::temp_dir().join(format!("shanjie-readingcrlf-{}-{mask}", std::process::id()));
        std::fs::create_dir_all(&crlf).unwrap();
        std::fs::write(crlf.join("mcbpmf-data.txt"), base.replace('\n', "\r\n")).unwrap();
        std::fs::write(crlf.join(engine::READING_EXEMPT_FILE), &exempt).unwrap();
        let from_crlf = engine::load_reading_decode(&lex, &crlf).map(|rd| rd.dump_table(&lex));
        let _ = std::fs::remove_dir_all(&crlf);
        assert!(from_crlf.unwrap() == a, "mask {mask}: crlf");
    }
}

/// A `mcbpmf-data.txt` that is not UTF-8 fails the load although the lexicon has no character the table counts (no floor pair, so the table is built
/// without reading a row): the file is still read to its end, as the whole-file read did (`LoadError::Read`, so `shanjie_engine_load_lm` code 3).
#[test]
fn reading_table_load_reads_a_file_that_nothing_counts_to_its_end() {
    let dir = std::env::temp_dir().join(format!("shanjie-readingbad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lex = lex("a 甲 -1.0\nb 乙 -1.0\n");
    std::fs::write(dir.join(engine::READING_EXEMPT_FILE), "# nothing\n").unwrap();
    std::fs::write(dir.join("mcbpmf-data.txt"), "a 甲 -1.0\nb 乙 -1.0\n").unwrap();
    let ok = engine::load_reading_decode(&lex, &dir).map(|_| ());
    // the bad bytes come late in the file, after rows that parse
    std::fs::write(dir.join("mcbpmf-data.txt"), b"a \xe7\x94\xb2 -1.0\nb \xe4\xb9\x99 -1.0\n# \xff\xfe\n").unwrap();
    let bad = engine::load_reading_decode(&lex, &dir);
    std::fs::remove_file(dir.join("mcbpmf-data.txt")).unwrap();
    let missing = engine::load_reading_decode(&lex, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    ok.unwrap();
    assert!(matches!(bad, Err(engine::LoadError::Read { kind: std::io::ErrorKind::InvalidData, .. })), "not UTF-8: {:?}", bad.err());
    assert!(matches!(missing, Err(engine::LoadError::Read { kind: std::io::ErrorKind::NotFound, .. })), "missing");
}

/// The output of typing `rows` (readings, syllable by syllable, then the candidate window), every key's whole `Output`, on an engine whose models are loaded.
fn typed(e: &mut engine::Engine, rows: &[Vec<String>]) -> Vec<engine::Output> {
    use engine::{Key, KeyKind};
    let l = engine::Layout::Standard;
    let mut outs = Vec::new();
    for syls in rows {
        e.reset(engine::ResetMode::Discard);
        for syl in syls {
            for c in syl.chars() {
                let key = match l.key_of_tone(c) {
                    Some(tk) if "ˊˇˋ˙".contains(c) => Key::ch(tk, 0),
                    _ => Key::ch(l.key_of_symbol(c).expect("symbol has a key"), 0),
                };
                outs.push(e.key(key).unwrap());
            }
            if !syl.chars().any(|c| "ˊˇˋ˙".contains(c)) {
                outs.push(e.key(Key::new(KeyKind::Space)).unwrap());
            }
        }
        for _ in 0..3 {
            outs.push(e.key(Key::new(KeyKind::Down)).unwrap());
        }
    }
    e.reset(engine::ResetMode::Discard);
    outs
}

/// `load_lm` and `load_colloquial` in either order, twice over, and after a failed `load_lm` give the engine that `load_lm` then `load_colloquial` give:
/// the pack words live in the lexicon (not in a text the engine kept), so nothing a load reads depends on the load before it. All five packs on; the rows
/// are words of each pack, typed as their reading, and a few ordinary phrases.
#[test]
fn loads_in_any_order_repeated_or_retried_give_the_same_engine() {
    let (dir, packs, lmd) = (data_root().join("data/lexicon"), data_root().join("data/packs"), data_root().join("data/lm"));
    let mut rows: Vec<Vec<String>> = Vec::new();
    for (_, f) in engine::PACK_FILES {
        let text = std::fs::read_to_string(packs.join(f)).unwrap();
        let ls: Vec<&str> = text.lines().collect();
        rows.extend(ls.iter().step_by(ls.len() / 2).take(2).map(|l| l.split('\t').next().unwrap().split('-').map(String::from).collect()));
    }
    rows.push(["ㄋㄧˇ", "ㄏㄠˇ"].map(String::from).to_vec());
    rows.push(["ㄐㄧㄣ", "ㄊㄧㄢ", "ㄊㄧㄢ", "ㄑㄧˋ", "ㄏㄠˇ"].map(String::from).to_vec());
    let (bigram, colloq) = (lmd.join("bigram.sjlm"), lmd.join("colloquial.sjlm"));
    let fresh = || engine::Engine::new_with_packs(&dir, engine::Layout::Standard, Some((&packs, engine::PACK_ALL))).unwrap();

    let mut reference = fresh();
    reference.load_lm(&bigram).unwrap();
    reference.load_colloquial(&colloq).unwrap();
    let want = typed(&mut reference, &rows);
    assert!(want.len() > 100);

    let mut reversed = fresh();
    reversed.load_colloquial(&colloq).unwrap();
    reversed.load_lm(&bigram).unwrap();
    assert!(typed(&mut reversed, &rows) == want, "load_colloquial, then load_lm");

    reference.load_lm(&bigram).unwrap();
    reference.load_colloquial(&colloq).unwrap();
    reference.load_lm(&bigram).unwrap();
    assert!(typed(&mut reference, &rows) == want, "every load twice, load_lm last");

    let mut retried = fresh();
    assert!(retried.load_lm(&lmd.join("no-such-model.sjlm")).is_err(), "a failed load_lm");
    retried.load_colloquial(&colloq).unwrap();
    assert!(retried.load_lm(&lmd.join("no-such-model.sjlm")).is_err());
    retried.load_lm(&bigram).unwrap();
    assert!(typed(&mut retried, &rows) == want, "after failed loads");
}
