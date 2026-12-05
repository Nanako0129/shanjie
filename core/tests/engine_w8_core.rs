//! WIN-W8-CORE tests:
//! 1. `Output::active_span_utf16_start` / `active_span_utf16_len` across all 8 states
//!    (empty, unigram `unigram_spans`, LM `path`, cursor positions, pending inside word,
//!     English run, digit `drun`, open candidate window, `c.rows` prediction items,
//!     `DigitAlt::Syllable`/`Digits`, `apply_rerank`/`set_profile`, SMP UTF-16).
//! 2. `Engine::set_vertical_expand` (default 0 unchanged, 1 latched, <= 9 vs > 9,
//!    all 3x9 navigation/digits/pick/reclamped formulas).
//! 3. `Engine::page` (invalid delta, closed window, all 4 window shapes, latching).
use core::digits::DigitTable;
use core::engine::*;
use core::lm::{CappedLexicon, Demote, Lm, Profile};
use core::Lexicon;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

#[path = "common/toy.rs"]
mod toy;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

struct Shared {
    lex: Arc<Lexicon>,
    lm: Arc<Lm>,
    capped: Arc<CappedLexicon>,
    digits: Arc<DigitTable>,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| {
        let dir = root().join("data/lexicon");
        let lm_file = root().join("data/lm/bigram.sjlm");
        assert!(lm_file.exists(), "data/lm/bigram.sjlm is missing");
        let lm = Lm::load(&lm_file).unwrap();
        let (lex, pack_text) = load_lexicon_packs(&dir, None).unwrap();
        let overlay = capping_overlay(&dir, &pack_text).unwrap();
        let demote = Demote::parse(&std::fs::read_to_string(dir.join("demote.tsv")).unwrap()).unwrap();
        let capped = Arc::new(CappedLexicon::new(lex.clone(), &overlay, &lm, Some(&demote)).unwrap());
        let digits = Arc::new(DigitTable::parse(&std::fs::read_to_string(dir.join("digits.tsv")).unwrap()).unwrap());
        Shared { lex, lm: Arc::new(lm), capped, digits }
    })
}

fn lm_engine() -> Engine {
    let s = shared();
    let mut e = Engine::with_lexicon(s.lex.clone(), Layout::Standard);
    e.set_lm(s.lm.clone(), s.capped.clone());
    e
}

fn unigram_engine() -> Engine {
    Engine::with_lexicon(shared().lex.clone(), Layout::Standard)
}

fn k(e: &mut Engine, key: Key) -> Output {
    e.key(key).unwrap()
}

fn kk(e: &mut Engine, kind: KeyKind) -> Output {
    k(e, Key::new(kind))
}

fn typ(e: &mut Engine, s: &str) -> Output {
    let mut last = None;
    for c in s.chars() {
        let key = if c == ' ' { Key::new(KeyKind::Space) } else { Key::ch(c, 0) };
        last = Some(k(e, key));
    }
    last.unwrap()
}

fn active(o: &Output) -> (u32, u32) {
    (o.active_span_utf16_start, o.active_span_utf16_len)
}

fn slice_utf16(s: &str, start: u32, len: u32) -> String {
    let u16s: Vec<u16> = s.encode_utf16().collect();
    let a = start as usize;
    let b = a + len as usize;
    assert!(b <= u16s.len(), "active span ({start}, {len}) exceeds UTF-16 len {}", u16s.len());
    String::from_utf16(&u16s[a..b]).unwrap()
}

