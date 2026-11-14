//! Fuzzy input tolerance tables (docs/spec/decoder.md §6.2), built once with the lexicon.
//! The same definitions as `reference/proto/fuzzy_ref.py` (`Tolerance`, `compose`, `NEIGHBOURS`) so the two agree.
//!
//! * fuzzy sound: four pairs, one bit each (`FUZZY_PAIRS` order); a syllable's alternatives under a set of enabled pairs are the
//!   other lexicon syllables that read the same once every enabled pair is merged (tone marks are kept).
//! * adjacent key: the reverse of a typing slip. Replacing one symbol key of a lexicon syllable by a left/right neighbour in the
//!   same keyboard row (symbol keys of the standard layout only) and re-composing the keys through the composer's columns
//!   (docs/spec/keys-and-composition.md §3.1: a key fills its own column, a second key of the same column replaces) shows some reading; the table maps
//!   that shown reading to the lexicon syllables it may have come from.
//! * one symbol (bit 5, docs/spec/decoder.md §6.2): replace one symbol of a lexicon syllable by any other symbol of the same column
//!   (initial, medial or final; tone kept, no column added or dropped); a result that is no lexicon syllable maps to the syllables it may have come from.

use crate::engine::Layout;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Bits of the fuzzy flags (`shanjie_engine_set_fuzzy`, `--fuzzy`): 0-3 the sound pairs, 4 adjacent-key slips, 5 one-symbol slips.
pub const FUZZY_PAIRS: [(char, char); 4] = [('ㄣ', 'ㄥ'), ('ㄓ', 'ㄗ'), ('ㄔ', 'ㄘ'), ('ㄕ', 'ㄙ')];
pub const FUZZY_SOUND: u32 = 0b1111;
pub const FUZZY_ADJACENT: u32 = 1 << 4;
pub const FUZZY_ONE_SYM: u32 = 1 << 5;
pub const FUZZY_ALL: u32 = FUZZY_SOUND | FUZZY_ADJACENT | FUZZY_ONE_SYM;
/// Score taken off a word read through one tolerant syllable (log10, as the demotion deltas). The sound pairs' value is 2.5, the
/// cell docs/spec/decoder.md §6.1 chose with the shipping setting (the research's 1 was chosen with no word pack,
/// no small model and no Kneser-Ney, and let a tolerant common word cover the typed reading); the adjacent-key value is the research's.
pub const DELTA_SOUND: f64 = 2.5;
pub const DELTA_ADJACENT: f64 = 2.0;
/// One-symbol slips: as the sound pairs (a wider net than the adjacent keys, so no cheaper than them).
pub const DELTA_ONE_SYM: f64 = 2.5;
/// Words kept from the one-symbol readings of a one-syllable span (a multi-syllable span keeps `PER_KEY`): an unknown syllable alone has up to 25 readings.
pub const ONE_SYM_SINGLE_TOTAL: usize = 24;

/// Keyboard rows (docs/spec/decoder.md §6.2): a key's neighbours are the keys left and right in its row.
const ROWS: [&str; 4] = ["1234567890-=", "qwertyuiop[]", "asdfghjkl;'", "zxcvbnm,./"];

fn is_symbol(c: char) -> bool {
    Layout::Standard.key_of_symbol(c).is_some()
}

/// Column (0 initial, 1 medial, 2 final) of a Zhuyin symbol.
fn column(sym: char) -> usize {
    let key = Layout::Standard.key_of_symbol(sym).unwrap_or('\0');
    Layout::Standard.symbol_of(key).map_or(2, |x| x.0)
}

/// Symbol -> the symbols on the standard-layout keys left and right of its key (tone keys and non-symbol keys dropped).
fn neighbours() -> HashMap<char, Vec<char>> {
    let sym = |k: char| Layout::Standard.symbol_of(k).map(|x| x.1);
    let mut out = HashMap::new();
    for row in ROWS {
        let keys: Vec<char> = row.chars().collect();
        for (i, &k) in keys.iter().enumerate() {
            let Some(s) = sym(k) else { continue };
            let near: Vec<char> = [i.checked_sub(1), Some(i + 1)].into_iter().flatten().filter_map(|j| keys.get(j).and_then(|&c| sym(c))).collect();
            out.insert(s, near);
        }
    }
    out
}

