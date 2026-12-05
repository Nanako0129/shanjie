//! Key scheme (docs/spec/keys-and-composition.md §4.1.1, `Engine::set_key_scheme`): every `m` row under both schemes, the whole-page vertical window of scheme 1,
//! the 128-unit limit for the rows that insert units, and a check that setting scheme 0 equals the default (output by output). Each K test asserts the existing
//! rule's result for scheme 0 explicitly. Output/Key hold input text and have no Debug: compare with `assert!(a == b)`. The lexicon is a toy one (no model), so the display of a
//! composition is `base`, whatever the first homophone is; expectations are written against `base` and the window's own list, never against a character.
use core::engine::*;
use core::Lexicon;
use std::sync::Arc;

/// ㄋㄧˇ (`su3`) has `n` one-character homophones (list order from `list_of`); ㄨㄛˇ (`ji3`) has 我.
fn lex(n: usize) -> Arc<Lexicon> {
    let mut text: String = (0..n).map(|i| format!("ㄋㄧˇ {} -1.0\n", char::from_u32(0x4E00 + i as u32).unwrap())).collect();
    text.push_str("ㄨㄛˇ 我 -1.0\n");
    Arc::new(Lexicon::parse(&text).unwrap())
}
fn list_of(l: &Lexicon) -> Vec<String> {
    l.entries(&["ㄋㄧˇ".to_string()]).into_iter().map(|(w, _)| w.to_string()).collect()
}
/// A vertical-window engine; `scheme` None never calls `set_key_scheme`.
fn eng(n: usize, scheme: Option<u32>) -> Engine {
    let mut e = Engine::with_lexicon(lex(n), Layout::Standard);
    e.set_candidate_vertical(true).unwrap();
    if let Some(s) = scheme {
        assert!(e.set_key_scheme(s).unwrap().is_some());
    }
    e
}
fn k(e: &mut Engine, key: Key) -> Output {
    e.key(key).unwrap()
}
fn kk(e: &mut Engine, kind: KeyKind) -> Output {
    k(e, Key::new(kind))
}
fn kn(kind: KeyKind) -> Key {
    Key::new(kind)
}
fn with_mod(kind: KeyKind, modifiers: u32) -> Key {
    Key { kind, ch: '\0', modifiers }
}
fn sh(c: char) -> Key {
    Key::ch(c, MOD_SHIFT)
}
fn ctl(c: char) -> Key {
    Key::ch(c, MOD_CONTROL)
}
/// Plain keys of a string; a space is the Space key.
fn t(s: &str) -> Vec<Key> {
    s.chars().map(|c| if c == ' ' { Key::new(KeyKind::Space) } else { Key::ch(c, 0) }).collect()
}
fn run(e: &mut Engine, keys: &[Key]) -> Output {
    let mut o = None;
    for &key in keys {
        o = Some(k(e, key));
    }
    o.unwrap()
}
fn typ(e: &mut Engine, s: &str) -> Output {
    run(e, &t(s))
}
fn presses(e: &mut Engine, n: usize, kind: KeyKind) -> Output {
    let mut o = None;
    for _ in 0..n {
        o = Some(kk(e, kind));
    }
    o.unwrap()
}
/// `su3`, then Down: the window of ㄋㄧˇ (the same key opens it in both schemes; scheme 1 gives Space to the space unit).
fn open_win(e: &mut Engine) -> Output {
    typ(e, "su3");
    let o = kk(e, KeyKind::Down);
    assert!(o.handled && o.vertical == 1 && o.selected == Some(0) && o.first == 0, "the window is open");
    o
}
fn at(o: &Output) -> usize {
    (o.first + o.selected.unwrap() as u32) as usize
}
/// `su3` typed: the display of the composition.
fn base_of(e: &mut Engine) -> String {
    typ(e, "su3").preedit
}
const SCHEMES: [u32; 2] = [0, 1];

// ---------- the setting ----------

#[test]
fn the_setting_codes_and_the_snapshot() {
    let mut e = eng(30, None);
    for bad in [2u32, 3, u32::MAX] {
        assert!(e.set_key_scheme(bad).unwrap().is_none(), "scheme {bad} changes nothing");
    }
    // Still scheme 0: Space opens the window.
    typ(&mut e, "su3");
    assert!(kk(&mut e, KeyKind::Space).selected == Some(0));
    kk(&mut e, KeyKind::Esc);
    // The snapshot with a window open equals the output before the call, as set_candidate_vertical's does.
    let before = kk(&mut e, KeyKind::Down);
    assert!(before.vertical == 1);
    assert!(e.set_key_scheme(1).unwrap().unwrap() == before);
    assert!(e.set_key_scheme(1).unwrap().unwrap() == before);
    // Nothing shown: handled 1, commit empty.
    let mut f = eng(30, None);
    let s = f.set_key_scheme(1).unwrap().unwrap();
    assert!(s.handled && s.commit.is_empty() && s.preedit.is_empty() && s.candidates.is_empty() && s.selected.is_none());
}

#[test]
fn an_open_window_keeps_the_scheme_it_opened_with() {
    // Opened under 0, then 1: the window still moves by one (no wrap at the first row); a window opened afterwards wraps.
    let mut e = eng(30, Some(0));
    let w = open_win(&mut e);
    e.set_key_scheme(1).unwrap();
    assert!(kk(&mut e, KeyKind::Up) == w, "scheme 0 window: Up at the first row does nothing");
    kk(&mut e, KeyKind::Esc);
    let w = kk(&mut e, KeyKind::Down);
    assert!(w.vertical == 1);
    let o = kk(&mut e, KeyKind::Up);
    assert!(o.first == 27 && at(&o) == 29, "scheme 1 window: Up at the first row goes to the last");
    // Opened under 1, then 0: still whole pages.
    e.set_key_scheme(0).unwrap();
    let o = kk(&mut e, KeyKind::PageUp);
    assert!(o.first == 18 && o.selected == Some(0), "scheme 1 window turns whole pages");
    let o = kk(&mut e, KeyKind::Backspace);
    assert!(o.vertical == 1 && o.first == 18, "scheme 1 window: Backspace is eaten, the window stays");
}

/// The scheme in force for a key is the open window's, read once when the key arrives (docs/spec/keys-and-composition.md §4.1.1): the setting changed with a window open
/// reaches no row, not even one the window closes under and lets the key go on to.
#[test]
fn the_keys_of_an_open_window_follow_the_scheme_it_opened_with() {
    // (a) A scheme 1 window, the setting then 0: every key still takes its scheme 1 row.
    let fresh = |open: u32, then: u32| {
        let mut e = eng(30, Some(open));
        let w = open_win(&mut e);
        e.set_key_scheme(then).unwrap();
        (e, w)
    };
    for key in [sh(','), sh('.'), sh('/'), sh('1'), Key::ch('[', 0), sh('a'), kn(KeyKind::Tab), with_mod(KeyKind::Tab, MOD_SHIFT), kn(KeyKind::Backspace)] {
        let (mut e, w) = fresh(1, 0);
        assert!(k(&mut e, key) == w, "scheme 1 window: K24a, K24, K17, K12 eat the key and the window stays");
    }
    for (key, mark) in [(',', '，'), ('.', '。'), (';', '；'), ('\'', '、'), ('[', '【'), (']', '】')] {
        let (mut e, w) = fresh(1, 0);
        let o = k(&mut e, ctl(key));
        assert!(o.handled && o.selected.is_none() && o.preedit == format!("{}{mark}", w.preedit), "scheme 1 window: K11 Ctrl+{key}");
    }
    let (mut e, w) = fresh(1, 0);
    let o = k(&mut e, ctl('\\'));
    assert!(!o.handled && o.candidates == w.candidates && o.selected == Some(0), "scheme 1 window: Ctrl+\\ passes through");
    // (b) A scheme 0 window, the setting then 1: every key still takes its scheme 0 row.
    for (key, full) in [(',', '，'), ('.', '。')] {
        let (mut e, w) = fresh(0, 1);
        let o = k(&mut e, sh(key));
        assert!(o.handled && o.selected.is_none() && o.preedit == format!("{}{full}", w.preedit), "scheme 0 window: rule 2 closes the window and inserts the full-width mark");
        let (mut e, w) = fresh(0, 1);
        let o = k(&mut e, ctl(key));
        assert!(!o.handled && o.candidates == w.candidates && o.selected == Some(0), "scheme 0 window: rule 1 passes Ctrl+{key} on, the window stays");
    }
    for key in [';', '\'', '[', ']'] {
        let (mut e, w) = fresh(0, 1);
        let o = k(&mut e, ctl(key));
        assert!(!o.handled && o.candidates == w.candidates && o.selected == Some(0), "scheme 0 window: rule 1 passes Ctrl+{key} on");
    }
    let (mut e, w) = fresh(0, 1);
    let o = k(&mut e, ctl('\\'));
    assert!(o.handled && o.selected.is_none() && o.preedit == format!("{}、", w.preedit), "scheme 0 window: Ctrl+\\ inserts 、");
    let (mut e, w) = fresh(0, 1);
    let o = k(&mut e, sh('a'));
    assert!(!o.handled && o.commit == w.preedit && o.selected.is_none(), "scheme 0 window: the window closes, rule 21 sends the composition and passes Shift+a on (not K7)");
    for key in [kn(KeyKind::Tab), with_mod(KeyKind::Tab, MOD_SHIFT)] {
        let (mut e, w) = fresh(0, 1);
        let o = k(&mut e, key);
        assert!(!o.handled && o.commit == w.preedit && o.selected.is_none(), "scheme 0 window: the window closes, rule 21 sends the composition and passes Tab on (not K6)");
    }
    // The next window opens under the new setting.
    let (mut e, _) = fresh(0, 1);
    kk(&mut e, KeyKind::Esc);
    kk(&mut e, KeyKind::Down);
    assert!(kk(&mut e, KeyKind::Backspace).vertical == 1, "a window opened after the change is a scheme 1 window");
}

// ---------- S1 ----------

#[test]
fn k1_k2_enter_on_an_unfinished_syllable() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let before = typ(&mut e, "s");
        assert!(before.preedit == "ㄋ");
        let o = kk(&mut e, KeyKind::Enter);
        if scheme == 0 {
            assert!(o.handled && o.commit == "ㄋ" && o.preedit.is_empty(), "12a");
        } else {
            assert!(o == before, "K1: eaten, nothing changes");
        }
        let mut e = eng(30, Some(scheme));
        typ(&mut e, "s");
        let o = k(&mut e, with_mod(KeyKind::Enter, MOD_SHIFT));
        if scheme == 0 {
            assert!(!o.handled && o.commit == "ㄋ", "12b");
        } else {
            assert!(o.handled && o.commit.is_empty() && o.preedit == "ㄋ", "K2");
        }
    }
}

#[test]
fn k3_shift_letter_on_an_unfinished_syllable() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        typ(&mut e, "s");
        let o = k(&mut e, sh('a'));
        if scheme == 0 {
            assert!(o.handled && o.commit.is_empty() && o.preedit == "ㄋ", "13: ignored");
        } else {
            assert!(o.handled && o.commit == "A" && o.preedit.is_empty() && o.cursor_utf16 == 0, "K3: the character is committed, never passed on");
            // Composition empty again: a plain key starts a new syllable.
            assert!(typ(&mut e, "s").preedit == "ㄋ");
        }
    }
}

#[test]
fn k3a_shift_letter_after_a_unit() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let base = base_of(&mut e);
        typ(&mut e, "s");
        let o = k(&mut e, sh('a'));
        if scheme == 0 {
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}ㄋ"), "13: ignored");
        } else {
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}A"), "K3a: ㄋ goes, the letter is a unit, the earlier unit stays");
        }
    }
}

#[test]
fn k4_space_on_an_unfinished_syllable_that_is_not_one() {
    // ㄋ alone is no syllable of the lexicon: Space does nothing under rule 10 already, so no `m` row. Checked on the toy and the real lexicon.
    let real = load_lexicon(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/lexicon")).unwrap();
    for lx in [lex(30), real] {
        for scheme in SCHEMES {
            let mut e = Engine::with_lexicon(lx.clone(), Layout::Standard);
            e.set_key_scheme(scheme).unwrap();
            let before = typ(&mut e, "s");
            let o = kk(&mut e, KeyKind::Space);
            assert!(o == before && o.commit.is_empty() && o.preedit == "ㄋ", "scheme {scheme}");
        }
    }
}

#[test]
fn k8_k9_k9a_k10_shift_comma_and_period() {
    for (key, full, half) in [(',', '，', '<'), ('.', '。', '>')] {
        for scheme in SCHEMES {
            // K8: nothing composed.
            let mut e = eng(30, Some(scheme));
            let o = k(&mut e, sh(key));
            if scheme == 0 {
                assert!(o.handled && o.preedit == full.to_string() && o.commit.is_empty(), "rule 2");
            } else {
                assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty(), "K8: passed on");
            }
            // K9: only an unfinished syllable.
            let mut e = eng(30, Some(scheme));
            typ(&mut e, "s");
            let o = k(&mut e, sh(key));
            if scheme == 0 {
                assert!(o.handled && o.commit.is_empty() && o.preedit == full.to_string(), "rule 2");
            } else {
                assert!(o.handled && o.commit == half.to_string() && o.preedit.is_empty(), "K9: committed, never passed on");
            }
            // K9a: a unit before the unfinished syllable.
            let mut e = eng(30, Some(scheme));
            let base = base_of(&mut e);
            typ(&mut e, "s");
            let o = k(&mut e, sh(key));
            let mark = if scheme == 0 { full } else { half };
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{mark}"), "K9a, scheme {scheme}");
            // K10: after a unit.
            let mut e = eng(30, Some(scheme));
            let base = base_of(&mut e);
            let o = k(&mut e, sh(key));
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{mark}"), "K10, scheme {scheme}");
            // The half-width unit is one unit: Backspace takes it whole.
            let o = kk(&mut e, KeyKind::Backspace);
            assert!(o.preedit == base);
        }
    }
}