fn tiny_lm_file() -> toy::TempFile {
    let mut b = b"SJLM0001".to_vec();
    b.extend(4u32.to_le_bytes());
    b.extend(10u64.to_le_bytes());
    b.extend(4u64.to_le_bytes());
    b.extend(0.75f64.to_le_bytes());
    for w in ["<s>", "</s>", "你", "好"] {
        b.extend((w.len() as u16).to_le_bytes());
        b.extend(w.as_bytes());
    }
    for u in [0u64, 0, 4, 1] {
        b.extend(u.to_le_bytes());
    }
    b.extend(1u32.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(4u64.to_le_bytes());
    for o in [0u32, 1] {
        b.extend(o.to_le_bytes());
    }
    b.extend(1u32.to_le_bytes());
    b.extend(2u32.to_le_bytes());
    b.extend(4u32.to_le_bytes());
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("shanjie-w8-tinylm-{}-{}.sjlm", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&p, b).unwrap();
    toy::TempFile(p)
}

fn tiny_lex_engine(n: usize) -> Engine {
    let mut text: String = (0..n).map(|i| format!("ㄋㄧˇ {} -1.0\n", char::from_u32(0x4E00 + i as u32).unwrap())).collect();
    text.push_str("ㄏㄠˇ 好 -1.0\n");
    let lex = Arc::new(Lexicon::parse(&text).unwrap());
    Engine::with_lexicon(lex, Layout::Standard)
}

fn tiny_ms_expand_engine(n: usize, expand: bool) -> Engine {
    let mut e = tiny_lex_engine(n);
    e.set_candidate_vertical(true).unwrap();
    e.set_key_scheme(1).unwrap();
    e.set_vertical_expand(expand).unwrap();
    e
}

// ---------- 1. active_span_utf16_start / active_span_utf16_len ----------

#[test]
fn active_span_empty_and_unigram_multi_char_with_learning_no_side_effect() {
    let mut e = unigram_engine();
    let o0 = e.reset(ResetMode::Discard);
    assert_eq!(active(&o0), (0, 0));

    // Unigram mode with learning on must keep self.path empty and use unigram_spans.
    e.set_learning(true);
    let o = typ(&mut e, "su3cl3");
    assert_eq!(o.preedit, "你好");
    assert_eq!(active(&o), (0, 2));
    assert!(e.path_starts().is_empty(), "self.path must stay empty without LM");

    // Re-pick a single char and commit: still no path / no spurious no-LM new word side effect.
    kk(&mut e, KeyKind::Space);
    // Find a single-char candidate (not "你好") so it exercises Fixed + unigram_spans.
    let mut cand = kk(&mut e, KeyKind::Down);
    for _ in 0..30 {
        if cand.candidates[cand.selected.unwrap()].chars().count() == 1 {
            break;
        }
        cand = kk(&mut e, KeyKind::Right);
    }
    let picked = kk(&mut e, KeyKind::Enter);
    assert_eq!(picked.preedit.chars().count(), 2);
    assert!(e.path_starts().is_empty(), "self.path remains empty after unigram pick");
    let left = kk(&mut e, KeyKind::Left);
    assert_eq!(active(&left), (0, 1));
    let committed = kk(&mut e, KeyKind::Enter);
    assert_eq!(active(&committed), (0, 0));
    assert!(e.path_starts().is_empty());
}

#[test]
fn active_span_lm_multi_words_cursor_positions_and_pending_inside_word() {
    let mut e = lm_engine();
    // "他世界" -> ["他", "世界"], path_starts = [0, 1] (verified in engine_repick.rs).
    let o = toy::type_syls(&mut e, &["ㄊㄚ", "ㄕˋ", "ㄐㄧㄝˋ"]);
    assert_eq!(o.preedit, "他世界");
    assert_eq!(e.path_starts(), vec![0, 1]);
    assert_eq!(active(&o), (1, 2));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "世界");

    // Cursor inside multi-char word "世界" (cursor == 2): still points to whole "世界".
    let o = kk(&mut e, KeyKind::Left);
    assert_eq!(active(&o), (1, 2));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "世界");

    // Cursor between "他" and "世界" (cursor == 1): points to left word "他".
    let o = kk(&mut e, KeyKind::Left);
    assert_eq!(active(&o), (0, 1));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "他");

    // Cursor == 0 (Home): covers syllable 0's word "他".
    let o = kk(&mut e, KeyKind::Home);
    assert_eq!(active(&o), (0, 1));

    // Unfinished syllable inserted inside multi-char word "世界" (cursor == 2): points to pending itself.
    kk(&mut e, KeyKind::Right);
    kk(&mut e, KeyKind::Right);
    let o = k(&mut e, Key::ch('1', 0)); // ㄅ
    assert_eq!(o.preedit, "他世ㄅ界");
    assert_eq!(active(&o), (2, 1));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "ㄅ");

    let o = kk(&mut e, KeyKind::Esc);
    assert_eq!(o.preedit, "他世界");
    assert_eq!(active(&o), (1, 2));
}

#[test]
fn active_span_english_run_and_digit_drun() {
    let mut e = lm_engine();
    e.set_english(true).unwrap();
    e.set_digit_table(Some(shared().digits.clone()));

    // Rule 3: open English run after Chinese.
    typ(&mut e, "su3"); // 你
    k(&mut e, Key::ch('a', MOD_SHIFT));
    k(&mut e, Key::ch('b', 0));
    let o = k(&mut e, Key::ch('c', 0));
    assert_eq!(o.preedit, "你Abc");
    assert_eq!((o.english_run_utf16_start, o.english_run_utf16_len), (1, 3));
    assert_eq!(active(&o), (1, 3));
    e.reset(ResetMode::Discard);

    // Rule 5: open digit run (`drun.buf[..r.m]` non-empty, no pending).
    e.set_left_context("下午");
    k(&mut e, Key::ch('2', 0));
    let o = k(&mut e, Key::ch('0', 0));
    assert_eq!(o.preedit, "20");
    assert_eq!(active(&o), (0, 2));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "20");

    // Rule 5 after Chinese in composition: "下午2" -> active span is "2" at (2, 1).
    e.reset(ResetMode::Discard);
    toy::type_syls(&mut e, &["ㄒㄧㄚˋ", "ㄨˇ"]);
    let o = k(&mut e, Key::ch('2', 0));
    assert_eq!(o.preedit, "下午2");
    assert_eq!(active(&o), (2, 1));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "2");

    // Rule 4 beats Rule 5 when a tail is pending inside drun ("12345" -> "1234ㄓ").
    e.reset(ResetMode::Discard);
    let o = typ(&mut e, "12345");
    assert_eq!(o.preedit, "1234ㄓ");
    assert_eq!(active(&o), (4, 1));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "ㄓ");
}