/// Splits a syllable into its symbols and its tone marks (everything else, in order).
fn split(syl: &str) -> (Vec<char>, String) {
    (syl.chars().filter(|&c| is_symbol(c)).collect(), syl.chars().filter(|&c| !is_symbol(c)).collect())
}

/// The reading the composer shows after these symbol keys, typed in order.
fn compose(keys: &[char]) -> String {
    let mut cols = [None; 3];
    for &c in keys {
        cols[column(c)] = Some(c);
    }
    cols.iter().flatten().collect()
}

/// `syl` with every enabled pair merged to the first symbol of the pair (the second maps to the first).
fn normal(syl: &str, pairs: u32) -> String {
    syl.chars()
        .map(|c| FUZZY_PAIRS.iter().enumerate().find(|&(b, p)| pairs >> b & 1 == 1 && c == p.1).map_or(c, |(_, p)| p.0))
        .collect()
}

/// The tables. Syllables are the lexicon's interned ids.
pub struct Tolerance {
    /// Index = the enabled pairs (1..=15): syllable id -> the other syllables that read the same, sorted by name. Only syllables
    /// with at least one alternative are present.
    sound: Vec<HashMap<u32, Box<[u32]>>>,
    /// Shown reading -> lexicon syllables it may have been typed from, sorted by name.
    adjacent: HashMap<String, Box<[u32]>>,
    /// Unknown syllable -> lexicon syllables one symbol of which, replaced by another of its column, shows it, sorted by name.
    one_sym: HashMap<String, Box<[u32]>>,
}

impl Tolerance {
    /// `single`: the ids of the syllables that have a one-syllable entry; only they are adjacent-key alternatives.
    pub(crate) fn build(names: &[String], single: &HashSet<u32>) -> Tolerance {
        let by_name = |ids: BTreeSet<u32>| -> Box<[u32]> {
            let mut v: Vec<u32> = ids.into_iter().collect();
            v.sort_by(|&a, &b| names[a as usize].cmp(&names[b as usize]));
            v.into_boxed_slice()
        };
        let mut sound = vec![HashMap::new()];
        for pairs in 1..=FUZZY_SOUND {
            let mut groups: HashMap<String, BTreeSet<u32>> = HashMap::new();
            for (id, n) in names.iter().enumerate() {
                groups.entry(normal(n, pairs)).or_default().insert(id as u32);
            }
            let mut table = HashMap::new();
            for group in groups.into_values().filter(|g| g.len() > 1) {
                for &id in &group {
                    let mut others = group.clone();
                    others.remove(&id);
                    table.insert(id, by_name(others));
                }
            }
            sound.push(table);
        }
        let near = neighbours();
        let mut shown: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for (id, n) in names.iter().enumerate().filter(|(id, _)| single.contains(&(*id as u32))) {
            let (keys, tone) = split(n);
            for i in 0..keys.len() {
                for &nb in near.get(&keys[i]).into_iter().flatten() {
                    let mut k = keys.clone();
                    k[i] = nb;
                    let s = compose(&k) + &tone;
                    if s != *n {
                        shown.entry(s).or_default().insert(id as u32);
                    }
                }
            }
        }
        // One symbol replaced by any other of its column. A result the lexicon has is no unknown syllable and gets no entry.
        let all: HashSet<&str> = names.iter().map(String::as_str).collect();
        let symbols: Vec<char> = ROWS.iter().flat_map(|r| r.chars()).filter_map(|k| Layout::Standard.symbol_of(k).map(|x| x.1)).collect();
        let mut one: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for (id, n) in names.iter().enumerate().filter(|(id, _)| single.contains(&(*id as u32))) {
            let (keys, tone) = split(n);
            for i in 0..keys.len() {
                for &alt in symbols.iter().filter(|&&a| a != keys[i] && column(a) == column(keys[i])) {
                    let mut k = keys.clone();
                    k[i] = alt;
                    let s = compose(&k) + &tone;
                    if !all.contains(s.as_str()) {
                        one.entry(s).or_default().insert(id as u32);
                    }
                }
            }
        }
        Tolerance { sound, adjacent: shown.into_iter().map(|(s, ids)| (s, by_name(ids))).collect(), one_sym: one.into_iter().map(|(s, ids)| (s, by_name(ids))).collect() }
    }