// ---------- S2 ----------

#[test]
fn k5_space_in_a_composition() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let base = base_of(&mut e);
        let o = kk(&mut e, KeyKind::Space);
        if scheme == 0 {
            assert!(o.vertical == 1 && o.selected == Some(0), "rule 15 opens the window");
            continue;
        }
        assert!(o.handled && o.commit.is_empty() && o.selected.is_none() && o.preedit == format!("{base} "), "K5: a space unit");
        // Typing goes on, Down opens the window of the syllable before the cursor, picking and sending keep the space.
        typ(&mut e, "ji3");
        let o = kk(&mut e, KeyKind::Down);
        assert!(o.selected == Some(0) && o.preedit == format!("{base} 我"));
        let o = kk(&mut e, KeyKind::Enter);
        assert!(o.selected.is_none() && o.preedit == format!("{base} 我"), "the pick closes the window");
        let o = kk(&mut e, KeyKind::Enter);
        assert!(o.handled && o.commit == format!("{base} 我") && o.preedit.is_empty());
    }
}

#[test]
fn k6_tab_in_a_composition() {
    for scheme in SCHEMES {
        for key in [kn(KeyKind::Tab), with_mod(KeyKind::Tab, MOD_SHIFT)] {
            let mut e = eng(30, Some(scheme));
            let base = base_of(&mut e);
            let o = k(&mut e, key);
            if scheme == 0 {
                assert!(!o.handled && o.commit == base, "rule 21: sent, then passed on");
            } else {
                assert!(o.handled && o.commit.is_empty() && o.preedit == base, "K6: eaten");
            }
        }
    }
}

#[test]
fn k7_shift_letter_in_a_composition_and_backspace() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let base = base_of(&mut e);
        let o = k(&mut e, sh('a'));
        if scheme == 0 {
            assert!(!o.handled && o.commit == base, "rule 21");
            continue;
        }
        assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}A"), "K7");
        let o = typ(&mut e, "ji3");
        assert!(o.preedit == format!("{base}A我"));
        let o = kk(&mut e, KeyKind::Backspace);
        assert!(o.preedit == format!("{base}A"), "the syllable goes");
        let o = kk(&mut e, KeyKind::Backspace);
        assert!(o.preedit == base, "the letter goes whole");
    }
}

#[test]
fn k25_tone_keys_in_a_composition() {
    for scheme in SCHEMES {
        for (key, mark) in [('3', 'ˇ'), ('4', 'ˋ'), ('6', 'ˊ'), ('7', '˙')] {
            let mut e = eng(30, Some(scheme));
            let base = base_of(&mut e);
            let o = k(&mut e, Key::ch(key, 0));
            if scheme == 0 {
                assert!(o.handled && o.commit.is_empty() && o.preedit == base, "rule 16: ignored");
            } else {
                assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{mark}"), "K25 {key}");
            }
        }
    }
}

// ---------- K18: rules 16u and 15d (Up swaps the character before the cursor; Down opens with the shown item first) ----------

/// The toy lexicon plus ㄉㄚˋ 大 with the word 大小 over ㄉㄚˋ ㄉㄚˋ (its second character is not a single of ㄉㄚˋ), ㄇㄚ only in 媽媽 (no single), and two
/// two-syllable words over ㄋㄧˇ ㄨㄛˇ.
fn lex_k18(n: usize) -> Arc<Lexicon> {
    let mut text: String = (0..n).map(|i| format!("ㄋㄧˇ {} -1.0\n", char::from_u32(0x4E00 + i as u32).unwrap())).collect();
    text.push_str("ㄨㄛˇ 我 -1.0\nㄉㄚˋ 大 -1.0\nㄉㄚˋ-ㄉㄚˋ 大小 -0.1\nㄇㄚ-ㄇㄚ 媽媽 -0.1\nㄋㄧˇ-ㄨㄛˇ 甲乙 -0.1\nㄋㄧˇ-ㄨㄛˇ 丙丁 -0.2\n");
    Arc::new(Lexicon::parse(&text).unwrap())
}
fn eng_k18(n: usize, scheme: u32) -> Engine {
    let mut e = Engine::with_lexicon(lex_k18(n), Layout::Standard);
    e.set_candidate_vertical(true).unwrap();
    assert!(e.set_key_scheme(scheme).unwrap().is_some());
    e
}
fn singles(n: usize) -> Vec<String> {
    list_of(&lex_k18(n))
}
fn up(e: &mut Engine) -> Output {
    kk(e, KeyKind::Up)
}
/// The window is open on `first_item`, selected at the top of the first page.
fn opened_on(o: &Output, first_item: &str) -> bool {
    o.selected == Some(0) && o.first == 0 && o.candidates.first().map(String::as_str) == Some(first_item)
}
/// Every item of the open window, page by page (Space turns the page in scheme 1; the window stays open).
fn whole_list(e: &mut Engine, mut o: Output) -> Vec<String> {
    let mut v = Vec::new();
    loop {
        v.extend(o.candidates.clone());
        if o.first as usize + 9 >= o.total as usize {
            return v;
        }
        o = kk(e, KeyKind::Space);
    }
}

#[test]
fn k18_scheme0_ignores_up_in_a_composition() {
    // Rule 16 in scheme 0, field by field, however many presses.
    let mut e = eng_k18(30, 0);
    let before = typ(&mut e, "su3");
    for _ in 0..4 {
        let o = up(&mut e);
        assert!(o == before && o.handled && o.commit.is_empty());
    }
}

#[test]
fn k18_three_presses_swap_third_then_second_then_open_with_the_shown_first() {
    let l = singles(30);
    let mut e = eng_k18(30, 1);
    assert_eq!(typ(&mut e, "su3").preedit, l[0]);
    let o = up(&mut e);
    assert!(o.handled && o.commit.is_empty() && o.selected.is_none() && o.preedit == l[2], "1st: the 3rd item of [shown, rest]");
    let o = up(&mut e);
    assert!(o.selected.is_none() && o.preedit == l[1], "2nd: the 2nd item");
    let o = up(&mut e);
    assert!(opened_on(&o, &l[1]) && o.preedit == l[1], "3rd: the window, the shown character first");
    // The others keep the lexicon order behind it.
    let full = whole_list(&mut e, o);
    let rest: Vec<String> = l.iter().filter(|w| **w != l[1]).cloned().collect();
    assert!(full.len() == l.len() && full[0] == l[1] && full[1..] == rest[..], "the rest keep their order");
    // Back on the first page (Space after the last page), a 4th Up is K13: the last item of the last page.
    kk(&mut e, KeyKind::Space);
    let o = up(&mut e);
    assert!(o.selected.is_some() && at(&o) == l.len() - 1, "4th: K13");
}

#[test]
fn k18_a_shown_character_that_is_not_the_first_single() {
    // Pick the 6th single first: the base is [it, the rest in order], so the presses take the 2nd and 1st singles of the lexicon.
    let l = singles(30);
    let mut e = eng_k18(30, 1);
    open_win(&mut e);
    let o = k(&mut e, Key::ch('6', 0));
    assert!(o.selected.is_none() && o.preedit == l[5]);
    assert!(up(&mut e).preedit == l[1], "1st: base [l5, l0, l1, ...][2]");
    assert!(up(&mut e).preedit == l[0], "2nd: base[1]");
    assert!(opened_on(&up(&mut e), &l[0]), "3rd: the shown one first");
}

#[test]
fn k18_short_lists() {
    // Two singles: the first press takes the 2nd, the second opens. One single: the first press opens.
    let l = singles(2);
    let mut e = eng_k18(2, 1);
    typ(&mut e, "su3");
    assert!(up(&mut e).preedit == l[1]);
    assert!(opened_on(&up(&mut e), &l[1]));
    let mut e = eng_k18(1, 1);
    typ(&mut e, "su3");
    assert!(opened_on(&up(&mut e), &singles(1)[0]));
}

#[test]
fn k18_only_the_character_before_the_cursor_changes() {
    let l = singles(30);
    // At the end of 我 + ㄋㄧˇ.
    let mut e = eng_k18(30, 1);
    typ(&mut e, "ji3su3");
    assert_eq!(up(&mut e).preedit, format!("我{}", l[2]));
    // In the middle: ㄋㄧˇ ㄋㄧˇ, cursor between them.
    let mut e = eng_k18(30, 1);
    let shown = typ(&mut e, "su3su3").preedit;
    kk(&mut e, KeyKind::Left);
    let o = up(&mut e);
    let second: String = shown.chars().nth(1).unwrap().to_string();
    assert_eq!(o.preedit, format!("{}{second}", l[2]));
    assert_eq!(o.cursor_utf16, 1);
}

#[test]
fn k18_ignored_like_rule_16() {
    // Cursor at 0; punctuation (Ctrl+, in scheme 1) before the cursor; a shown character that is not one of the syllable's singles (the 小 of 大小 over
    // ㄉㄚˋ). Each: the output is the one before the key, field by field. A syllable with no single at all cannot be typed: one that only words have
    // (ㄇㄚ in 媽媽) is not accepted (docs/spec/keys-and-composition.md §3.2), checked here too.
    let mut e = eng_k18(30, 1);
    assert_eq!(typ(&mut e, "a8 ").preedit, "ㄇㄚ", "not accepted: still unfinished");
    let mut cases: Vec<(&str, Engine, Output)> = Vec::new();
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    let o = kk(&mut e, KeyKind::Home);
    cases.push(("cursor 0", e, o));
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    let o = k(&mut e, ctl(','));
    cases.push(("punctuation", e, o));
    let mut e = eng_k18(30, 1);
    let o = typ(&mut e, "284284");
    assert_eq!(o.preedit, "大小");
    cases.push(("not a single", e, o));
    for (name, mut e, before) in cases {
        let o = up(&mut e);
        assert!(o == before && o.handled, "{name}");
        assert!(up(&mut e) == before, "{name}, again");
    }
}

#[test]
fn k18_a_key_in_between_starts_a_new_run_except_rule_1() {
    let l = singles(30);
    // Up, (Left Right | Down Esc), Up, Up: the run starts again from [l2, l0, l1, ...], so the last Up swaps (to l0) instead of opening.
    for between in [vec![kn(KeyKind::Left), kn(KeyKind::Right)], vec![kn(KeyKind::Down), kn(KeyKind::Esc)]] {
        let mut e = eng_k18(30, 1);
        typ(&mut e, "su3");
        assert!(up(&mut e).preedit == l[2]);
        run(&mut e, &between);
        assert!(up(&mut e).preedit == l[1]);
        let o = up(&mut e);
        assert!(o.selected.is_none() && o.preedit == l[0], "a new run, not the 3rd press");
    }
    // After the 3rd press opened the window and Esc closed it, Up starts a new run (a swap, not K13).
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    presses(&mut e, 3, KeyKind::Up);
    kk(&mut e, KeyKind::Esc);
    let o = up(&mut e);
    assert!(o.selected.is_none() && o.preedit == l[2], "base [l1, l0, l2, ...][2]");
    // A rule 1 key (Ctrl+A) changes nothing: the third Up still opens.
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    up(&mut e);
    assert!(!k(&mut e, ctl('a')).handled);
    up(&mut e);
    assert!(opened_on(&up(&mut e), &l[1]));
}

#[test]
fn k18_calls_that_are_not_keys() {
    let l = singles(30);
    // set_profile changes neither the syllables, the cursor nor the shown character: the run goes on, and the third Up opens.
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    up(&mut e);
    e.set_profile(core::lm::Profile::Formal).unwrap();
    assert!(up(&mut e).preedit == l[1]);
    assert!(opened_on(&up(&mut e), &l[1]));
    // reset and the same syllable typed again: the shown character is not the one the last press put there, so a new run.
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    up(&mut e);
    e.reset(ResetMode::Discard);
    typ(&mut e, "su3");
    assert!(up(&mut e).preedit == l[2], "a new run");
    assert!(up(&mut e).preedit == l[1]);
    assert!(opened_on(&up(&mut e), &l[1]));
}

#[test]
fn k18_down_then_esc_then_up_is_up() {
    let mut a = eng_k18(30, 1);
    typ(&mut a, "su3");
    let direct = up(&mut a);
    let mut b = eng_k18(30, 1);
    typ(&mut b, "su3");
    kk(&mut b, KeyKind::Down);
    kk(&mut b, KeyKind::Esc);
    assert!(up(&mut b) == direct);
}

#[test]
fn k18_down_opens_with_the_shown_item_first() {
    let l = singles(30);
    // After one Up the window starts with the shown character, selected (rule 15d).
    let mut e = eng_k18(30, 1);
    typ(&mut e, "su3");
    up(&mut e);
    assert!(opened_on(&kk(&mut e, KeyKind::Down), &l[2]));
    // Scheme 0: the 3rd single picked through the window, then Down keeps the lexicon order.
    let mut e = eng_k18(30, 0);
    open_win(&mut e);
    assert!(k(&mut e, Key::ch('3', 0)).preedit == l[2]);
    assert!(opened_on(&kk(&mut e, KeyKind::Down), &l[0]), "scheme 0: the lexicon order");
    // Two syllables under scheme 1: Home + Down anchors at 0 (甲乙 is first and selected; pick 丙丁, cursor moves to 2);
    // Home + Down again starts with 丙丁, 甲乙 behind it; End + Down at sentence end lists only the last unit [1..2).
    let mut e = eng_k18(30, 1);
    assert_eq!(typ(&mut e, "su3ji3").preedit, "甲乙");
    kk(&mut e, KeyKind::Home);
    let o = kk(&mut e, KeyKind::Down);
    assert!(opened_on(&o, "甲乙") && o.candidates.get(1).map(String::as_str) == Some("丙丁"));
    assert_eq!((o.active_span_utf16_start, o.active_span_utf16_len), (0, 2));
    let picked = k(&mut e, Key::ch('2', 0));
    assert_eq!(picked.preedit, "丙丁");
    assert_eq!(picked.cursor_utf16, 2);
    kk(&mut e, KeyKind::Home);
    let o = kk(&mut e, KeyKind::Down);
    assert!(opened_on(&o, "丙丁") && o.candidates.get(1).map(String::as_str) == Some("甲乙"));
    kk(&mut e, KeyKind::Esc);
    kk(&mut e, KeyKind::End);
    let o = kk(&mut e, KeyKind::Down);
    assert_eq!(o.candidates, vec!["我"]);
    assert_eq!((o.active_span_utf16_start, o.active_span_utf16_len), (1, 1));
}