#[test]
fn active_span_candidate_window_multi_vs_single_char() {
    let mut e = lm_engine();
    typ(&mut e, "su3cl3");
    let o = kk(&mut e, KeyKind::Space);
    assert_eq!(o.preedit, "你好");
    assert_eq!(active(&o), (0, 2)); // "你好" (len 2)

    let mut o = o;
    for _ in 0..30 {
        if o.candidates[o.selected.unwrap()].chars().count() == 1 {
            break;
        }
        o = kk(&mut e, KeyKind::Right);
    }
    assert_eq!(o.candidates[o.selected.unwrap()].chars().count(), 1);
    assert_eq!(active(&o), (1, 1)); // single char covering "好"
}

#[test]
fn active_span_c_rows_prediction_items() {
    // Case A: cursor == 0, single unfinished symbol, Down opens prediction window (p.reading.len() >= 1 > cursor == 0).
    let mut e = lm_engine();
    e.set_left_context("我想喝一杯");
    let o = k(&mut e, Key::ch('s', 0)); // ㄋ
    assert!(!o.candidates.is_empty(), "prediction row must be non-empty");
    let w = kk(&mut e, KeyKind::Down);
    assert_eq!(w.selected, Some(0));
    assert_eq!(w.preedit, "ㄋ");
    assert_eq!(active(&w), (0, 1));

    // Case B: cursor > 0, p.reading.len() > cursor ("奶ㄔ" -> prediction "奶茶" has reading len 2 > cursor 1).
    let mut e = lm_engine();
    e.set_left_context("我想喝一杯");
    toy::type_syls(&mut e, &["ㄋㄞˇ"]);
    let o = k(&mut e, Key::ch('t', 0)); // ㄔ
    assert_eq!(o.preedit, "奶ㄔ");
    assert!(!o.candidates.is_empty(), "prediction row must be non-empty");
    let mut w = kk(&mut e, KeyKind::Down);
    assert_eq!(w.selected, Some(0));
    assert_eq!(w.preedit, "奶ㄔ");
    let a0 = active(&w);
    assert!(a0.0 + a0.1 == 2 && a0.1 >= 1, "active span ends at cursor+pending: {a0:?}");
    if let Some(pos) = w.candidates.iter().position(|c| c == "奶茶") {
        for _ in 0..pos {
            w = kk(&mut e, KeyKind::Right);
        }
        assert_eq!(active(&w), (0, 2));
    }
}

#[test]
fn active_span_digit_alt_syllable_and_digits() {
    let mut e = lm_engine();
    e.set_english(true).unwrap();
    e.set_digit_table(Some(shared().digits.clone()));

    // DigitAlt::Syllable { n >= 2 }: "1 9 8 4 Down" -> last item replaces "84" (n = 2).
    let o = typ(&mut e, "1984");
    assert_eq!(o.preedit, "1984");
    let mut o = kk(&mut e, KeyKind::Down);
    let total = o.total as usize;
    assert!(total >= 3);
    for _ in 0..(total - 2) {
        o = kk(&mut e, KeyKind::Right);
    }
    // Second-to-last is full-width "４" (len 1).
    assert_eq!(o.candidates[o.selected.unwrap()], "４");
    assert_eq!(active(&o), (3, 1));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "4");

    // Last item is DigitAlt::Syllable { n: 2, syl: "ㄚˋ" }.
    let o = kk(&mut e, KeyKind::Right);
    assert_eq!(o.selected.unwrap() + o.first as usize + 1, total);
    assert_eq!(active(&o), (2, 2));
    assert_eq!(slice_utf16(&o.preedit, o.active_span_utf16_start, o.active_span_utf16_len), "84");

    // DigitAlt::Digits: "8 4 _" -> syllable "ㄚˋ" closed by digit keys -> Down -> last item is "84".
    e.reset(ResetMode::Discard);
    typ(&mut e, "84 ");
    let mut o = kk(&mut e, KeyKind::Down);
    for _ in 0..(o.total as usize - 1) {
        o = kk(&mut e, KeyKind::Right);
    }
    assert_eq!(o.candidates[o.selected.unwrap()], "84");
    assert_eq!(active(&o), (0, 1));
}