    /// Alternatives of syllable `id` with the pairs in `flags` (bits 0-3) enabled.
    pub(crate) fn sound(&self, id: u32, flags: u32) -> &[u32] {
        self.sound.get((flags & FUZZY_SOUND) as usize).and_then(|t| t.get(&id)).map_or(&[], |b| b)
    }

    /// Lexicon syllables a shown reading may have been typed from.
    pub(crate) fn adjacent(&self, shown: &str) -> &[u32] {
        self.adjacent.get(shown).map_or(&[], |b| b)
    }

    /// (entries, SHA-256) of the whole one-symbol table as `unknown<TAB>alt1,alt2,...` lines, the lines sorted by UTF-8 bytes (the alternatives are
    /// already in name order). `digest_one_sym` in reference/proto/test_fuzzy_ref.py computes the same text; both tests assert the same constant.
    #[cfg(test)]
    fn one_sym_digest(&self, names: &[String]) -> (usize, String) {
        let mut lines: Vec<String> = self.one_sym.iter().map(|(k, v)| format!("{k}\t{}\n", v.iter().map(|&i| names[i as usize].as_str()).collect::<Vec<_>>().join(","))).collect();
        lines.sort();
        (lines.len(), crate::eval::sha256_hex(lines.concat().as_bytes()))
    }