#[test]
fn k19_shift_enter_in_a_composition() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let base = base_of(&mut e);
        let o = k(&mut e, with_mod(KeyKind::Enter, MOD_SHIFT));
        assert!(o.commit == base && o.preedit.is_empty(), "the composition is sent as it is");
        assert!(o.handled == (scheme == 1), "19a passes the line break on; K19 does not");
    }
}

// ---------- any state ----------

#[test]
fn k11_ctrl_comma_and_period() {
    for scheme in SCHEMES {
        for (key, mark) in [(',', '，'), ('.', '。'), (';', '；'), ('\'', '、'), ('[', '【'), (']', '】')] {
            // S0
            let mut e = eng(30, Some(scheme));
            let o = k(&mut e, ctl(key));
            if scheme == 0 {
                assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty(), "rule 1 Ctrl+{key}");
            } else {
                assert!(o.handled && o.commit.is_empty() && o.preedit == mark.to_string(), "K11 in S0 Ctrl+{key}");
            }
            // S1: the unfinished syllable goes.
            let mut e = eng(30, Some(scheme));
            let before = typ(&mut e, "s");
            let o = k(&mut e, ctl(key));
            if scheme == 0 {
                assert!(!o.handled && o == Output { handled: false, ..before.clone() }, "rule 1 Ctrl+{key} changes nothing");
            } else {
                assert!(o.handled && o.preedit == mark.to_string(), "K11 in S1 Ctrl+{key}");
            }
            // S2: after the composition.
            let mut e = eng(30, Some(scheme));
            let base = base_of(&mut e);
            let o = k(&mut e, ctl(key));
            if scheme == 0 {
                assert!(!o.handled && o.preedit == base, "rule 1 Ctrl+{key}");
            } else {
                assert!(o.handled && o.preedit == format!("{base}{mark}"), "K11 in S2 Ctrl+{key}");
            }
            // S3: the window closes first.
            let mut e = eng(30, Some(scheme));
            let w = open_win(&mut e);
            let base = w.preedit.clone();
            let o = k(&mut e, ctl(key));
            if scheme == 0 {
                assert!(!o.handled && o.candidates == w.candidates && o.selected == Some(0), "rule 1 Ctrl+{key}: the window stays");
            } else {
                assert!(o.handled && o.selected.is_none() && o.preedit == format!("{base}{mark}"), "K11 in S3 Ctrl+{key}");
            }
        }
    }
    // Ctrl+\ inserts 、 in scheme 0 (S0..S3), and passes through in scheme 1 (S0..S3).
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let o = k(&mut e, ctl('\\'));
        if scheme == 0 {
            assert!(o.handled && o.preedit == "、");
        } else {
            assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty());
        }
        let mut e = eng(30, Some(scheme));
        let before = typ(&mut e, "s");
        let o = k(&mut e, ctl('\\'));
        if scheme == 0 {
            assert!(o.handled && o.preedit == "、");
        } else {
            assert!(!o.handled && o == Output { handled: false, ..before });
        }
        let mut e = eng(30, Some(scheme));
        let base = base_of(&mut e);
        let o = k(&mut e, ctl('\\'));
        if scheme == 0 {
            assert!(o.handled && o.preedit == format!("{base}、"));
        } else {
            assert!(!o.handled && o.preedit == base);
        }
        let mut e = eng(30, Some(scheme));
        let w = open_win(&mut e);
        let base = w.preedit.clone();
        let o = k(&mut e, ctl('\\'));
        if scheme == 0 {
            assert!(o.handled && o.selected.is_none() && o.preedit == format!("{base}、"));
        } else {
            assert!(!o.handled && o.candidates == w.candidates && o.selected == Some(0));
        }
    }
    // All remaining 14 Ctrl+<key> (and Ctrl+a, Ctrl+Shift+,) pass through in scheme 1 across S0..S3.
    let inactive = ['/', '`', '-', '=', '1', '2', '3', '4', '5', '6', '7', '8', '9', '0', 'a'];
    for ch in inactive {
        let mut e = eng(30, Some(1));
        assert!(!k(&mut e, ctl(ch)).handled, "S0 Ctrl+{ch}");
        let mut e = eng(30, Some(1));
        let s1 = typ(&mut e, "s");
        let o = k(&mut e, ctl(ch));
        assert!(!o.handled && o == Output { handled: false, ..s1 }, "S1 Ctrl+{ch}");
        let mut e = eng(30, Some(1));
        let s2 = typ(&mut e, "su3");
        let o = k(&mut e, ctl(ch));
        assert!(!o.handled && o == Output { handled: false, ..s2 }, "S2 Ctrl+{ch}");
        let mut e = eng(30, Some(1));
        let w = open_win(&mut e);
        let o = k(&mut e, ctl(ch));
        assert!(!o.handled && o.candidates == w.candidates && o.selected == Some(0), "S3 Ctrl+{ch}");
    }
    let mut e = eng(30, Some(1));
    let before = typ(&mut e, "su3");
    assert!(!k(&mut e, Key::ch(',', MOD_CONTROL | MOD_SHIFT)).handled && k(&mut e, ctl('a')).preedit == before.preedit);
}

#[test]
fn rule_2m_all_plain_and_shifted_symbols_and_mac_preserved() {
    const MS_SHIFT: [(char, char); 21] = [
        ('\'', '"'), (',', '<'), ('-', '_'), ('.', '>'), ('/', '?'),
        ('0', ')'), ('1', '!'), ('2', '@'), ('3', '#'), ('4', '$'),
        ('5', '%'), ('6', '^'), ('7', '&'), ('8', '*'), ('9', '('),
        (';', ':'), ('=', '+'), ('[', '{'), ('\\', '|'), (']', '}'),
        ('`', '~'),
    ];
    const MS_PLAIN: [char; 6] = ['[', ']', '\\', '\'', '=', '`'];

    // Scheme 1: all 21 Shift+<symbol> and 6 plain symbol keys follow Rule 2m in S0/S1/S2/S3,
    // even if punct_layout=1 or half_punct_mask=ALL is set.
    for (punct_layout, hp_mask) in [(0, 0), (1, HALF_PUNCT_ALL_MASK)] {
        for (ch, ascii, is_shift) in MS_SHIFT.iter().map(|&(k, a)| (k, a, true)).chain(MS_PLAIN.iter().map(|&k| (k, k, false))) {
            let key = if is_shift { sh(ch) } else { Key::ch(ch, 0) };
            // S0: passthrough.
            let mut e = eng(30, Some(1));
            e.set_punct_layout(punct_layout).unwrap();
            e.set_half_punct(hp_mask).unwrap();
            let o = k(&mut e, key);
            assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty(), "scheme 1 S0 {ch} shift={is_shift}");
            // S1: pending dropped, half-width ASCII committed.
            let mut e = eng(30, Some(1));
            e.set_punct_layout(punct_layout).unwrap();
            e.set_half_punct(hp_mask).unwrap();
            typ(&mut e, "s");
            let o = k(&mut e, key);
            assert!(o.handled && o.commit == ascii.to_string() && o.preedit.is_empty(), "scheme 1 S1 {ch} shift={is_shift}");
            // S2: inserted as half-width unit at cursor.
            let mut e = eng(30, Some(1));
            e.set_punct_layout(punct_layout).unwrap();
            e.set_half_punct(hp_mask).unwrap();
            let base = base_of(&mut e);
            let o = k(&mut e, key);
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{ascii}"), "scheme 1 S2 {ch} shift={is_shift}");
            // S3: eaten, window stays open.
            let mut e = eng(30, Some(1));
            e.set_punct_layout(punct_layout).unwrap();
            e.set_half_punct(hp_mask).unwrap();
            let w = open_win(&mut e);
            let o = k(&mut e, key);
            assert!(o == w, "scheme 1 S3 {ch} shift={is_shift} eats & keeps window open");
        }
    }

    // Scheme 1 ETen: plain ' and = stay Zhuyin (ㄘ, ㄦ), while [ ] \ ` take Rule 2m.
    for (ch, zh) in [('\'', "ㄘ"), ('=', "ㄦ")] {
        let mut e = Engine::with_lexicon(lex(30), Layout::Eten);
        e.set_key_scheme(1).unwrap();
        let o = k(&mut e, Key::ch(ch, 0));
        assert!(o.handled && o.preedit == zh, "ETen scheme 1 plain {ch} stays Zhuyin");
    }
    for ch in ['[', ']', '\\', '`'] {
        let mut e = Engine::with_lexicon(lex(30), Layout::Eten);
        e.set_key_scheme(1).unwrap();
        let o = k(&mut e, Key::ch(ch, 0));
        assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty(), "ETen scheme 1 plain {ch} passes through in S0");
    }

    // Scheme 0 (Mac): full-width punctuation across PunctLayout 0/1 and HalfPunctMask remains untouched.
    let mac_shift0 = [
        (',', '，'), ('.', '。'), ('/', '？'), ('1', '！'), (';', '：'),
        ('[', '『'), (']', '』'), ('9', '（'), ('0', '）'), ('`', '～'),
        ('\\', '｜'), ('\'', '“'), ('=', '＋'),
    ];
    let mac_plain0 = [('[', '「'), (']', '」'), ('\\', '、'), ('\'', '‘'), ('=', '＝'), ('`', '·')];
    for (ch, full) in mac_shift0 {
        let mut e = eng(30, Some(0));
        let o = k(&mut e, sh(ch));
        assert!(o.handled && o.preedit == full.to_string(), "Mac layout 0 Shift+{ch}");
    }
    for (ch, full) in mac_plain0 {
        let mut e = eng(30, Some(0));
        let o = k(&mut e, Key::ch(ch, 0));
        assert!(o.handled && o.preedit == full.to_string(), "Mac layout 0 plain {ch}");
    }
    let mut e1 = eng(30, Some(0));
    e1.set_punct_layout(1).unwrap();
    assert_eq!(k(&mut e1, Key::ch('\'', 0)).preedit, "、");
    e1.reset(ResetMode::Discard);
    assert_eq!(k(&mut e1, sh('\'')).preedit, "；");
    e1.reset(ResetMode::Discard);
    assert_eq!(k(&mut e1, Key::ch('\\', 0)).preedit, "＼");
    e1.reset(ResetMode::Discard);
    assert_eq!(k(&mut e1, sh('2')).preedit, "＠");
}

#[test]
fn scheme_1_has_no_punctuation_candidate_table() {
    let custom_table = "。\t．\t……\t⋯⋯\n、\t——\n～\t——\n";
    // Scheme 1: even when a custom table is installed via set_punctuation, Down lists only the typed mark;
    // Ctrl+. + Down + 7 + Enter returns "。" (never …… or ⋯⋯).
    let mut e = eng(30, Some(1));
    assert!(e.set_punctuation(custom_table));
    k(&mut e, ctl('.'));
    let d = kk(&mut e, KeyKind::Down);
    assert_eq!(d.candidates, vec!["。"], "scheme 1 Down on 。 has no candidate table");
    let after7 = k(&mut e, Key::ch('7', 0));
    assert!(after7.handled && after7.selected == Some(0) && after7.preedit == "。", "7 does not pick ……");
    let after8 = k(&mut e, Key::ch('8', 0));
    assert!(after8.handled && after8.selected == Some(0) && after8.preedit == "。", "8 does not pick ⋯⋯");
    let chosen = kk(&mut e, KeyKind::Enter);
    assert!(chosen.selected.is_none() && chosen.preedit == "。");
    assert_eq!(kk(&mut e, KeyKind::Enter).commit, "。");

    for (key, mark) in [(',', "，"), (';', "；"), ('\'', "、"), ('[', "【"), (']', "】")] {
        let mut e = eng(30, Some(1));
        assert!(e.set_punctuation(custom_table));
        k(&mut e, ctl(key));
        let d = kk(&mut e, KeyKind::Down);
        assert_eq!(d.candidates, vec![mark], "scheme 1 Ctrl+{key} Down lists only {mark}");
    }

    // Scheme 0 (Mac): DEFAULT_PUNCT and set_punctuation alternatives remain intact.
    let mut m_def = eng(30, Some(0));
    k(&mut m_def, sh('.'));
    let d_def = kk(&mut m_def, KeyKind::Down);
    assert_eq!(d_def.candidates, vec!["。", "．", "〉", "》", "﹀", "︾"]);

    let mut m_tbl = eng(30, Some(0));
    assert!(m_tbl.set_punctuation(custom_table));
    k(&mut m_tbl, sh('.'));
    let d_tbl = kk(&mut m_tbl, KeyKind::Down);
    assert_eq!(d_tbl.candidates, vec!["。", "．", "……", "⋯⋯"]);
    assert_eq!(k(&mut m_tbl, Key::ch('3', 0)).preedit, "……");
}