#[test]
fn active_span_recomputes_on_apply_rerank_and_set_profile() {
    // 1. set_profile changes segmentation/word on row 287 ("可以電一個散熱墊" <-> "可以墊一個散熱墊").
    let mut e = lm_engine();
    let chat = typ(&mut e, "dk3u32u04u ek7n04bk42u04");
    assert_eq!(chat.preedit, "可以電一個散熱墊");
    let starts_chat = e.path_starts();
    let last_start = *starts_chat.last().unwrap();
    let expected_len = (chat.preedit.chars().count() - last_start) as u32;
    assert_eq!(active(&chat), (last_start as u32, expected_len));

    // Move cursor to index 3 (after "電" / "墊") and switch to Formal.
    for _ in 0..(chat.preedit.chars().count() - 3) {
        kk(&mut e, KeyKind::Left);
    }
    let formal = e.set_profile(Profile::Formal).unwrap();
    assert_eq!(formal.preedit, "可以墊一個散熱墊");
    let starts_formal = e.path_starts();
    let span_idx = starts_formal.iter().position(|&s| s <= 2 && starts_formal.get(starts_formal.iter().position(|&x| x == s).unwrap() + 1).is_none_or(|&e| 2 < e)).unwrap();
    let s0 = starts_formal[span_idx];
    let e0 = starts_formal.get(span_idx + 1).copied().unwrap_or(8);
    assert_eq!(active(&formal), (s0 as u32, (e0 - s0) as u32));

    // 2. apply_rerank recomputes active_span from updated path.
    let s = toy::shared();
    let model = toy::sjtl_for(100.0, f64::INFINITY, Some(&toy::lm_path()));
    let mut re = Engine::with_lexicon(s.lex.clone(), Layout::Standard);
    re.set_lm(s.lm.clone(), s.capped.clone());
    re.load_tinylm(&model).unwrap();
    re.set_rerank(true).unwrap();
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("eval/dev"))
        .unwrap()
        .filter_map(|x| x.ok().map(|x| x.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "txt"))
        .collect();
    files.sort();
    let mut rows = Vec::new();
    for f in files {
        rows.extend(core::eval::parse_rows(&std::fs::read_to_string(f).unwrap()).unwrap());
    }
    let rows = core::eval::usable(&s.lex, rows);
    let r12 = &rows[11];
    let syls12 = r12.reading.clone().unwrap_or_else(|| s.lex.to_syllables(&r12.sent).unwrap());
    let before = toy::type_syls(&mut re, &syls12);
    let job = re.take_rerank_job().expect("rerank job");
    let after = re.apply_rerank(job.run()).unwrap().expect("rerank changed row 12");
    assert_ne!(after.preedit, before.preedit);
    let starts = re.path_starts();
    let last_s = *starts.last().unwrap();
    let last_u16_start: u32 = after.preedit.chars().take(last_s).map(|c| c.len_utf16() as u32).sum();
    let total_u16 = after.preedit.encode_utf16().count() as u32;
    assert_eq!(active(&after), (last_u16_start, total_u16 - last_u16_start));
}

#[test]
fn active_span_smp_surrogate_pair_utf16() {
    // SMP characters U+20000 ('𠀀') and U+20001 ('𠀁'), each 2 UTF-16 code units.
    let lex = Arc::new(Lexicon::parse("ㄋㄧˇ 𠀀 -1.0\nㄏㄠˇ 𠀁 -1.0\n").unwrap());
    let mut e = Engine::with_lexicon(lex, Layout::Standard);
    e.set_english(true).unwrap();

    let o1 = typ(&mut e, "su3");
    assert_eq!(o1.preedit, "\u{20000}");
    assert_eq!(o1.cursor_utf16, 2);
    assert_eq!(active(&o1), (0, 2));

    let o2 = typ(&mut e, "cl3");
    assert_eq!(o2.preedit, "\u{20000}\u{20001}");
    assert_eq!(o2.cursor_utf16, 4);
    assert_eq!(active(&o2), (2, 2));

    let o3 = kk(&mut e, KeyKind::Left);
    assert_eq!(o3.cursor_utf16, 2);
    assert_eq!(active(&o3), (0, 2));

    // Pending symbol between two SMP chars.
    let o4 = k(&mut e, Key::ch('1', 0)); // ㄅ
    assert_eq!(o4.preedit, "\u{20000}ㄅ\u{20001}");
    assert_eq!(o4.cursor_utf16, 3);
    assert_eq!(active(&o4), (2, 1));
    kk(&mut e, KeyKind::Esc);

    // Candidate window open on second SMP char.
    kk(&mut e, KeyKind::Right);
    let o5 = kk(&mut e, KeyKind::Space);
    assert_eq!(active(&o5), (2, 2));
    kk(&mut e, KeyKind::Esc);

    // English run after two SMP chars.
    k(&mut e, Key::ch('a', MOD_SHIFT));
    let o6 = k(&mut e, Key::ch('b', 0));
    assert_eq!(o6.preedit, "\u{20000}\u{20001}Ab");
    assert_eq!(active(&o6), (4, 2));
}