    /// Lexicon syllables an unknown reading may have come from by one symbol replaced within its column.
    pub(crate) fn one_sym(&self, shown: &str) -> &[u32] {
        self.one_sym.get(shown).map_or(&[], |b| b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Lexicon;

    /// A lexicon whose syllables are exactly `syls` (one word each).
    fn lex(syls: &[&str]) -> Lexicon {
        let text: String = syls.iter().enumerate().map(|(i, s)| format!("{s} {} -1.0\n", char::from_u32(0x4e00 + i as u32).unwrap())).collect();
        Lexicon::parse(&text).unwrap()
    }

    /// Each pair has its own bit, in the order ㄣ/ㄥ, ㄓ/ㄗ, ㄔ/ㄘ, ㄕ/ㄙ; a syllable's alternatives under a set of bits merge only the
    /// enabled pairs; the tone mark is kept; a syllable without a counterpart in the lexicon has no alternative.
    #[test]
    fn sound_pairs_by_bit() {
        let l = lex(&["ㄇㄣ", "ㄇㄥ", "ㄓ", "ㄗ", "ㄔ", "ㄘ", "ㄕ", "ㄙ", "ㄓㄣˊ", "ㄗㄥˊ", "ㄓㄥˊ", "ㄗㄣˊ", "ㄇㄚ"]);
        for (bit, (a, b)) in [("ㄇㄣ", "ㄇㄥ"), ("ㄓ", "ㄗ"), ("ㄔ", "ㄘ"), ("ㄕ", "ㄙ")].into_iter().enumerate() {
            assert_eq!(l.sound_alts(a, 1 << bit), [b], "bit {bit}: {a}");
            assert_eq!(l.sound_alts(b, 1 << bit), [a], "bit {bit}: {b}");
            for other in (0..4).filter(|&o| o != bit) {
                assert!(l.sound_alts(a, 1 << other).is_empty(), "bit {other} does not touch {a}");
            }
        }
        assert!(l.sound_alts("ㄇㄣ", 0).is_empty(), "all off");
        assert!(l.sound_alts("ㄇㄚ", 0b1111).is_empty(), "no counterpart");
        assert!(l.sound_alts("ㄅㄩ", 0b1111).is_empty(), "not a lexicon syllable");
        // ㄓㄣˊ under ㄣ/ㄥ only: ㄓㄥˊ; under ㄓ/ㄗ only: ㄗㄣˊ; under both: the other three, sorted by name.
        assert_eq!(l.sound_alts("ㄓㄣˊ", 0b01), ["ㄓㄥˊ"]);
        assert_eq!(l.sound_alts("ㄓㄣˊ", 0b10), ["ㄗㄣˊ"]);
        assert_eq!(l.sound_alts("ㄓㄣˊ", 0b11), ["ㄓㄥˊ", "ㄗㄣˊ", "ㄗㄥˊ"]);
        // Bits above the sound pairs are not part of the lookup.
        assert_eq!(l.sound_alts("ㄓㄣˊ", FUZZY_ADJACENT | 0b01), ["ㄓㄥˊ"]);
    }

    /// The research's example: ㄇㄧㄥ with ㄧ (key u) typed as the neighbour ㄛ (key i) shows ㄇㄥ (the final column takes ㄥ over ㄛ),
    /// and as ㄗ (key y) shows ㄗㄥ (the initial column takes ㄗ over ㄇ). The tone stays.
    #[test]
    fn adjacent_follows_the_composer_columns() {
        let l = lex(&["ㄇㄧㄥˊ", "ㄇㄥˊ", "ㄗㄥˊ", "ㄅㄚ", "ㄉㄚ", "ㄊㄚ", "ㄆㄚ", "ㄍㄚ"]);
        assert_eq!(l.adjacent_alts("ㄇㄥˊ"), ["ㄇㄧㄥˊ"]);
        assert_eq!(l.adjacent_alts("ㄗㄥˊ"), ["ㄇㄧㄥˊ"]);
        assert!(l.adjacent_alts("ㄇㄥ").is_empty(), "a different tone is a different reading");
        // Left and right in the row only: ㄅ (1) has ㄉ (2) on its right and nothing on its left; ㄉ's right is the tone key 3,
        // which is no symbol, so ㄉㄚ comes only from ㄅㄚ and ㄅㄚ only from ㄉㄚ.
        assert_eq!(l.adjacent_alts("ㄉㄚ"), ["ㄅㄚ"]);
        assert_eq!(l.adjacent_alts("ㄅㄚ"), ["ㄉㄚ"]);
        // ㄊ (w) is between ㄆ (q) and ㄍ (e): either neighbour shows, and each shown reading maps back to ㄊㄚ.
        assert_eq!(l.adjacent_alts("ㄆㄚ"), ["ㄊㄚ"]);
        assert_eq!(l.adjacent_alts("ㄍㄚ"), ["ㄊㄚ"]);
        // A syllable is never its own alternative, and an unrelated reading has none.
        assert!(l.adjacent_alts("ㄏㄚ").is_empty());
    }

    /// docs/spec/decoder.md §6.2 "one tolerant syllable per word": a span with one unknown syllable replaces only that one (the legal wrong
    /// syllable next to it is read as typed); two unknown syllables have no tolerant reading; a span of known syllables changes
    /// one syllable at a time, and only for the enabled pairs.
    #[test]
    fn tolerant_readings_change_one_syllable_per_word() {
        // ㄔ and ㄋㄣ are here so that the legal ㄗ and ㄇㄣ below do have adjacent readings (ㄔ typed with its neighbour ㄗ; ㄋ with ㄇ).
        let l = lex(&["ㄅㄝ", "ㄗ", "ㄓ", "ㄉㄠˋ", "ㄇㄣ", "ㄇㄥ", "ㄔ", "ㄋㄣ"]);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let name = |r: &[u32]| r.iter().map(|&i| l.syl_names()[i as usize].as_str()).collect::<Vec<_>>().join("-");
        let readings = |v: &[&str], flags: u32| {
            let syls = s(v);
            l.tolerant_readings(&l.ids(&syls), &syls, flags, &[], false).iter().map(|r| name(r)).collect::<Vec<_>>()
        };
        // ㄅㄩ is not a lexicon syllable (ㄅㄝ typed with ㄝ as its neighbour ㄩ); ㄗ beside it is legal and stays, even with every flag on.
        assert_eq!(readings(&["ㄅㄩ", "ㄗ"], FUZZY_ALL), ["ㄅㄝ-ㄗ"]);
        assert_eq!(readings(&["ㄅㄩ", "ㄅㄩ"], FUZZY_ALL), Vec::<String>::new());
        assert_eq!(readings(&["ㄗ", "ㄇㄣ"], 0b11), ["ㄓ-ㄇㄣ", "ㄗ-ㄇㄥ"]);
        assert_eq!(readings(&["ㄗ", "ㄇㄣ"], 0b10), ["ㄓ-ㄇㄣ"]);
        assert_eq!(readings(&["ㄗ", "ㄇㄣ"], 0), Vec::<String>::new());
        assert_eq!(readings(&["ㄗ", "ㄇㄣ"], FUZZY_ADJACENT), Vec::<String>::new(), "bit 4 alone tolerates no known syllable");
    }

    /// docs/spec/decoder.md §6.2 (the same examples as `test_one_sym_replaces_a_symbol_within_its_column` in reference/proto/test_fuzzy_ref.py):
    /// one symbol of a lexicon syllable replaced by any other of its column, the tone kept and no column added or dropped; only a result the lexicon lacks
    /// has an entry; only syllables with a one-syllable entry are alternatives.
    #[test]
    fn one_symbol_replaces_within_the_column() {
        let l = lex(&["ㄒㄧㄚˇ", "ㄒㄧㄤˇ", "ㄒㄧㄝˇ", "ㄒㄧㄠˇ", "ㄒㄧㄡˇ", "ㄒㄧㄢˇ", "ㄒㄧㄣˇ", "ㄒㄧㄥˇ", "ㄅㄧ", "ㄅㄨ", "ㄅㄚ", "ㄉㄚ"]);
        let mut eight = vec!["ㄒㄧㄚˇ", "ㄒㄧㄤˇ", "ㄒㄧㄝˇ", "ㄒㄧㄠˇ", "ㄒㄧㄡˇ", "ㄒㄧㄢˇ", "ㄒㄧㄣˇ", "ㄒㄧㄥˇ"];
        eight.sort();
        assert_eq!(l.one_sym_alts("ㄒㄧㄟˇ"), eight, "eight lexicon syllables, sorted by name");
        assert_eq!(l.one_sym_alts("ㄅㄩ"), ["ㄅㄧ", "ㄅㄨ"], "the medial column only; no final is added");
        assert!(l.one_sym_alts("ㄒㄧㄤˇ").is_empty(), "a syllable the lexicon has gets no entry");
        assert!(l.one_sym_alts("ㄅㄧㄚ").is_empty(), "no column is added");
        assert_eq!(l.one_sym_alts("ㄆㄚ"), ["ㄅㄚ", "ㄉㄚ"], "any other initial, not just a neighbour");
        // A syllable of a pack word only (no one-syllable entry) is no alternative: the decoder reads an unknown syllable alone through the alternatives' entries.
        let packed = Lexicon::parse("ㄅㄚ-ㄅㄚ 爸爸 -1.0\nㄉㄚ 大 -1.0\n").unwrap();
        assert_eq!(packed.one_sym_alts("ㄆㄚ"), ["ㄉㄚ"]);
    }

    /// The flags a decode reads under one table or the other (`Lexicon::tolerant_readings`): without bit 5 (0, 16, any sound bits) only the adjacent table, and
    /// never the one-symbol one; bit 5 alone only the one-symbol one; both bits the adjacent one first and, as the second source, the one-symbol syllables it does not hold.
    #[test]
    fn the_flags_choose_the_table_an_unknown_syllable_is_read_through() {
        // ㄅㄩ: adjacent ㄅㄧㄝ (ㄝ typed as its neighbour ㄩ), one-symbol ㄅㄧ and ㄅㄨ.
        let l = lex(&["ㄅㄧㄝ", "ㄅㄧ", "ㄅㄨ", "ㄅㄚ"]);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let name = |r: &[u32]| r.iter().map(|&i| l.syl_names()[i as usize].as_str()).collect::<Vec<_>>().join("-");
        let syls = s(&["ㄅㄩ"]);
        let read = |flags: u32, extra: bool| l.tolerant_readings(&l.ids(&syls), &syls, flags, &[], extra).iter().map(|r| name(r)).collect::<Vec<_>>();
        for flags in [0, FUZZY_ADJACENT, FUZZY_SOUND] {
            assert_eq!(read(flags, false), ["ㄅㄧㄝ"], "flags {flags}: adjacent only, never one_sym");
            assert!(read(flags, true).is_empty(), "flags {flags}: no second source");
        }
        assert_eq!(read(FUZZY_ONE_SYM, false), ["ㄅㄧ", "ㄅㄨ"], "bit 5 alone: one_sym only");
        assert!(read(FUZZY_ONE_SYM, true).is_empty());
        assert_eq!(read(FUZZY_ONE_SYM | FUZZY_ADJACENT, false), ["ㄅㄧㄝ"], "both: adjacent first");
        assert_eq!(read(FUZZY_ONE_SYM | FUZZY_ADJACENT, true), ["ㄅㄧ", "ㄅㄨ"], "both: then the one-symbol ones the adjacent table does not hold");
    }

    /// With both bits a syllable both tables hold is read once, through the adjacent table; the second source has only the rest. ㄋㄚ is no lexicon
    /// syllable: ㄇㄚ typed with ㄇ as its neighbour ㄋ (adjacent, and one-symbol too), ㄅㄚ by another initial (one-symbol only).
    #[test]
    fn a_syllable_both_tables_hold_is_read_through_the_adjacent_one_only() {
        let l = lex(&["ㄇㄚ", "ㄅㄚ"]);
        let syls = vec!["ㄋㄚ".to_string()];
        let name = |r: Vec<Vec<u32>>| r.iter().map(|r| l.syl_names()[r[0] as usize].clone()).collect::<Vec<_>>();
        let both = FUZZY_ONE_SYM | FUZZY_ADJACENT;
        assert_eq!(name(l.tolerant_readings(&l.ids(&syls), &syls, both, &[], false)), ["ㄇㄚ"]);
        assert_eq!(name(l.tolerant_readings(&l.ids(&syls), &syls, both, &[], true)), ["ㄅㄚ"]);
        assert_eq!(name(l.tolerant_readings(&l.ids(&syls), &syls, FUZZY_ONE_SYM, &[], false)), ["ㄅㄚ", "ㄇㄚ"], "bit 5 alone has both, by name");
    }

    /// docs/spec/decoder.md §6.2: the one-symbol table of the shipped lexicon (base, overlay, sandhi and names rows, no packs), as a whole. The same
    /// constant is asserted by `test_one_sym_table_of_the_shipped_lexicon_matches_the_rust_digest` in reference/proto/test_fuzzy_ref.py, which builds
    /// the table with fuzzy_ref.py: that pair of tests is what keeps the two implementations equal row by row.
    #[test]
    fn one_symbol_table_of_the_shipped_lexicon_has_the_pinned_digest() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let lex = crate::engine::load_lexicon(&root.join("data/lexicon")).unwrap();
        let (n, sha) = lex.tol().one_sym_digest(lex.syl_names());
        assert_eq!((n, sha.as_str()), ONE_SYM_DIGEST);
    }

    const ONE_SYM_DIGEST: (usize, &str) = (3413, "082a805f3e2011d948d2109b4260ec99fca2fe42acd1d8915f40518a4ae119ef");
}