#[test]
fn mac_scheme0_punct_matrix_unchanged() {
    const ALL_SHIFT_SYMBOLS: [char; 21] = [
        '\'', ',', '-', '.', '/', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ';', '=', '[', '\\', ']', '`',
    ];
    const PLAIN_SYMBOLS: [char; 6] = ['[', ']', '\\', '\'', '=', '`'];
    const ALL_CTRL_SYMBOLS: [char; 21] = [
        ',', '.', ';', '\'', '[', ']', '\\', '/', '`', '-', '=', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9',
    ];
    const SHIFT_PUNCT_0: [(char, char); 13] = [
        (',', '，'), ('.', '。'), ('/', '？'), ('1', '！'), (';', '：'),
        ('[', '『'), (']', '』'), ('9', '（'), ('0', '）'), ('`', '～'),
        ('\\', '｜'), ('\'', '“'), ('=', '＋'),
    ];
    const PLAIN_PUNCT_0: [(char, char); 6] = [('[', '「'), (']', '」'), ('\\', '、'), ('\'', '‘'), ('=', '＝'), ('`', '·')];
    const SHIFT_PUNCT_1: [(char, char); 8] = [('\'', '；'), ('2', '＠'), ('3', '＃'), ('4', '＄'), ('5', '％'), ('6', '︿'), ('7', '＆'), ('8', '＊')];
    const PLAIN_PUNCT_1: [(char, char); 2] = [('\'', '、'), ('\\', '＼')];

    let pair = |layout: Layout, punct_layout: u32, hp_mask: u32| -> (Engine, Engine) {
        let mut s0 = Engine::with_lexicon(lex(30), layout);
        s0.set_candidate_vertical(true).unwrap();
        s0.set_key_scheme(0).unwrap();
        s0.set_punct_layout(punct_layout).unwrap();
        s0.set_half_punct(hp_mask).unwrap();

        let mut def = Engine::with_lexicon(lex(30), layout);
        def.set_candidate_vertical(true).unwrap();
        def.set_punct_layout(punct_layout).unwrap();
        def.set_half_punct(hp_mask).unwrap();
        (s0, def)
    };
    let send_both = |s0: &mut Engine, def: &mut Engine, key: Key| -> Output {
        let o0 = k(s0, key);
        let od = k(def, key);
        assert!(o0 == od, "scheme 0 output differs from default for ch={:?} mod={}", key.ch, key.modifiers);
        o0
    };

    // 1. All 21 Shift+<symbol> keys across PunctLayout {0, 1} and S0..S3.
    for punct_layout in [0u32, 1] {
        for ch in ALL_SHIFT_SYMBOLS {
            let expected = if punct_layout == 1 {
                SHIFT_PUNCT_1.iter().find(|&&(c, _)| c == ch).map(|&(_, p)| p)
                    .or_else(|| SHIFT_PUNCT_0.iter().find(|&&(c, _)| c == ch).map(|&(_, p)| p))
            } else {
                SHIFT_PUNCT_0.iter().find(|&&(c, _)| c == ch).map(|&(_, p)| p)
            };
            let key = sh(ch);

            // S0
            let (mut s0, mut def) = pair(Layout::Standard, punct_layout, 0);
            let o = send_both(&mut s0, &mut def, key);
            if let Some(mark) = expected {
                assert!(o.handled && o.commit.is_empty() && o.preedit == mark.to_string(), "pl={punct_layout} S0 Shift+{ch}");
            } else {
                assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty(), "pl={punct_layout} S0 Shift+{ch} passthrough");
            }

            // S1 (pending 's' = ㄋ)
            let (mut s0, mut def) = pair(Layout::Standard, punct_layout, 0);
            let before = run_pair(&mut s0, &mut def, &t("s"));
            let o = send_both(&mut s0, &mut def, key);
            if let Some(mark) = expected {
                assert!(o.handled && o.commit.is_empty() && o.preedit == mark.to_string(), "pl={punct_layout} S1 Shift+{ch}");
            } else {
                assert!(o == before && o.handled && o.preedit == "ㄋ", "pl={punct_layout} S1 Shift+{ch} ignored");
            }

            // S2 (composition)
            let (mut s0, mut def) = pair(Layout::Standard, punct_layout, 0);
            let base = run_pair(&mut s0, &mut def, &t("su3")).preedit;
            let o = send_both(&mut s0, &mut def, key);
            if let Some(mark) = expected {
                assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{mark}"), "pl={punct_layout} S2 Shift+{ch}");
            } else {
                assert!(!o.handled && o.commit == base && o.preedit.is_empty(), "pl={punct_layout} S2 Shift+{ch} rule 21");
            }

            // S3 (candidate window open)
            let (mut s0, mut def) = pair(Layout::Standard, punct_layout, 0);
            let mut keys = t("su3");
            keys.push(kn(KeyKind::Down));
            let w = run_pair(&mut s0, &mut def, &keys);
            let o = send_both(&mut s0, &mut def, key);
            assert!(o.selected.is_none());
            if let Some(mark) = expected {
                assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{}{mark}", w.preedit), "pl={punct_layout} S3 Shift+{ch}");
            } else {
                assert!(!o.handled && o.commit == w.preedit && o.preedit.is_empty(), "pl={punct_layout} S3 Shift+{ch} rule 8+21");
            }
        }
    }

    // 2. All 6 plain symbol keys across Standard (PunctLayout {0, 1}) and ETen (`'`=ㄘ, `=`=ㄦ) in S0..S3.
    for punct_layout in [0u32, 1] {
        for ch in PLAIN_SYMBOLS {
            let expected = if punct_layout == 1 {
                PLAIN_PUNCT_1.iter().find(|&&(c, _)| c == ch).map(|&(_, p)| p)
                    .or_else(|| PLAIN_PUNCT_0.iter().find(|&&(c, _)| c == ch).map(|&(_, p)| p))
            } else {
                PLAIN_PUNCT_0.iter().find(|&&(c, _)| c == ch).map(|&(_, p)| p)
            }.unwrap();
            let key = Key::ch(ch, 0);

            for (state, seq) in [("S0", vec![]), ("S1", t("s")), ("S2", t("su3")), ("S3", [t("su3"), vec![kn(KeyKind::Down)]].concat())] {
                let (mut s0, mut def) = pair(Layout::Standard, punct_layout, 0);
                let prefix = if seq.is_empty() { String::new() } else { run_pair(&mut s0, &mut def, &seq).preedit };
                let o = send_both(&mut s0, &mut def, key);
                let want = if state == "S0" || state == "S1" { expected.to_string() } else { format!("{prefix}{expected}") };
                assert!(o.handled && o.commit.is_empty() && o.selected.is_none() && o.preedit == want, "Std pl={punct_layout} {state} plain {ch}");
            }
        }
    }
    for ch in PLAIN_SYMBOLS {
        let (mut s0, mut def) = pair(Layout::Eten, 0, HALF_PUNCT_ALL_MASK);
        let o = send_both(&mut s0, &mut def, Key::ch(ch, 0));
        if ch == '\'' {
            assert!(o.handled && o.preedit == "ㄘ", "ETen scheme 0 plain ' stays ㄘ");
        } else if ch == '=' {
            assert!(o.handled && o.preedit == "ㄦ", "ETen scheme 0 plain = stays ㄦ");
        } else {
            assert!(o.handled && o.preedit == ch.to_string(), "ETen scheme 0 half_punct plain {ch}");
        }
    }

    // 3. All 21 Ctrl+<symbol> keys in scheme 0 across S0..S3 (`Ctrl+\` inserts 、; all other 20 pass through).
    for ch in ALL_CTRL_SYMBOLS {
        let key = ctl(ch);
        let is_bs = ch == '\\';

        let (mut s0, mut def) = pair(Layout::Standard, 0, 0);
        let o = send_both(&mut s0, &mut def, key);
        assert!(o.handled == is_bs && o.commit.is_empty() && o.preedit == if is_bs { "、" } else { "" }, "S0 Ctrl+{ch}");

        let (mut s0, mut def) = pair(Layout::Standard, 0, 0);
        let before = run_pair(&mut s0, &mut def, &t("s"));
        let o = send_both(&mut s0, &mut def, key);
        if is_bs {
            assert!(o.handled && o.preedit == "、", "S1 Ctrl+\\");
        } else {
            assert!(!o.handled && o == Output { handled: false, ..before }, "S1 Ctrl+{ch}");
        }

        let (mut s0, mut def) = pair(Layout::Standard, 0, 0);
        let before = run_pair(&mut s0, &mut def, &t("su3"));
        let o = send_both(&mut s0, &mut def, key);
        if is_bs {
            assert!(o.handled && o.preedit == format!("{}、", before.preedit), "S2 Ctrl+\\");
        } else {
            assert!(!o.handled && o == Output { handled: false, ..before }, "S2 Ctrl+{ch}");
        }

        let (mut s0, mut def) = pair(Layout::Standard, 0, 0);
        let mut keys = t("su3");
        keys.push(kn(KeyKind::Down));
        let w = run_pair(&mut s0, &mut def, &keys);
        let o = send_both(&mut s0, &mut def, key);
        if is_bs {
            assert!(o.handled && o.selected.is_none() && o.preedit == format!("{}、", w.preedit), "S3 Ctrl+\\");
        } else {
            assert!(!o.handled && o == Output { handled: false, ..w }, "S3 Ctrl+{ch}");
        }
    }

    // 4. All 10 DEFAULT_PUNCT candidate tables, custom table (`……`/`⋯⋯`/`——`), and HalfPunctMask expansion in scheme 0.
    let default_cases: &[(Key, &[&str])] = &[
        (sh(','), &["，", "〈", "《", "︿", "︽"]),
        (sh('.'), &["。", "．", "〉", "》", "﹀", "︾"]),
        (sh(';'), &["：", "；"]),
        (Key::ch('[', 0), &["「", "『", "《", "〔", "｛", "〈", "【", "〖"]),
        (Key::ch(']', 0), &["」", "』", "》", "〕", "｝", "〉", "】", "〗"]),
        (Key::ch('\\', 0), &["、", "＼", "／"]),
        (ctl('\\'), &["、", "＼", "／"]),
        (sh('['), &["『", "「", "《", "〔", "｛", "〈", "【", "〖"]),
        (sh(']'), &["』", "」", "》", "〕", "｝", "〉", "】", "〗"]),
        (Key::ch('\'', 0), &["‘", "’"]),
        (sh('\''), &["“", "”"]),
    ];
    for &(key, want) in default_cases {
        for (open_name, open_key) in [("Down", KeyKind::Down), ("Space", KeyKind::Space)] {
            let (mut s0, mut def) = pair(Layout::Standard, 0, 0);
            send_both(&mut s0, &mut def, key);
            let d = send_both(&mut s0, &mut def, kn(open_key));
            assert_eq!(d.candidates, *want, "DEFAULT_PUNCT mismatch for ch={:?} mod={} via {open_name}", key.ch, key.modifiers);
        }
    }

    let custom = "。\t．\t……\t⋯⋯\n、\t——\n～\t——\n，\t、\t《\n";
    for (key, want, pick_digit, picked) in [
        (sh('.'), &["。", "．", "……", "⋯⋯"][..], '3', "……"),
        (ctl('\\'), &["、", "——"][..], '2', "——"),
        (sh('`'), &["～", "——"][..], '2', "——"),
        (sh(','), &["，", "、", "《"][..], '3', "《"),
    ] {
        let (mut s0, mut def) = pair(Layout::Standard, 0, 0);
        assert!(s0.set_punctuation(custom) && def.set_punctuation(custom));
        send_both(&mut s0, &mut def, key);
        let d = send_both(&mut s0, &mut def, kn(KeyKind::Down));
        assert_eq!(d.candidates, want);
        let p = send_both(&mut s0, &mut def, Key::ch(pick_digit, 0));
        assert_eq!(p.preedit, picked);
        assert_eq!(send_both(&mut s0, &mut def, kn(KeyKind::Enter)).commit, picked);
    }

    for (key, want, want_total) in [
        (sh(','), &["<", "，", "＜", "〈", "《", "︿", "︽"][..], 7u32),
        (Key::ch('[', 0), &["[", "「", "［", "『", "《", "〔", "｛", "〈", "【"][..], 10u32),
        (sh('`'), &["~", "～"][..], 2u32),
    ] {
        let (mut s0, mut def) = pair(Layout::Standard, 0, HALF_PUNCT_ALL_MASK);
        send_both(&mut s0, &mut def, key);
        let d = send_both(&mut s0, &mut def, kn(KeyKind::Down));
        assert_eq!(d.candidates, want);
        assert_eq!(d.total, want_total);
    }

    fn run_pair(s0: &mut Engine, def: &mut Engine, keys: &[Key]) -> Output {
        let mut out = None;
        for &key in keys {
            let o0 = k(s0, key);
            let od = k(def, key);
            assert!(o0 == od, "scheme 0 output differs from default for ch={:?} mod={}", key.ch, key.modifiers);
            out = Some(o0);
        }
        out.unwrap()
    }
}

#[test]
fn rule_1m_passes_through_during_run_drun_and_ascii() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut app = Engine::new(&root.join("data/lexicon"), Layout::Standard).unwrap();
    app.load_lm(&root.join("data/lm/bigram.sjlm")).unwrap();
    app.set_key_scheme(1).unwrap();
    app.set_english(true).unwrap();

    for key in [',', '.', ';', '\'', '[', ']'] {
        // 1. Open English run (`Shift+a` -> `run` non-empty).
        app.reset(ResetMode::Discard);
        let run_out = k(&mut app, sh('a'));
        assert_eq!(run_out.preedit, "A");
        let o = k(&mut app, ctl(key));
        assert!(!o.handled && o.commit.is_empty() && o.preedit == "A", "run active: Ctrl+{key} passes through");

        // 2. Open digit run (`1` + `0` -> `drun` active with `"10"`).
        app.reset(ResetMode::Discard);
        k(&mut app, Key::ch('1', 0));
        let drun_out = k(&mut app, Key::ch('0', 0));
        assert_eq!(drun_out.preedit, "10");
        let o = k(&mut app, ctl(key));
        assert!(!o.handled && o.commit.is_empty() && o.preedit == "10", "drun active: Ctrl+{key} passes through");

        // 3. ASCII state (`set_ascii(true)`).
        app.reset(ResetMode::Discard);
        app.set_ascii(true).unwrap();
        let o = k(&mut app, ctl(key));
        assert!(!o.handled && o.commit.is_empty() && o.preedit.is_empty(), "ascii active: Ctrl+{key} passes through");
        app.set_ascii(false).unwrap();
    }
}

// ---------- S3 ----------