// ---------- 2. Vertical 3-column expand ----------

#[test]
fn vertical_expand_default_zero_keeps_scheme1_unchanged() {
    let mut e = tiny_ms_expand_engine(30, false);
    typ(&mut e, "su3");
    let w = kk(&mut e, KeyKind::Down);
    assert_eq!((w.vertical, w.columns, w.candidates.len()), (1, 0, 9));
    for key in [
        Key::new(KeyKind::Tab),
        Key { kind: KeyKind::Tab, ch: '\0', modifiers: MOD_SHIFT },
        Key::new(KeyKind::Right),
    ] {
        let o = k(&mut e, key);
        assert!(o == w, "expand=0 must keep Tab/Shift+Tab/Right eaten");
    }
}

#[test]
fn vertical_expand_threshold_and_latching() {
    // total == 5 and total == 9 stay collapsed on Tab, Shift+Tab, Right.
    for n in [5usize, 9] {
        for trigger in [
            Key::new(KeyKind::Tab),
            Key { kind: KeyKind::Tab, ch: '\0', modifiers: MOD_SHIFT },
            Key::new(KeyKind::Right),
        ] {
            let mut e = tiny_ms_expand_engine(n, true);
            typ(&mut e, "su3");
            let w = kk(&mut e, KeyKind::Down);
            let o = k(&mut e, trigger);
            assert_eq!((o.columns, o.first, o.candidates.len()), (0, 0, n));
            assert!(o == w);
        }
    }

    // total == 10, 27, 30 expand on Tab, Shift+Tab, Right.
    for n in [10usize, 27, 30] {
        for trigger in [
            Key::new(KeyKind::Tab),
            Key { kind: KeyKind::Tab, ch: '\0', modifiers: MOD_SHIFT },
            Key::new(KeyKind::Right),
        ] {
            let mut e = tiny_ms_expand_engine(n, true);
            typ(&mut e, "su3");
            kk(&mut e, KeyKind::Down);
            let o = k(&mut e, trigger);
            assert_eq!(o.vertical, 1);
            assert_eq!(o.columns, WIN_EXPAND_COLS as u32);
            assert_eq!(o.first, 0);
            assert_eq!(o.candidates.len(), n.min(WIN_EXPAND_PAGE));
            assert_eq!(o.selected, Some(0));
        }
    }

    // Latching: toggling set_vertical_expand while open does not affect the open window.
    let mut e = tiny_ms_expand_engine(30, false);
    typ(&mut e, "su3");
    let w = kk(&mut e, KeyKind::Down);
    e.set_vertical_expand(true).unwrap();
    let o = kk(&mut e, KeyKind::Tab);
    assert!(o == w, "latched false at open");
    kk(&mut e, KeyKind::Esc);
    let w2 = kk(&mut e, KeyKind::Down);
    assert_eq!(w2.columns, 0);
    let ex = kk(&mut e, KeyKind::Tab);
    assert_eq!(ex.columns, 3);
    e.set_vertical_expand(false).unwrap();
    // Already expanded window keeps working even after expand=false.
    let r = kk(&mut e, KeyKind::Right);
    assert_eq!((r.columns, r.selected), (3, Some(9)));

    // Preserves sel and aligns first = (sel / 27) * 27 when expanding from page 2 or 4.
    let mut e = tiny_ms_expand_engine(30, true);
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Down);
    kk(&mut e, KeyKind::Space); // sel = 9, first = 9
    kk(&mut e, KeyKind::Down); // sel = 10
    let ex = kk(&mut e, KeyKind::Tab);
    assert_eq!((ex.columns, ex.first, ex.selected), (3, 0, Some(10)));

    let mut e = tiny_ms_expand_engine(30, true);
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Down);
    kk(&mut e, KeyKind::End); // sel = 29, first = 27
    let ex = kk(&mut e, KeyKind::Tab);
    assert_eq!((ex.columns, ex.first, ex.selected), (3, 27, Some(2)));
}