#[test]
fn digits_pick_the_nth_row_in_both_schemes() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let all = list_of(&lex(30));
        open_win(&mut e);
        let o = k(&mut e, Key::ch('2', 0));
        assert!(o.selected.is_none() && o.preedit == all[1], "scheme {scheme}");
    }
}

#[test]
fn k12_backspace_in_a_window() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let w = open_win(&mut e);
        let o = kk(&mut e, KeyKind::Backspace);
        if scheme == 0 {
            assert!(o.selected.is_none() && o.preedit == w.preedit, "rule 7: the window closes");
        } else {
            assert!(o == w, "K12: eaten, the window stays");
        }
    }
}

#[test]
fn k13_up_in_a_window() {
    for scheme in SCHEMES {
        // At the very first row.
        let mut e = eng(30, Some(scheme));
        let w = open_win(&mut e);
        let o = kk(&mut e, KeyKind::Up);
        if scheme == 0 {
            assert!(o == w, "4w: nothing");
        } else {
            assert!(o.first == 27 && o.selected == Some(2) && at(&o) == 29 && o.candidates.len() == 3, "K13: the last row of the last page");
        }
        // Across a page boundary.
        let mut e = eng(30, Some(scheme));
        open_win(&mut e);
        kk(&mut e, KeyKind::PageDown);
        let o = kk(&mut e, KeyKind::Up);
        if scheme == 0 {
            assert!(at(&o) == 8 && o.first == 8, "4w scrolls by one row");
        } else {
            assert!(at(&o) == 8 && o.first == 0 && o.selected == Some(8), "K13: the previous page");
        }
    }
}

#[test]
fn k14_space_and_page_down_in_a_window() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        open_win(&mut e);
        presses(&mut e, 3, KeyKind::Down);
        let o = kk(&mut e, KeyKind::PageDown);
        assert!(o.first == 9 && at(&o) == 9, "scheme {scheme}: Page Down ends on the first row of the next page");
    }
    let mut e = eng(30, Some(0));
    open_win(&mut e);
    assert!(at(&kk(&mut e, KeyKind::Space)) == 1, "5v: Space is Down");
    // Scheme 1: Space and Page Down turn the page, the position inside it is not kept, and after the last page comes the first.
    for key in [KeyKind::Space, KeyKind::PageDown] {
        let mut e = eng(30, Some(1));
        open_win(&mut e);
        presses(&mut e, 3, KeyKind::Down);
        let o = kk(&mut e, key);
        assert!(o.first == 9 && o.selected == Some(0), "K14");
        presses(&mut e, 2, KeyKind::PageDown);
        let o = kk(&mut e, key);
        assert!(o.first == 0 && o.selected == Some(0), "K14: after the last page (27) the first");
    }
}

#[test]
fn k15_page_up_in_a_window() {
    let mut e = eng(30, Some(0));
    let w = open_win(&mut e);
    assert!(kk(&mut e, KeyKind::PageUp) == w, "5p: nothing at the first page");
    let mut e = eng(30, Some(1));
    open_win(&mut e);
    let o = kk(&mut e, KeyKind::PageUp);
    assert!(o.first == 27 && o.selected == Some(0), "K15: from the first page to the last, its first row");
    let o = kk(&mut e, KeyKind::PageUp);
    assert!(o.first == 18 && o.selected == Some(0));
    kk(&mut e, KeyKind::PageDown);
    let o = kk(&mut e, KeyKind::PageUp);
    assert!(o.first == 18 && o.selected == Some(0), "the previous page, its first row");
}

#[test]
fn k16_down_in_a_window() {
    for scheme in SCHEMES {
        // Across a page boundary.
        let mut e = eng(30, Some(scheme));
        open_win(&mut e);
        presses(&mut e, 8, KeyKind::Down);
        let o = kk(&mut e, KeyKind::Down);
        if scheme == 0 {
            assert!(at(&o) == 9 && o.first == 1, "4v scrolls by one row");
        } else {
            assert!(at(&o) == 9 && o.first == 9 && o.selected == Some(0), "K16: the next page");
        }
        // At the very last row.
        let mut e = eng(30, Some(scheme));
        open_win(&mut e);
        let last = presses(&mut e, 29, KeyKind::Down);
        assert!(at(&last) == 29);
        let o = kk(&mut e, KeyKind::Down);
        if scheme == 0 {
            assert!(o == last, "4v: nothing");
        } else {
            assert!(o.first == 0 && o.selected == Some(0), "K16: back to the first row");
        }
    }
}

#[test]
fn k17_k21_tab_right_left_home_delete_in_a_window() {
    for scheme in SCHEMES {
        // Tab, Shift+Tab: rule 8 closes the window and rule 21 sends the composition.
        for key in [kn(KeyKind::Tab), with_mod(KeyKind::Tab, MOD_SHIFT)] {
            let mut e = eng(30, Some(scheme));
            let w = open_win(&mut e);
            let o = k(&mut e, key);
            if scheme == 0 {
                assert!(!o.handled && !o.commit.is_empty() && o.selected.is_none());
            } else {
                assert!(o == w, "K17: eaten, the window stays");
            }
        }
        // Right and Left move by one in scheme 0, nothing in scheme 1.
        let mut e = eng(30, Some(scheme));
        let w = open_win(&mut e);
        let o = kk(&mut e, KeyKind::Right);
        if scheme == 0 {
            assert!(at(&o) == 1);
            assert!(at(&kk(&mut e, KeyKind::Left)) == 0);
        } else {
            assert!(o == w, "K17: →");
            let down = kk(&mut e, KeyKind::Down);
            assert!(kk(&mut e, KeyKind::Left) == down, "K21: ←");
        }
        for kind in [KeyKind::Home, KeyKind::Delete] {
            let mut e = eng(30, Some(scheme));
            let w = open_win(&mut e);
            let o = kk(&mut e, kind);
            if scheme == 0 {
                assert!(o.selected.is_none() && o.vertical == 0, "rule 8: the window closes");
            } else {
                assert!(o == w, "K21");
            }
        }
    }
}

#[test]
fn k22_end_in_a_window() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        open_win(&mut e);
        let o = kk(&mut e, KeyKind::End);
        if scheme == 0 {
            assert!(o.selected.is_none(), "rule 8: the window closes");
        } else {
            assert!(o.first == 27 && o.selected == Some(2) && at(&o) == 29, "K22: the last row");
        }
    }
}

#[test]
fn k23_shift_enter_in_a_window() {
    for scheme in SCHEMES {
        let mut e = eng(30, Some(scheme));
        let all = list_of(&lex(30));
        let w = open_win(&mut e);
        kk(&mut e, KeyKind::Down);
        let o = k(&mut e, with_mod(KeyKind::Enter, MOD_SHIFT));
        assert!(o.handled && o.commit.is_empty() && o.selected.is_none());
        if scheme == 0 {
            assert!(o.preedit == all[1], "rule 6: the highlighted row is chosen");
        } else {
            assert!(o.preedit == w.preedit, "K23: the window closes, nothing is chosen, the composition stays");
        }
    }
}

#[test]
fn k24_zhuyin_keys_and_shift_letter_in_a_window() {
    for scheme in SCHEMES {
        for key in [Key::ch('a', 0), Key::ch(';', 0), Key::ch('0', 0), Key::ch('-', 0), Key::ch(',', 0), Key::ch('.', 0), sh('a'), sh('z')] {
            let mut e = eng(30, Some(scheme));
            let w = open_win(&mut e);
            let o = k(&mut e, key);
            if scheme == 0 {
                assert!(o.selected.is_none(), "rule 8: the window closes");
            } else {
                assert!(o == w, "K24: eaten, the window stays");
            }
        }
    }
}

#[test]
fn k24a_shift_comma_and_period_in_a_window() {
    for scheme in SCHEMES {
        for (key, full) in [(',', '，'), ('.', '。')] {
            let mut e = eng(30, Some(scheme));
            let w = open_win(&mut e);
            let o = k(&mut e, sh(key));
            if scheme == 0 {
                assert!(o.selected.is_none() && o.preedit == format!("{}{full}", w.preedit), "rule 2");
            } else {
                assert!(o == w, "K24a: eaten, the window stays, the composition is unchanged");
            }
        }
    }
}

// ---------- the whole-page model ----------

#[test]
fn scheme_1_windows_always_start_on_a_page_boundary() {
    let pool: Vec<Key> = vec![
        kn(KeyKind::Down), kn(KeyKind::Up), kn(KeyKind::Space), kn(KeyKind::PageDown), kn(KeyKind::PageUp), kn(KeyKind::End), kn(KeyKind::Home),
        kn(KeyKind::Left), kn(KeyKind::Right), kn(KeyKind::Tab), kn(KeyKind::Backspace), kn(KeyKind::Delete), kn(KeyKind::Esc), kn(KeyKind::Enter),
        with_mod(KeyKind::Enter, MOD_SHIFT), Key::ch('a', 0), Key::ch('3', 0), Key::ch('9', 0), sh('a'), sh(','),
    ];
    for n in [1, 8, 9, 10, 18, 19, 30, 100] {
        let mut e = eng(n, Some(1));
        let mut seed = 12345u32 + n as u32;
        let mut last = e.reset(ResetMode::Discard);
        let mut windows = 0;
        for _ in 0..3000 {
            if last.vertical != 1 {
                e.reset(ResetMode::Discard);
                typ(&mut e, "su3");
                last = kk(&mut e, KeyKind::Down);
                assert!(last.vertical == 1, "n = {n}: the window opens");
                windows += 1;
            }
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let key = pool[(seed >> 16) as usize % pool.len()];
            let o = k(&mut e, key);
            if o.vertical == 1 {
                let (first, total) = (o.first as usize, o.total as usize);
                assert!(first % 9 == 0 && total == list_of(&lex(n)).len(), "n = {n}: first {first}");
                assert!(o.candidates.len() == (total - first).min(9) && o.selected.is_some_and(|s| s < o.candidates.len()), "n = {n}: a whole page with a selection");
            }
            last = o;
        }
        assert!(windows > 5, "the walk reopened windows");
    }
}

// ---------- 31 units (scheme 1) and 128 units (scheme 0) ----------

/// `su3` then `key` until the 32nd unit under scheme 1: up to 31 units stay in composition, and from the 32nd the leading unit commits (`unit` is the character each press adds).
fn fills_31_ms(key: Key, unit: char) {
    let mut e = eng(30, Some(1));
    let base = base_of(&mut e);
    for i in 0..30 {
        let o = k(&mut e, key);
        assert!(o.handled && o.commit.is_empty() && o.preedit.chars().count() == i + 2, "press {i}");
    }
    // 32nd unit commits leading `base` (1 unit), leaving 31 units in composition.
    let o = k(&mut e, key);
    assert!(o.handled && o.commit == base && o.preedit.chars().count() == MS_MAX_SYLLABLES, "32nd unit commits base");
    assert!(o.preedit.chars().all(|c| c == unit));
    // 33rd and 34th units commit one leading `unit` each, keeping 31 units in composition.
    for _ in 0..2 {
        let o = k(&mut e, key);
        assert!(o.handled && o.commit == unit.to_string() && o.preedit.chars().count() == MS_MAX_SYLLABLES);
    }
}

#[test]
fn the_rows_that_insert_units_commit_leading_at_32_in_scheme_1_and_128_in_scheme_0() {
    fills_31_ms(kn(KeyKind::Space), ' '); // K5
    fills_31_ms(sh('a'), 'A'); // K7
    fills_31_ms(sh(','), '<'); // K10
    fills_31_ms(Key::ch('3', 0), 'ˇ'); // K25
    fills_31_ms(ctl(','), '，'); // K11

    // Scheme 0 keeps MAX_SYLLABLES = 128 and commits everything at the 128th unit.
    let mut e = eng(30, Some(0));
    let base = base_of(&mut e);
    for i in 0..126 {
        let o = k(&mut e, sh(','));
        assert!(o.handled && o.commit.is_empty(), "scheme 0 press {i}");
    }
    let o = k(&mut e, sh(','));
    assert!(o.handled && o.preedit.is_empty() && o.cursor_utf16 == 0, "scheme 0 commits all 128");
    assert!(o.commit.starts_with(&base) && o.commit.chars().count() == MAX_SYLLABLES && o.commit.ends_with('，'));
}

/// Build a self-contained bigram `Lm` in memory (words[2..] in UTF-8 byte order).
fn tiny_lm(words: &[&str], uni: &[u64], ctxs: &[(u32, u64, &[(u32, u32)])]) -> Arc<core::lm::Lm> {
    let mut b = b"SJLM0001".to_vec();
    b.extend((words.len() as u32).to_le_bytes());
    b.extend(uni.iter().sum::<u64>().max(1).to_le_bytes());
    b.extend(4u64.to_le_bytes());
    b.extend(0.75f64.to_le_bytes());
    for w in words {
        b.extend((w.len() as u16).to_le_bytes());
        b.extend(w.as_bytes());
    }
    uni.iter().for_each(|u| b.extend(u.to_le_bytes()));
    b.extend((ctxs.len() as u32).to_le_bytes());
    ctxs.iter().for_each(|c| b.extend(c.0.to_le_bytes()));
    ctxs.iter().for_each(|c| b.extend(c.1.to_le_bytes()));
    let mut at = 0u32;
    b.extend(0u32.to_le_bytes());
    for c in ctxs {
        at += c.2.len() as u32;
        b.extend(at.to_le_bytes());
    }
    b.extend(at.to_le_bytes());
    ctxs.iter().flat_map(|c| c.2).for_each(|e| b.extend(e.0.to_le_bytes()));
    ctxs.iter().flat_map(|c| c.2).for_each(|e| b.extend(e.1.to_le_bytes()));
    Arc::new(core::lm::Lm::parse(&b).unwrap())
}

#[test]
fn rule1_ms_31_cap_leading_segment_with_and_without_lm_cursor_and_learning() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lex_dir = root.join("data/lexicon");
    let real_lex = load_lexicon(&lex_dir).unwrap();
    // Self-contained LM: ids <s>(0) </s>(1) 你(2) 你好(3) 好(4) 妳(5) 我(6)
    let words = ["<s>", "</s>", "你", "你好", "好", "妳", "我"];
    let lm = tiny_lm(
        &words,
        &[0, 0, 1, 1000, 1, 1, 100],
        &[(0, 1001, &[(2, 1), (3, 1000)]), (3, 100, &[(6, 100)]), (6, 100, &[(6, 100)])],
    );
    let capped = Arc::new(core::lm::CappedLexicon::new(real_lex.clone(), "", &lm, None).unwrap());

    // 1. LM: leading multi-syllable word ("你好") commits whole segment on 32nd unit, keeps <= 31 in composition.
    let lm_lex = Arc::new(
        Lexicon::parse("ㄋㄧˇ-ㄏㄠˇ 你好 -1.0\nㄋㄧˇ 你 -5.0\nㄏㄠˇ 好 -5.0\nㄨㄛˇ 我 -1.0\n").unwrap(),
    );
    let lm_capped = Arc::new(core::lm::CappedLexicon::new(lm_lex.clone(), "", &lm, None).unwrap());
    let mut e = Engine::with_lexicon(lm_lex, Layout::Standard);
    e.set_lm(lm.clone(), lm_capped);
    e.set_key_scheme(1).unwrap();
    e.set_learning(true);
    let pre2 = typ(&mut e, "su3cl3"); // 你好 (2-syllable word)
    assert_eq!(pre2.preedit, "你好");
    assert_eq!(e.path_starts(), vec![0]);
    let mut tail_o = None;
    for i in 2..MS_MAX_SYLLABLES {
        let o = typ(&mut e, "ji3"); // 我 (1 unit each)
        assert!(o.commit.is_empty(), "unit {} stays in composition", i + 1);
        tail_o = Some(o);
    }
    assert_eq!(tail_o.unwrap().preedit.chars().count(), MS_MAX_SYLLABLES);
    // 32nd unit commits leading segment "你好" (2 chars), leaving 30 units in composition.
    let o32 = typ(&mut e, "ji3");
    assert_eq!(o32.commit, "你好");
    assert_eq!(o32.preedit.chars().count(), 30);
    // 33rd unit stays in composition (31 units <= 31).
    let o33 = typ(&mut e, "ji3");
    assert!(o33.commit.is_empty());
    assert_eq!(o33.preedit.chars().count(), 31);
    // 34th unit triggers next leading segment commit, keeping <= 31 units.
    let o34 = typ(&mut e, "ji3");
    assert!(!o34.commit.is_empty());
    assert!(o34.preedit.chars().count() <= MS_MAX_SYLLABLES);

    // 2. Unigram (no LM) multi-syllable leading segment + mid-composition cursor + fixed spans + mixed tokens.
    let uni_lex = "ㄋㄧˇ-ㄏㄠˇ 你好 -1.0\nㄋㄧˇ 你 -5.0\nㄏㄠˇ 好 -5.0\nㄨㄛˇ 我 -1.0\n";
    let lx = Arc::new(Lexicon::parse(uni_lex).unwrap());
    let mut e = Engine::with_lexicon(lx, Layout::Standard);
    e.set_key_scheme(1).unwrap();
    typ(&mut e, "su3cl3"); // 你好 (unigram_spans[0] = (0, 2))
    for _ in 2..MS_MAX_SYLLABLES {
        typ(&mut e, "ji3");
    }
    // Move cursor into middle (Left 5 times, cursor = 26) and insert a fixed half-width space at cursor.
    presses(&mut e, 5, KeyKind::Left);
    let mid = k(&mut e, kn(KeyKind::Space)); // 32nd unit inserted mid-composition!
    assert_eq!(mid.commit, "你好");
    assert_eq!(mid.preedit.chars().count(), 30);
    assert!(mid.preedit.contains(' '));
    // Cursor shifted cleanly (26 + 1 - 2 = 25): typing another syllable inserts at shifted cursor.
    let next = typ(&mut e, "ji3");
    assert!(next.commit.is_empty());
    assert_eq!(next.preedit.chars().count(), 31);
    let end = kk(&mut e, KeyKind::Enter);
    assert_eq!(end.commit.chars().count(), 31);

    // 3. Prediction row pick (`apply_pred_at`) pushing past 31 units loops leading-segment commits until <= 31 remain.
    let mut e = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
    e.set_lm(lm.clone(), capped.clone());
    e.set_key_scheme(1).unwrap();
    e.set_prediction(true).unwrap();
    for _ in 0..MS_MAX_SYLLABLES {
        typ(&mut e, "ji3");
    }
    let pend = typ(&mut e, "s");
    assert!(!pend.candidates.is_empty(), "prediction row available at 31 units + pending");
    kk(&mut e, KeyKind::Tab);
    let picked = kk(&mut e, KeyKind::Enter);
    assert!(!picked.commit.is_empty(), "prediction pick past 31 commits leading segment");
    assert!(picked.preedit.chars().count() <= MS_MAX_SYLLABLES);

    // 4. Learning on leading-segment commit: only the committed prefix is taught (not remaining composition picks), and left context updates.
    let mut e = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
    e.set_lm(lm.clone(), capped.clone());
    e.set_key_scheme(1).unwrap();
    e.set_prediction(false).unwrap();
    e.set_learning(true);
    e.set_left_context("我們");
    typ(&mut e, "su3"); // 你
    kk(&mut e, KeyKind::Down);
    let pick0 = k(&mut e, Key::ch('2', 0)); // 妳
    let picked_word = pick0.preedit.clone();
    assert_eq!(picked_word.chars().count(), 1);
    assert_ne!(picked_word, "你");
    // Type 30 more units (re-picking index 10 to a non-default candidate), then 32nd commits leading `picked_word` and teaches it under "我們".
    for i in 1..MS_MAX_SYLLABLES {
        typ(&mut e, "ji3");
        if i == 10 {
            kk(&mut e, KeyKind::Down);
            k(&mut e, Key::ch('2', 0));
        }
    }
    let o32 = typ(&mut e, "ji3");
    assert_eq!(o32.commit, picked_word);
    assert_eq!(o32.preedit.chars().count(), MS_MAX_SYLLABLES);
    // Drop remaining 31 units with Esc: index 10's re-pick must NOT have been learned.
    kk(&mut e, KeyKind::Esc);
    e.set_left_context("我們");
    assert_eq!(typ(&mut e, "su3").preedit, picked_word, "committed leading prefix was learned");
}

#[test]
fn rule1_ms_leading_commit_learning_and_scheme0_128() {
    // Re-pick at position 0 and at position 10; commit leading segment on 32nd unit.
    let mut e = eng(30, Some(1));
    e.set_learning(true);
    let cands = list_of(&lex(30));
    // At index 0: pick 2nd homophone.
    typ(&mut e, "su3");
    kk(&mut e, KeyKind::Down);
    let o0 = k(&mut e, Key::ch('2', 0));
    assert_eq!(o0.preedit, cands[1]);
    // Fill to index 30 (31 units total), re-picking index 10 to 3rd homophone.
    for i in 1..MS_MAX_SYLLABLES {
        typ(&mut e, "su3");
        if i == 10 {
            kk(&mut e, KeyKind::Down);
            k(&mut e, Key::ch('3', 0));
        }
    }
    // 32nd unit commits index 0 (the re-picked 2nd homophone), keeping 31 units with index 9 (was 10) still re-picked!
    let o32 = typ(&mut e, "su3");
    assert_eq!(o32.commit, cands[1]);
    assert_eq!(o32.preedit.chars().count(), MS_MAX_SYLLABLES);
    assert_eq!(o32.preedit.chars().nth(9).unwrap().to_string(), cands[2]);
    // Esc drops remaining 31 units without committing them.
    let esc = kk(&mut e, KeyKind::Esc);
    assert!(esc.preedit.is_empty() && esc.commit.is_empty());

    // Scheme 0 holds 127 units and commits all 128 on the 128th unit.
    let mut m = eng(30, Some(0));
    for i in 0..127 {
        let o = typ(&mut m, "su3");
        assert!(o.commit.is_empty(), "scheme 0 holds unit {}", i + 1);
    }
    let m128 = typ(&mut m, "su3");
    assert_eq!(m128.commit.chars().count(), MAX_SYLLABLES);
    assert!(m128.preedit.is_empty());
}

// ---------- Rule 2: S1 tone key on incomplete/missing syllable ----------

#[test]
fn rule2_ms_s1_tone_key_highlights_whole_segment_without_converting() {
    for (tone_key, mark) in [('3', 'ˇ'), ('4', 'ˋ'), ('6', 'ˊ'), ('7', '˙')] {
        // Scheme 1: bare ㄋ + tone > 0 displays ㄋ + tone mark, whole-segment active_span.
        let mut e = eng(30, Some(1));
        typ(&mut e, "s");
        let o = k(&mut e, Key::ch(tone_key, 0));
        assert!(o.handled && o.commit.is_empty());
        assert_eq!(o.preedit, format!("ㄋ{mark}"));
        assert_eq!(o.cursor_utf16, 2);
        assert_eq!((o.active_span_utf16_start, o.active_span_utf16_len), (0, 2));

        // Scheme 0: unchanged (ignores tone on bare ㄋ).
        let mut mac = eng(30, Some(0));
        let before = typ(&mut mac, "s");
        let mo = k(&mut mac, Key::ch(tone_key, 0));
        assert!(mo == before);
        assert_eq!(mo.preedit, "ㄋ");
    }

    // Preceded by completed syllable ("你ㄋˇ"): active_span covers the entire preedit segment (0, 3).
    let mut e = eng(30, Some(1));
    let base = base_of(&mut e);
    typ(&mut e, "s");
    let o = k(&mut e, Key::ch('3', 0));
    assert_eq!(o.preedit, format!("{base}ㄋˇ"));
    assert_eq!(o.cursor_utf16, 3);
    assert_eq!((o.active_span_utf16_start, o.active_span_utf16_len), (0, 3));

    // Space on ㄋˇ does nothing; Enter & Shift+Enter do nothing.
    let sp = kk(&mut e, KeyKind::Space);
    assert_eq!(sp.preedit, format!("{base}ㄋˇ"));
    let ent = kk(&mut e, KeyKind::Enter);
    assert!(ent.handled && ent.commit.is_empty() && ent.preedit == format!("{base}ㄋˇ"));
    let sent = k(&mut e, with_mod(KeyKind::Enter, MOD_SHIFT));
    assert!(sent.handled && sent.commit.is_empty() && sent.preedit == format!("{base}ㄋˇ"));

    // Tone key replaces pending tone (ㄋˇ -> ㄋˋ).
    let o4 = k(&mut e, Key::ch('4', 0));
    assert_eq!(o4.preedit, format!("{base}ㄋˋ"));
    assert_eq!((o4.active_span_utf16_start, o4.active_span_utf16_len), (0, 3));

    // Backspace strips tone first (leaving ㄋ), then removes ㄋ.
    let b1 = kk(&mut e, KeyKind::Backspace);
    assert_eq!(b1.preedit, format!("{base}ㄋ"));
    assert_eq!((b1.active_span_utf16_start, b1.active_span_utf16_len), (1, 1));
    let b2 = kk(&mut e, KeyKind::Backspace);
    assert_eq!(b2.preedit, base);

    // Zhuyin key clears pend_tone and continues syllable (ㄋˇ + ㄧ -> ㄋㄧ, then 3 -> 你).
    typ(&mut e, "s3");
    let zy = k(&mut e, Key::ch('u', 0));
    assert_eq!(zy.preedit, format!("{base}ㄋㄧ"));
    assert_eq!((zy.active_span_utf16_start, zy.active_span_utf16_len), (1, 2));
    let done = k(&mut e, Key::ch('3', 0));
    assert_eq!(done.preedit, format!("{base}{base}"));

    // Esc clears both pend and pend_tone.
    let mut e = eng(30, Some(1));
    typ(&mut e, "s3");
    let esc = kk(&mut e, KeyKind::Esc);
    assert!(esc.preedit.is_empty() && esc.commit.is_empty());

    // Valid syllable (ㄋㄧ + 3 -> 你) still completes normally; Space on bare ㄋ still does nothing.
    let mut e = eng(30, Some(1));
    let bare = typ(&mut e, "s");
    assert!(kk(&mut e, KeyKind::Space) == bare);
    assert_eq!(typ(&mut e, "u3").preedit, base);

    // Shift+letter drops pend + pend_tone.
    let mut e = eng(30, Some(1));
    typ(&mut e, "s3");
    let sa = k(&mut e, sh('a'));
    assert!(sa.handled && sa.commit == "A" && sa.preedit.is_empty());

    // Switching key_scheme 1 -> 0 clears pend_tone so it never lingers.
    let mut e = eng(30, Some(1));
    assert_eq!(typ(&mut e, "s3").preedit, "ㄋˇ");
    let sw = e.set_key_scheme(0).unwrap().unwrap();
    assert_eq!(sw.preedit, "ㄋ");
    assert_eq!((sw.active_span_utf16_start, sw.active_span_utf16_len), (0, 1));
}

// ---------- Rule 3: S1 Shift+letter with mixed-English ON ----------