#[test]
fn vertical_expand_navigation_digits_pick_and_close() {
    let mut e = tiny_ms_expand_engine(30, true);
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Down);
    let ex = kk(&mut e, KeyKind::Tab);
    assert_eq!((ex.columns, ex.first, ex.selected, ex.candidates.len()), (3, 0, Some(0), 27));

    // Up wraps 0 -> 29 (first = 27, sel = 29 => selected = 2).
    let o = kk(&mut e, KeyKind::Up);
    assert_eq!((o.first, o.selected, o.candidates.len()), (27, Some(2), 3));
    // Down wraps 29 -> 0 (first = 0, sel = 0).
    let o = kk(&mut e, KeyKind::Down);
    assert_eq!((o.first, o.selected, o.candidates.len()), (0, Some(0), 27));

    // Move to index 26, Down crosses 27 boundary to first = 27, selected = 0.
    for _ in 0..26 {
        kk(&mut e, KeyKind::Down);
    }
    let o = kk(&mut e, KeyKind::Down);
    assert_eq!((o.first, o.selected), (27, Some(0)));
    // Up crosses back to first = 0, selected = 26.
    let o = kk(&mut e, KeyKind::Up);
    assert_eq!((o.first, o.selected), (0, Some(26)));

    // Right: from index 7 (col 0, row 7) -> 16 -> 25 -> wraps to next page (27 + 7.min(2) = 29) -> wraps to (0 + 2 = 2).
    kk(&mut e, KeyKind::Space); // first = 27
    kk(&mut e, KeyKind::Space); // first = 0, sel = 0
    for _ in 0..7 {
        kk(&mut e, KeyKind::Down);
    }
    assert_eq!(kk(&mut e, KeyKind::Right).selected, Some(16));
    assert_eq!(kk(&mut e, KeyKind::Right).selected, Some(25));
    let o = kk(&mut e, KeyKind::Right);
    assert_eq!((o.first, o.selected), (27, Some(2)));
    let o = kk(&mut e, KeyKind::Right);
    assert_eq!((o.first, o.selected), (0, Some(2)));

    // Left: from (0, 5) -> wraps to prev page (27, 29 -> selected 2); from (27, 28 -> selected 1) -> wraps to (0, last_col=2 -> 18+1 = 19).
    for _ in 0..3 {
        kk(&mut e, KeyKind::Down); // sel = 5
    }
    let o = kk(&mut e, KeyKind::Left);
    assert_eq!((o.first, o.selected), (27, Some(2)));
    let o = kk(&mut e, KeyKind::Up); // sel = 28 (first = 27, selected = 1)
    assert_eq!((o.first, o.selected), (27, Some(1)));
    let o = kk(&mut e, KeyKind::Left);
    assert_eq!((o.first, o.selected), (0, Some(19)));
    assert_eq!(kk(&mut e, KeyKind::Left).selected, Some(10));
    assert_eq!(kk(&mut e, KeyKind::Left).selected, Some(1));

    // Space / PageDown / PageUp / End
    let o = kk(&mut e, KeyKind::Space);
    assert_eq!((o.first, o.selected), (27, Some(0)));
    let o = kk(&mut e, KeyKind::PageDown);
    assert_eq!((o.first, o.selected), (0, Some(0)));
    let o = kk(&mut e, KeyKind::PageUp);
    assert_eq!((o.first, o.selected), (27, Some(0)));
    let o = kk(&mut e, KeyKind::PageUp);
    assert_eq!((o.first, o.selected), (0, Some(0)));
    let o = kk(&mut e, KeyKind::End);
    assert_eq!((o.first, o.selected), (27, Some(2)));

    // Tab / Shift+Tab eaten when already expanded.
    let before = o.clone();
    assert!(kk(&mut e, KeyKind::Tab) == before);
    assert!(k(&mut e, Key { kind: KeyKind::Tab, ch: '\0', modifiers: MOD_SHIFT }) == before);

    // Shift+Enter closes without choosing.
    let closed = k(&mut e, Key { kind: KeyKind::Enter, ch: '\0', modifiers: MOD_SHIFT });
    assert_eq!(closed.selected, None);
    assert_eq!(closed.preedit, before.preedit);

    // 1-9 digit pick in column 1 (total = 10): key '1' picks index 9, key '2' is out of range (eaten).
    let mut e10 = tiny_ms_expand_engine(10, true);
    typ(&mut e10, "su3");
    kk(&mut e10, KeyKind::Down);
    kk(&mut e10, KeyKind::Tab);
    let c1 = kk(&mut e10, KeyKind::Right); // sel = 9 (col 1, row 0)
    assert_eq!(c1.selected, Some(9));
    let eaten = k(&mut e10, Key::ch('2', 0));
    assert!(eaten == c1, "out-of-range digit in partial column is eaten");
    let picked = k(&mut e10, Key::ch('1', 0));
    assert_eq!(picked.selected, None);
    assert_eq!(picked.preedit, c1.candidates[9]);

    // pick(index) works across 0..27.
    let mut ep = tiny_ms_expand_engine(30, true);
    typ(&mut ep, "su3");
    kk(&mut ep, KeyKind::Down);
    let ex = kk(&mut ep, KeyKind::Tab);
    let want = ex.candidates[25].clone();
    let po = ep.pick(25).unwrap().unwrap();
    assert_eq!(po.selected, None);
    assert_eq!(po.preedit, want);
}