#[test]
fn rule3_ms_s1_shift_letter_with_english_on_drops_s1_including_digit_layer() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lex_dir = root.join("data/lexicon");
    let real_lex = load_lexicon(&lex_dir).unwrap();
    // Self-contained LM: ids <s>(0) </s>(1) 不(2) 你(3) 我(4) 的(5)
    // "不" (ㄅㄨˋ) and "的" (ㄉㄜ˙) have high probability so `1` (ㄅ) and `2` (ㄉ) start with m=0 (Zhuyin S1, not digits).
    let words = ["<s>", "</s>", "不", "你", "我", "的"];
    let lm = tiny_lm(
        &words,
        &[0, 0, 1000, 10, 10, 1000],
        &[(0, 2020, &[(2, 1000), (3, 10), (4, 10), (5, 1000)]), (3, 2000, &[(2, 1000), (5, 1000)])],
    );
    let capped = Arc::new(core::lm::CappedLexicon::new(real_lex.clone(), "", &lm, None).unwrap());
    let dtable = Arc::new(
        core::digits::DigitTable::parse(&std::fs::read_to_string(lex_dir.join("digits.tsv")).unwrap()).unwrap(),
    );

    let make = |scheme: u32| {
        let mut e = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        e.set_lm(lm.clone(), capped.clone());
        e.set_digit_table(Some(dtable.clone()));
        e.set_english(true).unwrap();
        e.set_key_scheme(scheme).unwrap();
        e
    };

    // 1. Standard S1 (ㄋ) + Shift+A with english=true:
    // Scheme 1 drops ㄋ and commits "A", never opening an English run.
    let mut e = make(1);
    assert_eq!(typ(&mut e, "s").preedit, "ㄋ");
    let o = k(&mut e, sh('a'));
    assert!(o.handled && o.commit == "A" && o.preedit.is_empty() && o.english_run_utf16_len == 0);
    // Scheme 0 opens an English run "sA".
    let mut mac = make(0);
    typ(&mut mac, "s");
    let mo = k(&mut mac, sh('a'));
    assert!(mo.handled && mo.commit.is_empty() && mo.preedit == "sA" && mo.english_run_utf16_len == 2);

    // 2. Standard S1 after a unit (你ㄋ) + Shift+A with english=true:
    // Scheme 1 drops ㄋ and inserts 'A' -> "你A".
    let mut e = make(1);
    let base = typ(&mut e, "su3").preedit;
    typ(&mut e, "s");
    let o = k(&mut e, sh('a'));
    assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}A") && o.english_run_utf16_len == 0);

    // 3. Digit-key S1 (`1` = ㄅ, `2` = ㄉ with drun.emitted.is_empty() && drun.m == 0) + Shift+A:
    // Scheme 1 drops pending drun/Zhuyin and commits "A" (when syls empty) or gives "你A" (when syls non-empty).
    for (digit_key, zh_char) in [('1', "ㄅ"), ('2', "ㄉ")] {
        let mut e = make(1);
        let s1 = k(&mut e, Key::ch(digit_key, 0));
        assert_eq!(s1.preedit, zh_char);
        let o = k(&mut e, sh('a'));
        assert!(o.handled && o.commit == "A" && o.preedit.is_empty() && o.english_run_utf16_len == 0, "digit {digit_key} empty syls");

        let mut e = make(1);
        let base = typ(&mut e, "su3").preedit;
        let s1 = k(&mut e, Key::ch(digit_key, 0));
        assert_eq!(s1.preedit, format!("{base}{zh_char}"));
        let o = k(&mut e, sh('a'));
        assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}A") && o.english_run_utf16_len == 0, "digit {digit_key} non-empty syls");
    }

    // 4. Multi-char buffered digits (`123`) + Shift+A keeps digit-run boundary normal ("123A").
    let mut e = make(1);
    assert_eq!(typ(&mut e, "123").preedit, "123");
    let o = k(&mut e, sh('a'));
    assert!(o.handled && o.commit.is_empty() && o.preedit == "123A" && o.english_run_utf16_len == 0);

    // 5. S0 + Shift+A with english=true STILL opens an English run under scheme 1.
    let mut e = make(1);
    let o = k(&mut e, sh('a'));
    assert!(o.handled && o.commit.is_empty() && o.preedit == "A" && o.english_run_utf16_len == 1);

    // 6. Digit-key S1 (`1` = ㄅ, `2` = ㄉ) + Ctrl+, / Ctrl+. and Shift+, / Shift+. (empty and non-empty syls),
    //    vs multi-char buffered digits (`123`) + Ctrl+, / Ctrl+. (still passes through via Rule 1).
    for (digit_key, zh_char) in [('1', "ㄅ"), ('2', "ㄉ")] {
        for (punct_ch, full) in [(',', '，'), ('.', '。')] {
            let mut e = make(1);
            assert_eq!(k(&mut e, Key::ch(digit_key, 0)).preedit, zh_char);
            let o = k(&mut e, ctl(punct_ch));
            assert!(o.handled && o.commit.is_empty() && o.preedit == full.to_string(), "digit {digit_key} empty + Ctrl+{punct_ch}");

            let mut e = make(1);
            let base = typ(&mut e, "su3").preedit;
            assert_eq!(k(&mut e, Key::ch(digit_key, 0)).preedit, format!("{base}{zh_char}"));
            let o = k(&mut e, ctl(punct_ch));
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{full}"), "digit {digit_key} non-empty + Ctrl+{punct_ch}");
        }
        for (key, half) in [(sh(','), '<'), (sh('.'), '>'), (Key::ch('[', 0), '['), (sh('/'), '?')] {
            let mut e = make(1);
            assert_eq!(k(&mut e, Key::ch(digit_key, 0)).preedit, zh_char);
            let o = k(&mut e, key);
            assert!(o.handled && o.commit == half.to_string() && o.preedit.is_empty(), "digit {digit_key} empty + rule 2m {half}");

            let mut e = make(1);
            let base = typ(&mut e, "su3").preedit;
            assert_eq!(k(&mut e, Key::ch(digit_key, 0)).preedit, format!("{base}{zh_char}"));
            let o = k(&mut e, key);
            assert!(o.handled && o.commit.is_empty() && o.preedit == format!("{base}{half}"), "digit {digit_key} non-empty + rule 2m {half}");
        }
    }
    for punct_ch in [',', '.'] {
        let mut e = make(1);
        assert_eq!(typ(&mut e, "123").preedit, "123");
        let o = k(&mut e, ctl(punct_ch));
        assert!(!o.handled && o.commit.is_empty() && o.preedit == "123", "123 + Ctrl+{punct_ch} passes through");
    }
}

#[test]
fn mac_scheme0_item_h_invariance_unchanged() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lex_dir = root.join("data/lexicon");
    let real_lex = load_lexicon(&lex_dir).unwrap();
    let words = ["<s>", "</s>", "不", "你", "你好", "好", "我", "的"];
    let lm = tiny_lm(
        &words,
        &[0, 0, 1000, 10, 1000, 1, 100, 1000],
        &[(0, 2020, &[(2, 1000), (3, 10), (4, 1000), (6, 100), (7, 1000)]), (4, 100, &[(6, 100)]), (6, 100, &[(6, 100)])],
    );
    let capped = Arc::new(core::lm::CappedLexicon::new(real_lex.clone(), "", &lm, None).unwrap());
    let dtable = Arc::new(
        core::digits::DigitTable::parse(&std::fs::read_to_string(lex_dir.join("digits.tsv")).unwrap()).unwrap(),
    );

    let send_both = |s0: &mut Engine, def: &mut Engine, key: Key, label: &str| -> Output {
        let o0 = k(s0, key);
        let od = k(def, key);
        assert!(o0 == od, "{label}: scheme 0 output differs from default for ch={:?} mod={}", key.ch, key.modifiers);
        o0
    };
    let run_both = |s0: &mut Engine, def: &mut Engine, keys: &[Key], label: &str| -> Output {
        let mut last = None;
        for &key in keys {
            last = Some(send_both(s0, def, key, label));
        }
        last.unwrap()
    };

    // 1. 31-unit vs 128-unit composition cap: KeyScheme=0 does NOT auto-commit at 32nd unit and commits all 128 at 128th.
    let pair_cap = || -> (Engine, Engine) {
        let mut s0 = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        s0.set_lm(lm.clone(), capped.clone());
        s0.set_key_scheme(0).unwrap();
        let mut def = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        def.set_lm(lm.clone(), capped.clone());
        (s0, def)
    };
    let (mut s0, mut def) = pair_cap();
    run_both(&mut s0, &mut def, &t("su3cl3"), "cap128 lead");
    for i in 2..MAX_SYLLABLES - 1 {
        let o = run_both(&mut s0, &mut def, &t("ji3"), "cap128 mid");
        assert!(o.commit.is_empty(), "KeyScheme=0 must not auto-commit at unit {}", i + 1);
        if i == 31 {
            assert_eq!(o.preedit.chars().count(), 32, "32nd syllable stays in composition under KeyScheme=0");
        }
    }
    let o128 = run_both(&mut s0, &mut def, &t("ji3"), "cap128 final");
    assert_eq!(o128.commit.chars().count(), MAX_SYLLABLES);
    assert!(o128.preedit.is_empty());

    // 2. S1 missing-syllable tone 3/4/6/7: KeyScheme=0 matches default engine field-by-field (no unconverted highlight).
    for tone_key in ['3', '4', '6', '7'] {
        for prefix in ["", "su3"] {
            let mut s0 = eng(30, Some(0));
            let mut def = eng(30, None);
            if !prefix.is_empty() {
                run_both(&mut s0, &mut def, &t(prefix), "s1 tone prefix");
            }
            let before = run_both(&mut s0, &mut def, &t("s"), "s1 tone bare");
            let after = send_both(&mut s0, &mut def, Key::ch(tone_key, 0), "s1 tone ignored");
            assert!(after == before, "KeyScheme=0 ignores tone {tone_key} on missing S1");
            assert!(after.preedit.ends_with('ㄋ'));
            let enter = send_both(&mut s0, &mut def, kn(KeyKind::Enter), "s1 tone enter");
            assert!(!enter.commit.is_empty() && enter.preedit.is_empty());
        }
    }
    // Also with Tone3Sandhi=0 (`ji6` = ㄨㄛˊ) and with mixed-English ON (`s` + `3/4/6/7`).
    for (tone3, seq) in [(false, "ji6"), (true, "s3")] {
        let mut s0 = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        s0.set_lm(lm.clone(), capped.clone());
        s0.set_tone3(tone3).unwrap();
        s0.set_english(true).unwrap();
        s0.set_key_scheme(0).unwrap();
        let mut def = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        def.set_lm(lm.clone(), capped.clone());
        def.set_tone3(tone3).unwrap();
        def.set_english(true).unwrap();
        run_both(&mut s0, &mut def, &t(seq), "s1 tone sandhi/english");
        send_both(&mut s0, &mut def, kn(KeyKind::Backspace), "s1 tone bs");
        send_both(&mut s0, &mut def, kn(KeyKind::Esc), "s1 tone esc");
    }

    // 3. S1 Shift+letter with mixed-English ON (standard S1 and digit-layer S1): opens English run identically to default.
    let pair_en = || -> (Engine, Engine) {
        let mut s0 = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        s0.set_lm(lm.clone(), capped.clone());
        s0.set_digit_table(Some(dtable.clone()));
        s0.set_english(true).unwrap();
        s0.set_key_scheme(0).unwrap();
        let mut def = Engine::with_lexicon(real_lex.clone(), Layout::Standard);
        def.set_lm(lm.clone(), capped.clone());
        def.set_digit_table(Some(dtable.clone()));
        def.set_english(true).unwrap();
        (s0, def)
    };
    for prefix in ["", "su3"] {
        for s1_key in ["s", "1", "2"] {
            let (mut s0, mut def) = pair_en();
            if !prefix.is_empty() {
                run_both(&mut s0, &mut def, &t(prefix), "s1 shift+letter prefix");
            }
            run_both(&mut s0, &mut def, &t(s1_key), "s1 shift+letter s1");
            let opened = send_both(&mut s0, &mut def, sh('a'), "s1 shift+letter open run");
            assert!(opened.commit.is_empty() && opened.english_run_utf16_len > 0, "KeyScheme=0 opens English run");
            send_both(&mut s0, &mut def, kn(KeyKind::Enter), "s1 shift+letter enter");
        }
    }
}

// ---------- scheme 0 is what it was ----------

/// One entry per row: the keys of the K tests above. Used to check that setting scheme 0 equals the default (both are the new code; it cannot see a regression of scheme 0 itself: that is
/// the explicit scheme 0 assertion of each K test and the unchanged suites of the other test files).
fn control_rows() -> Vec<(&'static str, Vec<Key>)> {
    let enter = kn(KeyKind::Enter);
    let senter = with_mod(KeyKind::Enter, MOD_SHIFT);
    let c = |parts: &[Vec<Key>]| parts.concat();
    let su3 = t("su3");
    let win = c(&[t("su3"), vec![kn(KeyKind::Down)]]);
    vec![
        ("K1", c(&[t("s"), vec![enter]])),
        ("K2", c(&[t("s"), vec![senter]])),
        ("K3", c(&[t("s"), vec![sh('a')]])),
        ("K3a", c(&[su3.clone(), t("s"), vec![sh('a')]])),
        ("K4", c(&[t("s"), t(" ")])),
        ("K5", c(&[su3.clone(), t(" "), t("ji3"), vec![kn(KeyKind::Down), enter, enter]])),
        ("K6", c(&[su3.clone(), vec![kn(KeyKind::Tab)]])),
        ("K6s", c(&[su3.clone(), vec![with_mod(KeyKind::Tab, MOD_SHIFT)]])),
        ("K7", c(&[su3.clone(), vec![sh('a')]])),
        ("K8", vec![sh(','), sh('.')]),
        ("K9", c(&[t("s"), vec![sh(',')]])),
        ("K9a", c(&[su3.clone(), t("s"), vec![sh('.')]])),
        ("K10", c(&[su3.clone(), vec![sh(','), sh('.')]])),
        ("K11 S0", vec![ctl(','), ctl('.')]),
        ("K11 S1", c(&[t("s"), vec![ctl(',')]])),
        ("K11 S2", c(&[su3.clone(), vec![ctl('.')]])),
        ("K11 S3", c(&[win.clone(), vec![ctl(',')]])),
        ("K12", c(&[win.clone(), vec![kn(KeyKind::Backspace)]])),
        ("K13", c(&[win.clone(), vec![kn(KeyKind::Up), kn(KeyKind::PageDown), kn(KeyKind::Up)]])),
        ("K14", c(&[win.clone(), vec![kn(KeyKind::Down), kn(KeyKind::PageDown), kn(KeyKind::Space), kn(KeyKind::PageDown), kn(KeyKind::PageDown), kn(KeyKind::Space)]])),
        ("K15", c(&[win.clone(), vec![kn(KeyKind::PageUp), kn(KeyKind::PageDown), kn(KeyKind::PageUp)]])),
        ("K16", c(&[win.clone(), vec![kn(KeyKind::Down); 31]])),
        ("K17 Tab", c(&[win.clone(), vec![kn(KeyKind::Tab)]])),
        ("K17 Right", c(&[win.clone(), vec![kn(KeyKind::Right), kn(KeyKind::Right)]])),
        ("K18", c(&[su3.clone(), vec![kn(KeyKind::Up), kn(KeyKind::Up)]])),
        ("K19", c(&[su3.clone(), vec![senter]])),
        ("K21 Left", c(&[win.clone(), vec![kn(KeyKind::Down), kn(KeyKind::Left)]])),
        ("K21 Home", c(&[win.clone(), vec![kn(KeyKind::Home)]])),
        ("K21 Delete", c(&[win.clone(), vec![kn(KeyKind::Delete)]])),
        ("K22", c(&[win.clone(), vec![kn(KeyKind::End)]])),
        ("K23", c(&[win.clone(), vec![kn(KeyKind::Down), senter]])),
        ("K24", c(&[win.clone(), t("a;0-,."), vec![sh('a')]])),
        ("K24a", c(&[win.clone(), vec![sh(','), sh('.')]])),
        ("K25", c(&[su3.clone(), t("3467")])),
    ]
}

#[test]
fn setting_scheme_0_equals_the_default_field_by_field() {
    for (name, keys) in control_rows() {
        let mut a = eng(30, Some(0));
        let mut b = eng(30, None);
        for (i, &key) in keys.iter().enumerate() {
            assert!(k(&mut a, key) == k(&mut b, key), "{name}: output {i} differs");
        }
    }
}

#[test]
fn every_control_row_runs_to_the_end_in_scheme_1() {
    // The same keys never fail in scheme 1 (an error from `key` would unwrap-panic).
    for (_, keys) in control_rows() {
        let mut e = eng(30, Some(1));
        run(&mut e, &keys);
    }
}

// ---------- WIN-FIX-E: key_scheme == 1 cursor-anchored Down window & post-pick cursor ----------

fn lex_win_fix_e() -> Arc<Lexicon> {
    Arc::new(
        Lexicon::parse(
            "ㄊㄚ 他 -0.5\nㄊㄚ 她 -1.0\nㄊㄚ 它 -1.5\n\
             ㄏㄣˇ 很 -0.5\nㄏㄣˇ 狠 -1.0\nㄏㄣˇ 哏 -1.5\n\
             ㄒㄧˇ 喜 -0.5\nㄒㄧˇ 洗 -1.0\nㄒㄧˇ 徙 -1.5\n\
             ㄏㄨㄢ 歡 -0.5\nㄏㄨㄢ 獾 -1.0\nㄏㄨㄢ 驩 -1.5\n\
             ㄊㄚ-ㄏㄣˇ 他很 -0.2\nㄊㄚ-ㄏㄣˇ 她很 -0.4\n\
             ㄒㄧˇ-ㄏㄨㄢ 喜歡 -0.1\n\
             ㄏㄣˇ-ㄒㄧˇ-ㄏㄨㄢ 很喜歡 -0.05\n",
        )
        .unwrap(),
    )
}

fn eng_win_fix_e(scheme: u32) -> Engine {
    let mut e = Engine::with_lexicon(lex_win_fix_e(), Layout::Standard);
    e.set_candidate_vertical(true).unwrap();
    e.set_key_scheme(scheme).unwrap();
    e
}

#[test]
fn ms_down_sentence_start_middle_end_and_post_pick_cursor() {
    let sentence = "w8 cp3vu3cj0 "; // ㄊㄚ ㄏㄣˇ ㄒㄧˇ ㄏㄨㄢ

    // 1. 句首：Home + Down 與 ←×4 + Down 結果完全一致，列 [0..l) 多字詞與單字、目前顯示項置首、active_span 起點為 0、選 l=2 後游標移至 2。
    let mut a = eng_win_fix_e(1);
    assert_eq!(typ(&mut a, sentence).preedit, "他很喜歡");
    kk(&mut a, KeyKind::Home);
    let o_home = kk(&mut a, KeyKind::Down);

    let mut b = eng_win_fix_e(1);
    typ(&mut b, sentence);
    presses(&mut b, 4, KeyKind::Left);
    let o_left4 = kk(&mut b, KeyKind::Down);

    assert!(o_home == o_left4, "Home + Down and Left*4 + Down must match");
    assert_eq!(o_home.candidates, vec!["他很", "她很", "他", "她", "它"]);
    assert_eq!(o_home.selected, Some(0));
    assert_eq!((o_home.active_span_utf16_start, o_home.active_span_utf16_len), (0, 2));
    // 移動選取至單字「他」(l=1) 時 active_span 長度跟著縮成 1、起點仍為 0。
    let o_single = presses(&mut a, 2, KeyKind::Down);
    assert_eq!(o_single.candidates[o_single.selected.unwrap()], "他");
    assert_eq!((o_single.active_span_utf16_start, o_single.active_span_utf16_len), (0, 1));
    // 回到第 2 項「她很」(l=2) 並選字：游標移至 0 + 2 = 2，再按 Down 改以「喜」(idx 2) 為起點。
    kk(&mut a, KeyKind::Up);
    let picked = kk(&mut a, KeyKind::Enter);
    assert_eq!(picked.preedit, "她很喜歡");
    assert_eq!(picked.cursor_utf16, 2);
    let next_win = kk(&mut a, KeyKind::Down);
    assert_eq!(next_win.candidates, vec!["喜歡", "喜", "洗", "徙"]);
    assert_eq!(next_win.selected, Some(0));
    assert_eq!((next_win.active_span_utf16_start, next_win.active_span_utf16_len), (2, 2));

    // 2. 句中：←×2 + Down 與 ←×3 → + Down 一致，列 [2..2+l)；選單字 l=1 後游標移至 2 + 1 = 3。
    let mut m1 = eng_win_fix_e(1);
    typ(&mut m1, sentence);
    presses(&mut m1, 2, KeyKind::Left);
    let om1 = kk(&mut m1, KeyKind::Down);

    let mut m2 = eng_win_fix_e(1);
    typ(&mut m2, sentence);
    presses(&mut m2, 3, KeyKind::Left);
    kk(&mut m2, KeyKind::Right);
    let om2 = kk(&mut m2, KeyKind::Down);

    assert!(om1 == om2, "Left*2 + Down and Left*3 Right + Down must match");
    assert_eq!(om1.candidates, vec!["喜歡", "喜", "洗", "徙"]);
    assert_eq!(om1.selected, Some(0));
    assert_eq!((om1.active_span_utf16_start, om1.active_span_utf16_len), (2, 2));
    let om_single = kk(&mut m1, KeyKind::Down);
    assert_eq!(om_single.candidates[om_single.selected.unwrap()], "喜");
    assert_eq!((om_single.active_span_utf16_start, om_single.active_span_utf16_len), (2, 1));
    let after_pick_mid = k(&mut m1, Key::ch('3', 0)); // 選「洗」(l=1)
    assert_eq!(after_pick_mid.preedit, "他很洗歡");
    assert_eq!(after_pick_mid.cursor_utf16, 3);
    let next_mid = kk(&mut m1, KeyKind::Down);
    assert_eq!(next_mid.candidates, vec!["歡", "獾", "驩"]);
    assert_eq!((next_mid.active_span_utf16_start, next_mid.active_span_utf16_len), (3, 1));

    // 句中 cursor = 3 (← + Down)：對齊 idx 3「歡」。
    let mut m3 = eng_win_fix_e(1);
    typ(&mut m3, sentence);
    kk(&mut m3, KeyKind::Left);
    let om3 = kk(&mut m3, KeyKind::Down);
    assert_eq!(om3.candidates, vec!["歡", "獾", "驩"]);
    assert_eq!((om3.active_span_utf16_start, om3.active_span_utf16_len), (3, 1));

    // 3. 句尾：直接按 Down 僅列最後一字 [3..4)，不包含「喜歡」／「很喜歡」；選「獾」後游標仍留 4，再按 Down「獾」排第 1。
    let mut end_eng = eng_win_fix_e(1);
    typ(&mut end_eng, sentence);
    let o_end = kk(&mut end_eng, KeyKind::Down);
    assert_eq!(o_end.candidates, vec!["歡", "獾", "驩"]);
    assert_eq!(o_end.selected, Some(0));
    assert_eq!((o_end.active_span_utf16_start, o_end.active_span_utf16_len), (3, 1));
    let picked_end = k(&mut end_eng, Key::ch('2', 0)); // 「獾」
    assert_eq!(picked_end.preedit, "他很喜獾");
    assert_eq!(picked_end.cursor_utf16, 4);
    let o_end2 = kk(&mut end_eng, KeyKind::Down);
    assert_eq!(o_end2.candidates, vec!["獾", "歡", "驩"]);
    assert_eq!(o_end2.selected, Some(0));
    assert_eq!((o_end2.active_span_utf16_start, o_end2.active_span_utf16_len), (3, 1));

    // 標點邊界：句首往右不跨越標點（他很，喜歡 -> Home + Down 只列「他很／她很／他／她／它」）。
    let mut p = eng_win_fix_e(1);
    typ(&mut p, "w8 cp3");
    k(&mut p, ctl(','));
    typ(&mut p, "vu3cj0 ");
    kk(&mut p, KeyKind::Home);
    let op = kk(&mut p, KeyKind::Down);
    assert_eq!(op.candidates, vec!["他很", "她很", "他", "她", "它"]);
    assert_eq!((op.active_span_utf16_start, op.active_span_utf16_len), (0, 2));
}

#[test]
fn ms_down_does_not_prepend_prediction_rows() {
    // 即使開啟 prediction 且在句尾產生左向預測列，key_scheme == 1 按 Down 仍不混入預測列項目，只列最後一字。
    let lex = Arc::new(
        Lexicon::parse(
            "ㄊㄚ 他 -0.5\nㄏㄣˇ 很 -0.5\nㄒㄧˇ 喜 -0.5\nㄏㄨㄢ 歡 -0.5\nㄏㄨㄢ 獾 -1.0\n\
             ㄏㄣˇ-ㄒㄧˇ-ㄏㄨㄢ 很喜歡 -0.1\n",
        )
        .unwrap(),
    );
    let lm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("data/lm/bigram.sjlm");
    let lm = Arc::new(core::lm::Lm::load(&lm_path).unwrap());
    let capped = Arc::new(core::lm::CappedLexicon::new(lex.clone(), "", &lm, None).unwrap());
    let mut e = Engine::with_lexicon(lex, Layout::Standard);
    e.set_lm(lm, capped);
    e.set_candidate_vertical(true).unwrap();
    e.set_prediction(true).unwrap();
    e.set_key_scheme(1).unwrap();
    let typed = typ(&mut e, "w8 cp3vu3cj0 ");
    assert!(!typed.candidates.is_empty(), "premise: passive prediction row present while typing");
    let o = kk(&mut e, KeyKind::Down);
    assert_eq!(o.candidates, vec!["歡", "獾"]);
    assert_eq!(o.selected, Some(0));
    assert_eq!((o.active_span_utf16_start, o.active_span_utf16_len), (3, 1));
}

#[test]
fn ms_mixed_word_cmd_backspace_leaves_window_and_learning_untouched() {
    let lex = Arc::new(Lexicon::parse("ㄨㄛˇ 我 -0.5\nㄓˊ 值 -0.5\nㄓˊ 直 -1.0\n").unwrap());
    let mut e = Engine::with_lexicon(lex, Layout::Standard);
    e.set_candidate_vertical(true).unwrap();
    e.set_key_scheme(1).unwrap();
    e.set_english(true).unwrap();
    e.set_learning(true);
    assert!(e.set_mixed_words("cp\tㄓˊ\tCP值\t100\n"));

    // 先對「ㄓˊ」教一筆「直」（在兩字「我我」後，符合單字學習的兩字語境），確認後面在 c.mixed 項目上按 Cmd+Backspace 絕不會誤刪學習紀錄或破壞 c.list。
    assert_eq!(typ(&mut e, "ji3ji356").preedit, "我我值");
    kk(&mut e, KeyKind::Down);
    assert_eq!(k(&mut e, Key::ch('2', 0)).preedit, "我我直");
    assert_eq!(kk(&mut e, KeyKind::Enter).commit, "我我直");
    let learned_before = e.learner().records().to_vec();
    assert!(!learned_before.is_empty(), "premise: learning recorded");

    // 打 CP值 -> Down 開窗 -> Up 移到索引 0 的 c.mixed（「CP值」）-> Cmd+Backspace。
    assert_eq!(run(&mut e, &[sh('c'), sh('p'), Key::new(KeyKind::Space), Key::ch('5', 0), Key::ch('6', 0)]).preedit, "CP值");
    let o = kk(&mut e, KeyKind::Down);
    assert_eq!(o.candidates[0], "CP值");
    assert_eq!(o.selected, Some(1));
    assert_eq!((o.active_span_utf16_start, o.active_span_utf16_len), (2, 1));
    let on_mixed = kk(&mut e, KeyKind::Up);
    assert_eq!(on_mixed.selected, Some(0));
    assert_eq!((on_mixed.active_span_utf16_start, on_mixed.active_span_utf16_len), (0, 3));

    let after_forget = k(&mut e, with_mod(KeyKind::Backspace, MOD_COMMAND));
    assert!(after_forget == on_mixed, "Cmd+Backspace on c.mixed leaves window and active_span untouched");
    assert!(e.learner().records() == learned_before.as_slice(), "learning records untouched");
    // 確認 c.mixed 仍完整有效：Enter 選中後仍是單一混合詞「CP值」。
    let chosen = kk(&mut e, KeyKind::Enter);
    assert_eq!(chosen.preedit, "CP值");
    assert_eq!(chosen.selected, None);
}