#[test]
fn vertical_expand_reclamped_on_cmd_backspace() {
    let lm_file = tiny_lm_file();
    let lm = Arc::new(Lm::load_opts(&lm_file, false, false, &[]).unwrap());
    let forget = Key { kind: KeyKind::Backspace, ch: '\0', modifiers: MOD_COMMAND };

    for (hao_count, expect_expanded_after) in [(8usize, false), (26usize, true)] {
        let hao1 = char::from_u32(0x7000).unwrap();
        let hao2 = char::from_u32(0x7001).unwrap();
        let two_w: String = [char::from_u32(0x7050).unwrap(), char::from_u32(0x7051).unwrap()].into_iter().collect();
        let mut lex_text = format!("ㄏㄠˇ {hao1} -7.0\nㄏㄠˇ {hao2} -7.5\nㄋㄧˇ-ㄏㄠˇ {two_w} -20.0\n");
        let mut ni_chars = Vec::new();
        for i in 0..hao_count {
            let ch = char::from_u32(0x7010 + i as u32).unwrap();
            ni_chars.push(ch);
            lex_text.push_str(&format!("ㄋㄧˇ {ch} {:.1}\n", -7.0 - 0.1 * i as f64));
        }
        let lex = Arc::new(Lexicon::parse(&lex_text).unwrap());
        let capped = Arc::new(CappedLexicon::new(lex.clone(), "", &lm, None).unwrap());
        let mut e = Engine::with_lexicon(lex, Layout::Standard);
        e.set_lm(lm.clone(), capped);
        e.set_prediction(false).unwrap();
        e.set_learning(true);

        // Teach "<ni_chars[1]><hao1>" as a new word under ["ㄋㄧˇ", "ㄏㄠˇ"].
        typ(&mut e, "su3cl3");
        kk(&mut e, KeyKind::Home);
        let target_word = ni_chars[1].to_string();
        let mut o = kk(&mut e, KeyKind::Space);
        for _ in 0..40 {
            if o.candidates[o.selected.unwrap()] == target_word {
                break;
            }
            o = kk(&mut e, KeyKind::Right);
        }
        assert_eq!(o.candidates[o.selected.unwrap()], target_word);
        kk(&mut e, KeyKind::Enter);
        let taught = format!("{}{hao1}", ni_chars[1]);
        assert_eq!(kk(&mut e, KeyKind::Enter).commit, taught);

        // Now open vertical scheme-1 window with vertical_expand = true at sentence start (Home).
        e.set_candidate_vertical(true).unwrap();
        e.set_key_scheme(1).unwrap();
        e.set_vertical_expand(true).unwrap();
        typ(&mut e, "su3cl3");
        kk(&mut e, KeyKind::Home);
        let mut w = kk(&mut e, KeyKind::Down);
        assert_eq!(w.total as usize, hao_count + 2); // new word + two_w + hao_count
        for _ in 0..(hao_count + 2) {
            if w.candidates[w.selected.unwrap()] == taught {
                break;
            }
            w = kk(&mut e, KeyKind::Down);
        }
        assert_eq!(w.candidates[w.selected.unwrap()], taught);
        let ex = kk(&mut e, KeyKind::Tab);
        assert_eq!(ex.columns, 3);
        assert_eq!(ex.candidates[ex.selected.unwrap()], taught);

        // Cmd+Backspace forgets the new word, dropping total by 1 (10 -> 9 or 28 -> 27).
        let after = k(&mut e, forget);
        assert_eq!(after.total as usize, hao_count + 1);
        if expect_expanded_after {
            assert_eq!(after.columns, 3, "28 -> 27 stays expanded");
            assert_eq!(after.candidates.len(), 27);
        } else {
            assert_eq!(after.columns, 0, "10 -> 9 collapses in reclamped");
            assert_eq!(after.first, 0);
            assert_eq!(after.candidates.len(), 9);
        }
    }
}

// ---------- 3. Engine::page ----------

#[test]
fn page_invalid_delta_and_closed_window() {
    let mut e = lm_engine();
    for bad in [0, 2, -2, i32::MIN, i32::MAX] {
        assert!(e.page(bad).unwrap().is_none(), "delta {bad} must return Ok(None)");
    }

    // Empty composition: handled = false, state unchanged.
    let p = e.page(1).unwrap().unwrap();
    assert!(!p.handled && p.preedit.is_empty());

    // Passive prediction row: handled = false, prediction row intact.
    e.set_left_context("我想");
    let before = k(&mut e, Key::ch('s', 0));
    assert!(!before.candidates.is_empty() && before.selected.is_none());
    let p = e.page(1).unwrap().unwrap();
    assert!(p == Output { handled: false, ..before.clone() });

    // Entered prediction row: handled = false, pred_sel intact.
    let entered = kk(&mut e, KeyKind::Tab);
    assert!(entered.selected == Some(0));
    let p = e.page(-1).unwrap().unwrap();
    assert!(p == Output { handled: false, ..entered });
}

#[test]
fn page_four_window_orientations_and_latching() {
    // 1. Horizontal collapsed: Space to page 2, then page(+1) / page(-1), clamped.
    let mut e = tiny_lex_engine(25);
    typ(&mut e, "su3");
    let p0 = kk(&mut e, KeyKind::Space);
    assert_eq!((p0.columns, p0.first, p0.selected), (0, 0, Some(0)));
    let p1 = kk(&mut e, KeyKind::Space); // sel = 9 (page 2)
    assert_eq!((p1.first, p1.selected), (9, Some(0)));
    let p2 = e.page(1).unwrap().unwrap();
    assert!(p2.handled && p2.first == 18 && p2.selected == Some(0));
    let p2_clamp = e.page(1).unwrap().unwrap();
    assert!(p2_clamp.handled && p2_clamp.first == 18 && p2_clamp.selected == Some(0));
    let p1_back = e.page(-1).unwrap().unwrap();
    assert!(p1_back.handled && p1_back.first == 9 && p1_back.selected == Some(0));
    let p0_back = e.page(-1).unwrap().unwrap();
    assert!(p0_back.handled && p0_back.first == 0 && p0_back.selected == Some(0));
    let p0_clamp = e.page(-1).unwrap().unwrap();
    assert!(p0_clamp.handled && p0_clamp.first == 0 && p0_clamp.selected == Some(0));

    // 2. Horizontal 5x9 grid with total = 60 (> 45): c.top in rows (units of 5 rows).
    let mut e = tiny_lex_engine(60);
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Space);
    let g0 = kk(&mut e, KeyKind::Down);
    assert_eq!((g0.columns, g0.first, g0.candidates.len(), g0.selected), (9, 0, 45, Some(0)));
    let g1 = e.page(1).unwrap().unwrap();
    assert!(g1.handled && g1.first == 45 && g1.selected == Some(0) && g1.candidates.len() == 15);
    let g1_clamp = e.page(1).unwrap().unwrap();
    assert!(g1_clamp.first == 45 && g1_clamp.selected == Some(0));
    let g0_back = e.page(-1).unwrap().unwrap();
    assert!(g0_back.handled && g0_back.first == 0 && g0_back.selected == Some(0) && g0_back.candidates.len() == 45);
    let g0_clamp = e.page(-1).unwrap().unwrap();
    assert!(g0_clamp.first == 0 && g0_clamp.selected == Some(0));

    // 3a. Vertical single column, c.ms == false (rule 5p): total = 10, sel = 8 -> page(+1) clamps without moving sel backwards.
    let mut e = tiny_lex_engine(10);
    e.set_candidate_vertical(true).unwrap();
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Space);
    for _ in 0..7 {
        kk(&mut e, KeyKind::Down);
    }
    let s8 = kk(&mut e, KeyKind::Down);
    assert_eq!((s8.first, s8.selected), (0, Some(8)));
    // Latching check: changing key_scheme while open must NOT change c.ms!
    e.set_key_scheme(1).unwrap();
    let clamped = e.page(1).unwrap().unwrap();
    assert!(clamped.handled && clamped.first == 1 && clamped.selected == Some(7), "c.ms == false clamped sel=8 at first=1 -> selected=7");
    let back = e.page(-1).unwrap().unwrap();
    assert!(back.handled && back.first == 0 && back.selected == Some(0));

    // 3b. Vertical single column, c.ms == true (rule 5m): wraps around.
    let mut e = tiny_ms_expand_engine(20, false);
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Down);
    // Latching check: changing key_scheme to 0 while open must NOT change c.ms!
    e.set_key_scheme(0).unwrap();
    assert_eq!(e.page(1).unwrap().unwrap().first, 9);
    assert_eq!(e.page(1).unwrap().unwrap().first, 18);
    assert_eq!(e.page(1).unwrap().unwrap().first, 0);
    assert_eq!(e.page(-1).unwrap().unwrap().first, 18);

    // 4. Vertical 3x9 expanded: wraps by 27.
    let mut e = tiny_ms_expand_engine(30, true);
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Down);
    let ex = kk(&mut e, KeyKind::Tab);
    assert_eq!((ex.columns, ex.first), (3, 0));
    let n1 = e.page(1).unwrap().unwrap();
    assert_eq!((n1.columns, n1.first, n1.selected, n1.candidates.len()), (3, 27, Some(0), 3));
    let n2 = e.page(1).unwrap().unwrap();
    assert_eq!((n2.columns, n2.first, n2.selected, n2.candidates.len()), (3, 0, Some(0), 27));
    let p1 = e.page(-1).unwrap().unwrap();
    assert_eq!((p1.columns, p1.first, p1.selected, p1.candidates.len()), (3, 27, Some(0), 3));
}
