//! docs/spec/lexicon-binary.md §8: the image checks, one bad case per check and invariant (the content hash recomputed, so each case reaches
//! the check it is about, and the exact error kind asserted), the round trip, random and structure-aware mutations with the whole query surface run
//! on every accepted image, the source and settings refusals, the atomic write, and the shipped data (text against mapped, field by field).

use super::*;
use crate::lm::{CapMask, CappedCore, CappedLexicon, Lm};
use crate::{Lexicon, OverlayLayer, VariantOrder};
use std::sync::Arc;

const BASE: &str = "ㄅㄚ 八 -3\nㄅㄚ 巴 -3.5\nㄅㄚ 吧 -4\nㄇㄚ 媽 -3\nㄇㄚ 馬 -3.2\nㄅㄚ-ㄇㄚ 巴媽 -5\nㄅㄚ-ㄅㄚ 爸爸 -4\nㄆㄚ 怕 -3.3\nㄉㄚ 大 -2.9\nㄉㄚ 打 -3.1\nㄇㄚ˙ 嗎 -3\n";
const OVERLAY: &str = "ㄅㄚ\t叭\t-4.5\tmanual\nㄇㄚ\t八\t-6\twikt\nㄋㄧˇ-ㄏㄠˇ\t你好\t-4\tmanual\nㄋㄧˇ\t你\t-3\t0\nㄏㄠˇ\t好\t-3\t0\nㄗㄚ˙\t咋\t-5\tcolloq\nㄇㄚ\t嘛\t-5\tcolloq\nㄇㄚ\t麼\t-5.5\tcolloq\n";
/// Two rows, the second's reading before the first's: the rows stay in the table's order.
const VARIANTS: &str = "ㄉㄚ\t打\t大\tx\nㄅㄚ\t巴\t八\tx\n";

fn small() -> Lexicon {
    Lexicon::parse_layers(BASE, &[(OVERLAY, OverlayLayer::Overlay)], Some(&VariantOrder::parse(VARIANTS).unwrap())).unwrap()
}

fn image_of(l: &Lexicon) -> Vec<u8> {
    encode(l.core.to_parts(), &l.core.meta)
}

fn rehash(b: &mut [u8]) {
    let h = content_hash(b);
    b[HASH_AT..HASH_AT + 32].copy_from_slice(&h);
}

/// The image of `small()` changed by `f` at the byte level, its hash recomputed.
fn raw_case(f: impl FnOnce(&mut Vec<u8>)) -> Result<(), LexbinError> {
    let mut b = image_of(&small());
    f(&mut b);
    if b.len() >= HASH_AT + 32 {
        rehash(&mut b);
    }
    check_image(&b)
}

/// The tables of `small()` changed by `f`, encoded (the hash is the encoder's).
fn parts_case(f: impl FnOnce(&mut CoreParts)) -> Result<(), LexbinError> {
    let l = small();
    let mut p = l.core.to_parts();
    f(&mut p);
    check_image(&encode(p, &l.core.meta))
}

/// `parts_case`, `decode` only: what decoding alone refuses (the caps counted before anything is allocated past them), `validate` not run.
fn decode_case(f: impl FnOnce(&mut CoreParts)) -> Result<(), LexbinError> {
    let l = small();
    let mut p = l.core.to_parts();
    f(&mut p);
    decode(CoreBytes::Owned(encode(p, &l.core.meta).into_boxed_slice())).map(|_| ())
}

fn seg(b: &[u8], i: usize) -> (usize, usize) {
    container(b).unwrap()[i]
}

/// Section `i` of `small()`'s image (for the byte-level cases, which change a copy of it).
fn sg(i: usize) -> (usize, usize) {
    seg(&image_of(&small()), i)
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// The reading index of `key` in the parts.
fn ri(p: &CoreParts, key: &[&str]) -> usize {
    p.find(&p.ids(&key.iter().map(|s| s.to_string()).collect::<Vec<_>>())).unwrap()
}

#[test]
fn the_hash_with_a_zeroed_range_is_the_hash_of_a_zeroed_copy() {
    for len in [0usize, 1, 55, 56, 63, 64, 65, 119, 120, 128, 200, 544, 575, 576, 577, 700] {
        let data: Vec<u8> = (0..len).map(|i| (i * 31 + 7) as u8).collect();
        for zero in [0..0, 0..len.min(10), len / 2..(len / 2 + 40).min(len), HASH_AT.min(len)..(HASH_AT + 32).min(len), len.saturating_sub(3)..len] {
            let mut copy = data.clone();
            copy[zero.clone()].fill(0);
            assert_eq!(crate::eval::sha256_zeroed(&data, zero.clone()), crate::eval::sha256(&copy), "length {len}, zeroed {zero:?}");
        }
    }
}

/// The image of a text-built core passes every check, reads back to the same tables, and encodes to the same bytes; the core built from the text
/// and the core decoded from its image answer every query the same.
#[test]
fn an_image_round_trips_and_the_text_core_passes_the_same_checks() {
    let l = small();
    l.core.validate().unwrap();
    let b = image_of(&l);
    assert_eq!(encode_unhashed(l.core.to_parts(), &l.core.meta), l.core.image(), "the text core's own image is the encoding of its tables");
    assert!(l.core.image()[HASH_AT..HASH_AT + 32].iter().all(|&c| c == 0) && b[HEADER_LEN..] == l.core.image()[HEADER_LEN..], "the in-memory image differs from the file's only in the hash");
    let core = parse(CoreBytes::Owned(b.clone().into_boxed_slice())).unwrap();
    assert_eq!(encode(core.to_parts(), &core.meta), b, "serialize(parse(f)) == f");
    let m = Lexicon::over(Arc::new(core));
    for r in 0..l.reading_count() {
        let k: Vec<String> = l.reading_syllables(r).iter().map(|s| s.to_string()).collect();
        for c in [false, true] {
            assert_eq!(l.entries_with(&k, c).iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>(), m.entries_with(&k, c).iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>());
        }
    }
    assert_eq!(l.colloq_rows(), m.colloq_rows());
    assert!(m.has_with(&["ㄗㄚ˙".to_string()], "咋", true) && !m.has_with(&["ㄗㄚ˙".to_string()], "咋", false));
    assert_eq!(m.variant_rows().map(|v| v.less.clone()).collect::<Vec<_>>(), ["打", "巴"], "the table's order");
    assert_eq!(m.word_info("八").map(|(k, s)| (k, s.to_bits())), Some((vec!["ㄅㄚ".to_string()], (-3.0f64).to_bits())));
    assert!(m.is_overlay_only("叭") && !m.is_overlay_only("八"));
    assert_eq!(*m.manual(), *l.manual());
}

// ---- A: the container (invariants 1-4) ----

#[test]
fn container_cases() {
    use LexbinError as E;
    assert_eq!(raw_case(|b| b.truncate(HEADER_LEN - 1)), Err(E::Size), "shorter than the header");
    assert_eq!(check_image(&vec![0u8; MAX_FILE as usize + 1]), Err(E::Size), "over the cap");
    assert_eq!(raw_case(|b| b[0] = b'X'), Err(E::Magic));
    assert_eq!(raw_case(|b| put32(b, 8, 2)), Err(E::Version));
    assert_eq!(raw_case(|b| put32(b, 12, 65)), Err(E::Header), "tool string over 64 bytes");
    assert_eq!(raw_case(|b| b[TOOL_AT] = 0x80), Err(E::Header), "tool string not ASCII");
    assert_eq!(raw_case(|b| b[TOOL_AT + 63] = b'x'), Err(E::Header), "tool padding not zero");
    assert_eq!(raw_case(|b| put32(b, NAMES_AT, 2)), Err(E::Header), "names flag 2");
    assert_eq!(raw_case(|b| b[NAMES_AT + 4] = 1), Err(E::Header), "reserved after the names flag");
    assert_eq!(raw_case(|b| put64(b, DELTA_AT, f64::NAN.to_bits())), Err(E::Header), "neutral delta NaN");
    assert_eq!(raw_case(|b| put64(b, DELTA_AT, (-1.0f64).to_bits())), Err(E::Header), "neutral delta negative");
    assert_eq!(raw_case(|b| b[BASE_POOL_AT + 4] = 1), Err(E::Header), "reserved after base_pool");
    let at = |i: usize| SEGS_AT + i * 16;
    assert_eq!(raw_case(|b| put64(b, at(SEG_READINGS), sg(SEG_READINGS).0 as u64 + 8)), Err(E::Layout), "a section moved (a gap)");
    assert_eq!(raw_case(|b| put64(b, at(SEG_READINGS), sg(SEG_READINGS).0 as u64 - 8)), Err(E::Layout), "a section moved (an overlap)");
    assert_eq!(raw_case(|b| put64(b, at(SEG_READINGS) + 8, sg(SEG_READINGS).1 as u64 + 1)), Err(E::Layout), "a length that is no whole number of elements");
    assert_eq!(raw_case(|b| put64(b, at(SEG_WORDS) + 8, u64::MAX)), Err(E::Layout), "a length that overflows");
    assert_eq!(raw_case(|b| put64(b, at(SEG_OVERLAY_EXTRA), u64::MAX - 3)), Err(E::Layout), "an offset past the end");
    assert_eq!(raw_case(|b| b.extend_from_slice(&[0; 8])), Err(E::Layout), "bytes after the last section");
    // `main_ents` two values long, the sections after it moved by 8: every other part of the layout holds.
    let main_ents_16 = |b: &mut Vec<u8>| {
        let (o, l) = seg(b, SEG_MAIN_ENTS);
        b.splice(o + l..o + l, [0u8; 8]);
        put64(b, at(SEG_MAIN_ENTS) + 8, 16);
        for i in SEG_MAIN_ENTS + 1..NSEG {
            let off = le64(b, at(i));
            put64(b, at(i), off + 8);
        }
    };
    assert_eq!(raw_case(main_ents_16), Err(E::Layout), "a main_ents section of 16 bytes");
    let (off, len) = seg(&image_of(&small()), SEG_SYL_NAMES);
    assert!((off + len) % 8 != 0, "premise: the syllable names end off an 8-byte boundary");
    assert_eq!(raw_case(|b| b[off + len] = 1), Err(E::Layout), "a padding byte that is not zero");
    let mut b = image_of(&small());
    let words = seg(&b, SEG_WORDS).0;
    b[words] ^= 1;
    assert_eq!(check_image(&b), Err(E::Hash), "a changed byte, the hash not recomputed");
}

// ---- B: syllables (5-7) ----

#[test]
fn syllable_cases() {
    use LexbinError as E;
    assert_eq!(parts_case(|p| p.syl_names[0] = String::new()), Err(E::SylNames), "empty");
    assert_eq!(parts_case(|p| p.syl_names[0] = "ㄅ-ㄚ".into()), Err(E::SylNames), "a '-'");
    assert_eq!(parts_case(|p| p.syl_names[0] = "ㄅ".repeat(11)), Err(E::SylNames), "33 bytes");
    assert_eq!(parts_case(|p| p.syl_names[0] = "ㄅ\u{1}".into()), Err(E::SylNames), "a control character");
    assert_eq!(parts_case(|p| p.syl_names[1] = p.syl_names[0].clone()), Err(E::SylNames), "a repeated name");
    assert_eq!(raw_case(|b| b[sg(SEG_SYL_NAMES).0 + 4] = 0xff), Err(E::SylNames), "not UTF-8");
    assert_eq!(raw_case(|b| put32(b, sg(SEG_SYL_NAMES).0, 1 << 30)), Err(E::SylNames), "a length past the section");
    assert_eq!(parts_case(|p| p.syl_names.clear()), Err(E::SylNames), "no syllable");
    let s = small().core.syl_names.len() as u32;
    assert_eq!(parts_case(|p| { p.colloq_syls.insert("ㄅㄚ".into(), s + 1); }), Err(E::ColloqSyls), "a colloquial name that is a syllable name");
    assert_eq!(parts_case(|p| { p.colloq_syls.insert("ㄗ-ㄚ".into(), s + 1); }), Err(E::ColloqSyls), "a colloquial name with a '-'");
    // Two equal colloquial names: the second name's bytes made the first's (both 8 bytes).
    let mut p = small().core.to_parts();
    p.colloq_syls.insert("ㄘㄚ˙".into(), s + 1);
    let mut b = encode(p, &small().core.meta);
    let off = seg(&b, SEG_COLLOQ_NAMES).0;
    let first = b[off + 4..off + 4 + "ㄗㄚ˙".len()].to_vec();
    assert_eq!(first.len(), "ㄘㄚ˙".len(), "premise: the two names are as long");
    b[off + 8 + first.len()..off + 8 + 2 * first.len()].copy_from_slice(&first);
    rehash(&mut b);
    assert_eq!(check_image(&b), Err(E::ColloqSyls), "a repeated colloquial name");
    // `MAX_SYLS` names in all, counted while decoding: one more is refused before the names past the cap are read or a map is built.
    let more = |p: &mut CoreParts, n: usize| p.syl_names.extend((0..n).map(|i| format!("x{i}")));
    let (s0, c0) = (small().core.syl_names.len(), small().core.colloq_syls.len());
    assert!(c0 > 0, "premise: the small lexicon has colloquial names");
    decode_case(|p| more(p, MAX_SYLS - s0 - c0)).unwrap();
    assert_eq!(decode_case(|p| more(p, MAX_SYLS - s0 + 1)), Err(E::SylNames), "one syllable name past the cap");
    assert_eq!(decode_case(|p| more(p, MAX_SYLS - s0 - c0 + 1)), Err(E::ColloqSyls), "the colloquial names past the cap");
    // Invariant 7 needs 4,294,967,295 names to break: `validate` compares S + C with u32::MAX in u64, so the sum cannot wrap.
}

// ---- C: keys and readings (8-14) ----

#[test]
fn key_and_reading_cases() {
    use LexbinError as E;
    let l = small();
    let (s, c) = (l.core.syl_names.len() as u32, l.core.colloq_syls.len() as u32);
    assert_eq!(parts_case(|p| { let i = p.readings.last().unwrap().key_off as usize; p.key_pool[i] = s; }), Err(E::KeyIds), "a main key id not under S");
    assert_eq!(parts_case(|p| { let i = p.colloq.last().unwrap().key_off as usize; p.key_pool[i] = s + c; }), Err(E::KeyIds), "a colloquial key id not under S + C");
    assert_eq!(parts_case(|p| p.readings[9].key_len = 0), Err(E::KeyLen), "an empty key");
    assert_eq!(parts_case(|p| p.readings[9].key_len = 65), Err(E::KeyLen), "a key of 65");
    assert_eq!(parts_case(|p| p.readings[1].key_off += 1), Err(E::KeyPool), "a key that does not follow the last");
    assert_eq!(parts_case(|p| p.key_pool.push(0)), Err(E::KeyPool), "keys that do not fill the pool");
    assert_eq!(
        parts_case(|p| {
            let (a, b) = (ri(p, &["ㄆㄚ"]), ri(p, &["ㄉㄚ"]));
            let (x, y) = (p.readings[a].key_off as usize, p.readings[b].key_off as usize);
            p.key_pool.swap(x, y);
        }),
        Err(E::KeyOrder),
        "two keys out of order"
    );
    assert_eq!(parts_case(|p| p.readings[0].start = 1), Err(E::Readings), "the first start not 0");
    assert_eq!(parts_case(|p| p.readings[2].start = p.readings[1].start), Err(E::Readings), "a start not after the last");
    assert_eq!(parts_case(|p| p.readings[9].start = p.main_ents as u32), Err(E::Readings), "the last start not under main_ents");
    assert_eq!(parts_case(|p| p.main_ents = p.ents.len() + 1), Err(E::Readings), "main_ents past the entries");
    assert_eq!(raw_case(|b| put64(b, sg(SEG_MAIN_ENTS).0, u64::MAX)), Err(E::Readings), "main_ents past the entries (u64)");
    assert_eq!(parts_case(|p| p.colloq[0].start -= 1), Err(E::Colloq), "the first colloquial start not main_ents");
    assert_eq!(parts_case(|p| p.colloq[1].start = p.ents.len() as u32), Err(E::Colloq), "the last colloquial start past the entries");
    assert_eq!(
        parts_case(|p| {
            let keep = p.colloq[0].key_off as usize;
            p.key_pool.truncate(keep);
            p.colloq.clear();
            p.colloq_syls.clear();
        }),
        Err(E::Colloq),
        "no colloquial reading, but entries after main_ents"
    );
}

/// docs/spec/lexicon-binary.md §4: keys compare by their decoded numbers, never by their little-endian bytes. Syllable 1 is before syllable 256
/// by number and after it by bytes (01 00 00 00 against 00 01 00 00): the numeric order is accepted and found, the byte order refused.
#[test]
fn keys_are_ordered_by_number_not_by_bytes() {
    let base: String = (0..300).map(|i| format!("s{i} 字 -{}\n", 1 + i % 7)).collect();
    let l = Lexicon::parse(&base).unwrap();
    let b = image_of(&l);
    let core = parse(CoreBytes::Owned(b.clone().into_boxed_slice())).unwrap();
    let m = Lexicon::over(Arc::new(core));
    for i in 0..300 {
        assert_eq!(m.entries(&[format!("s{i}")]).len(), 1, "s{i} found");
    }
    let mut p = l.core.to_parts();
    let (a, z) = (ri(&p, &["s1"]), ri(&p, &["s256"]));
    assert!(a < z && p.key_of(&p.readings[a]) == [1] && p.key_of(&p.readings[z]) == [256], "premise: by number s1 (id 1) is before s256 (id 256)");
    assert!(1u32.to_le_bytes() > 256u32.to_le_bytes(), "premise: by bytes 1 is after 256");
    // The byte order: the keys of s1 and s256 swapped, so the readings are sorted by bytes there and not by number.
    let (x, y) = (p.readings[a].key_off as usize, p.readings[z].key_off as usize);
    p.key_pool.swap(x, y);
    assert_eq!(check_image(&encode(p, &l.core.meta)), Err(LexbinError::KeyOrder));
}

// ---- D: entries and strings (15-19) ----

#[test]
fn entry_cases() {
    use LexbinError as E;
    assert_eq!(raw_case(|b| b[sg(SEG_WORDS).0] = 0xff), Err(E::PoolUtf8), "the pool is not UTF-8");
    assert_eq!(parts_case(|p| p.ents[1].len = 0), Err(E::Entry), "an empty entry");
    assert_eq!(parts_case(|p| p.ents[1].off = p.words.len() as u32), Err(E::Entry), "an entry past the pool");
    assert_eq!(parts_case(|p| p.ents[1].off = u32::MAX), Err(E::Entry), "an entry past the pool (u32 overflow)");
    assert_eq!(parts_case(|p| p.ents[0].off += 1), Err(E::Entry), "an entry off a character boundary");
    assert_eq!(parts_case(|p| p.ents[0].len -= 1), Err(E::Entry), "an entry ending off a character boundary");
    assert_eq!(parts_case(|p| p.ents[0].score = f64::NAN), Err(E::Entry), "a NaN score");
    assert_eq!(parts_case(|p| p.ents[0].score = f64::INFINITY), Err(E::Entry), "an infinite score");
    assert_eq!(parts_case(|p| p.ents[1].score = -1.0), Err(E::ScoreOrder), "scores rising inside a reading");
    assert_eq!(parts_case(|p| p.ents[p.colloq[0].start as usize + 1].score = 0.0), Err(E::ScoreOrder), "scores rising inside a colloquial reading");
    // Invariant 18: the colloquial 咋 made 你好 (two characters, one syllable), then the main entry 你 likewise.
    let at = |p: &CoreParts, w: &str| p.ents.iter().find(|e| &p.words[e.off as usize..(e.off + e.len) as usize] == w).copied().unwrap();
    assert_eq!(parts_case(|p| { let e = at(p, "你好"); let i = p.ents.len() - 1; p.ents[i] = crate::Ent { score: p.ents[i].score, ..e }; }), Err(E::WordLen), "a colloquial word of two characters on one syllable");
    assert_eq!(
        parts_case(|p| {
            let (e, i) = (at(p, "你好"), p.readings[ri(p, &["ㄋㄧˇ"])].start as usize);
            p.ents[i] = crate::Ent { score: p.ents[i].score, ..e };
        }),
        Err(E::WordLen),
        "a main word of two characters on one syllable"
    );
    assert_eq!(parts_case(|p| p.base_pool = p.words.len() as u32 + 1), Err(E::BasePool));
}

// ---- E: by_word (20-23) ----

#[test]
fn by_word_cases() {
    use LexbinError as E;
    assert_eq!(parts_case(|p| p.by_word[0] = p.main_ents as u32), Err(E::ByWordRange), "a colloquial entry");
    assert_eq!(parts_case(|p| p.by_word.swap(0, 1)), Err(E::ByWordOrder));
    assert_eq!(parts_case(|p| { let w = p.by_word[0]; p.by_word[1] = w; }), Err(E::ByWordOrder), "a repeated word");
    assert_eq!(
        parts_case(|p| {
            p.by_word.remove(3);
            let w = p.by_word.len();
            p.overlay_bits.truncate(w / 64 + 1);
            p.overlay_bits[w / 64] &= (1u64 << (w % 64)) - 1;
        }),
        Err(E::ByWordMissing)
    );
    let p = small().core.to_parts();
    let word = |q: u32| &p.words[p.ents[q as usize].off as usize..(p.ents[q as usize].off + p.ents[q as usize].len) as usize];
    let i = p.by_word.iter().position(|&q| word(q) == "八").unwrap();
    let low = (0..p.main_ents as u32).find(|&q| word(q) == "八" && q != p.by_word[i]).unwrap();
    assert!(p.ents[low as usize].score < p.ents[p.by_word[i] as usize].score, "premise: the other 八 scores lower");
    assert_eq!(parts_case(|p| p.by_word[i] = low), Err(E::ByWordWinner), "a by_word entry that is not the word's best");
}

// ---- F: bits, extra words, variant rows, manual rows (24-27) ----

#[test]
fn bit_extra_variant_and_manual_cases() {
    use LexbinError as E;
    assert_eq!(parts_case(|p| p.overlay_bits.push(0)), Err(E::OverlayBits), "one word too many");
    assert_eq!(parts_case(|p| p.overlay_bits[0] |= 1 << 40), Err(E::OverlayBits), "a bit past the words");
    assert_eq!(parts_case(|p| p.overlay_extra = vec!["".into()].into()), Err(E::OverlayExtra), "an empty word");
    assert_eq!(parts_case(|p| p.overlay_extra = vec!["b".into(), "a".into()].into()), Err(E::OverlayExtra), "out of order");
    assert_eq!(parts_case(|p| p.overlay_extra = vec!["八".into()].into()), Err(E::OverlayExtra), "a word of by_word");
    assert_eq!(parts_case(|p| p.overlay_extra = (0..=MAX_OVERLAY_EXTRA).map(|i| format!("x{i:05}").into()).collect()), Err(E::OverlayExtra), "too many");
    parts_case(|p| p.overlay_extra = vec!["丁".into(), "乙".into()].into()).unwrap();
    let row = |r: &str, less: &str, more: &str| VariantRow { reading: vec![r.to_string()], less: less.into(), more: more.into() };
    let n = small().core.readings.n;
    assert_eq!(parts_case(|p| p.variants.push((n, row("ㄅㄚ", "吧", "八")))), Err(E::Variants), "a reading index past the readings");
    assert_eq!(parts_case(|p| p.variants[0].1.reading = vec!["ㄇㄚ".into()]), Err(E::Variants), "a reading that is not the index's");
    assert_eq!(parts_case(|p| p.variants[0].1.more = p.variants[0].1.less.clone()), Err(E::Variants), "less = more");
    assert_eq!(parts_case(|p| p.variants[0].1.less = "怕".into()), Err(E::Variants), "a word not under the reading");
    assert_eq!(parts_case(|p| { let v = p.variants[0].clone(); p.variants.push(v); }), Err(E::Variants), "a repeated (reading, less)");
    assert_eq!(parts_case(|p| { let r = ri(p, &["ㄅㄚ"]); p.variants.push((r, row("ㄅㄚ", "吧", "巴"))); }), Err(E::Variants), "a chain (巴 is a row's less)");
    assert_eq!(parts_case(|p| { let v = p.variants[0].clone(); p.variants = vec![v; MAX_VARIANTS + 1]; }), Err(E::Variants), "too many");
    assert_eq!(raw_case(|b| { let (o, l) = sg(SEG_VARIANTS); b[o + l - 1] = 0xff; }), Err(E::Variants), "not UTF-8");
    let m = |w: &str, r: &[&str]| (w.chars().collect::<Vec<char>>(), r.iter().map(|s| s.to_string()).collect::<Vec<String>>());
    assert_eq!(parts_case(|p| p.manual.words.push(m("叭叭", &["ㄅㄚ"]))), Err(E::Manual), "characters and syllables differ");
    assert_eq!(parts_case(|p| p.manual.words.push(m("叭", &["ㄅㄨ"]))), Err(E::Manual), "an unknown syllable");
    assert_eq!(parts_case(|p| p.manual.words.push(m("怕", &["ㄅㄚ"]))), Err(E::Manual), "no such entry");
    assert_eq!(parts_case(|p| p.manual.words = vec![m("叭", &["ㄅㄚ"]); MAX_MANUAL + 1]), Err(E::Manual), "too many");
    assert_eq!(raw_case(|b| { let (o, _) = sg(SEG_MANUAL); put32(b, o, 1 << 30); }), Err(E::Manual), "a length past the section");
    // The string caps hold while decoding, before a reading is split into syllables or a word into characters: a 1 MiB reading of '-' would
    // otherwise be a million strings.
    let dashes = |n: usize| vec![String::new(); n + 1];
    assert_eq!(decode_case(|p| p.manual.words.push((vec!['叭'], dashes(1 << 20)))), Err(E::Manual), "a 1 MiB manual reading");
    assert_eq!(decode_case(|p| p.manual.words.push((vec!['叭'], dashes(MAX_KEY_LEN)))), Err(E::Manual), "a manual reading of 65 syllables (65 bytes)");
    assert_eq!(decode_case(|p| p.manual.words.push((vec!['a'; MAX_KEY_LEN + 1], vec!["ㄅㄚ".into()]))), Err(E::Manual), "a manual word of 65 characters");
    assert_eq!(decode_case(|p| p.manual.words.push((vec!['叭'; 100], vec!["ㄅㄚ".into()]))), Err(E::Manual), "a manual word of 300 bytes");
    assert_eq!(decode_case(|p| p.variants[0].1.reading = dashes(1 << 20)), Err(E::Variants), "a 1 MiB variant reading");
    assert_eq!(decode_case(|p| p.variants[0].1.reading = dashes(MAX_KEY_LEN)), Err(E::Variants), "a variant reading of 65 syllables");
    assert_eq!(decode_case(|p| p.variants[0].1.less = "a".repeat(MAX_WORD_BYTES + 1)), Err(E::Variants), "a variant word past the cap");
    decode_case(|p| {
        p.manual.words.push((vec!['叭'; MAX_KEY_LEN], vec!["x".repeat(MAX_SYL_BYTES); MAX_KEY_LEN]));
        p.variants[0].1.more = "a".repeat(MAX_WORD_BYTES);
    })
    .unwrap();
}

/// docs/spec/lexicon-binary.md §4.3: text past a cap of the image (`manual`, `variants`, `overlay_extra`, the syllable names) builds no core:
/// an error, never a panic, so the text route never makes a core a file could not hold.
#[test]
fn text_past_a_cap_is_an_error() {
    use crate::Error;
    let cjk = |i: usize| char::from_u32(0x4e00 + i as u32).unwrap();
    let n = 4200;
    let base: String = (0..n).map(|i| format!("ㄅㄚ {} -3\n", cjk(i))).collect::<String>() + "ㄅㄚ 龘 -2\n";
    let manual: String = (0..n).map(|i| format!("ㄇㄚ\t{}\t-5\tmanual\n", cjk(i))).collect();
    assert_eq!(Lexicon::parse_layers(&base, &[(&manual, OverlayLayer::Overlay)], None).err(), Some(Error::LexiconCap(LexbinError::Manual)), "4,200 manual rows");
    let variants: String = (0..n).map(|i| format!("ㄅㄚ\t{}\t龘\tx\n", cjk(i))).collect();
    assert_eq!(Lexicon::parse_layers(&base, &[], Some(&VariantOrder::parse(&variants).unwrap())).err(), Some(Error::LexiconCap(LexbinError::Variants)), "4,200 variant rows");
    let extra: String = (0..n).map(|i| format!("ㄇㄚ\t{0}{0}\t-5\tcolloq\n", cjk(i))).collect();
    assert_eq!(Lexicon::parse_layers(&base, &[(&extra, OverlayLayer::Overlay)], None).err(), Some(Error::LexiconCap(LexbinError::OverlayExtra)), "4,200 overlay_extra words");
    let syls: String = (0..MAX_SYLS).map(|i| format!("x{i} 八 -3\n")).collect();
    assert_eq!(Lexicon::parse_layers(&(syls + "ㄅㄚ 八 -3\n"), &[], None).err(), Some(Error::LexiconCap(LexbinError::SylNames)), "MAX_SYLS + 1 syllable names");
}

// ---- mutations: whatever is accepted is safe to read ----

/// xorshift64*: fixed seeds, the same mutations every run.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Every lookup of the lexicon over an accepted core: each reading's entries with the colloquial rows on and off, membership, each word's
/// by_word answers, the colloquial ranges, the syllables and the manual set.
fn sweep(l: &Lexicon) {
    let _ = (l.syllables().len(), l.manual().len(), l.colloq_rows().len(), l.variant_rows().count());
    for r in 0..l.reading_count() {
        let k: Vec<String> = l.reading_syllables(r).iter().map(|s| s.to_string()).collect();
        for c in [false, true] {
            for (w, _) in l.entries_with(&k, c) {
                let _ = (l.has_with(&k, w, c), l.has_word(w), l.word_info(w), l.is_overlay_only(w), l.best_word_score(w));
            }
        }
        let _ = l.colloq_range(&k);
    }
}

/// `sweep`, then what the engine builds over the core: the capped core, the capped lexicon and its prediction index, and a pack layer over it.
fn surface(l: &Lexicon, lm: &Lm) {
    sweep(l);
    let core = Arc::new(CappedCore::with_word_masks(l, &CapMask::new(l), lm, None));
    if let Some(c) = CappedLexicon::layered(Arc::new(l.core_view()), core.clone(), lm, None) {
        let _ = c.predict_index(lm);
        let _ = c.readings(lm).count();
    }
    if let Ok(layered) = l.with_layer("ㄅㄚ\t叭叭\t-1\tacg\nㄆㄧㄚ\t啪\t-5\tacg\nㄅㄚ-ㄇㄚ\t八馬\t-2\tacg\n") {
        sweep(&layered);
        if let Some(c) = CappedLexicon::layered(Arc::new(layered), core, lm, None) {
            let _ = c.predict_index(lm);
        }
    }
}

fn lm() -> Lm {
    Lm::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("data/lm/bigram.sjlm")).expect("data/lm/bigram.sjlm")
}

/// 2,000 images of `small()` with one to three random bits changed (the hash recomputed): each is refused or reads safely.
#[test]
fn random_byte_mutations_are_refused_or_safe() {
    let base = image_of(&small());
    let mut rng = Rng(0x5eed_1e8b_0001);
    let (mut accepted, mut changed) = (0, 0);
    for _ in 0..2000 {
        let mut b = base.clone();
        for _ in 0..1 + rng.below(3) {
            let i = rng.below(b.len());
            b[i] ^= 1 << rng.below(8);
        }
        rehash(&mut b);
        if let Ok(core) = parse(CoreBytes::Owned(b.clone().into_boxed_slice())) {
            accepted += 1;
            changed += (b != base) as usize;
            assert_eq!(encode(core.to_parts(), &core.meta), b, "an accepted image round trips");
            sweep(&Lexicon::over(Arc::new(core)));
        }
    }
    println!("lexbin random mutations: 2000 tried, {accepted} accepted, {changed} of them changed");
}

/// Structure-aware mutations: a count, an offset, a reading start, a key length or a by_word entry set to a value near a boundary; every
/// accepted image round trips and the whole query surface runs over it (the capped core, the prediction index, a pack layer).
#[test]
fn structured_mutations_are_refused_or_safe() {
    let lm = lm();
    let base = image_of(&small());
    let mut rng = Rng(0x5eed_1e8b_0002);
    // The entries' third field is the low half of the score's bits.
    let fields: [(usize, usize, usize); 6] = [(SEG_READINGS, 12, 3), (SEG_COLLOQ, 12, 3), (SEG_ENTS, 16, 3), (SEG_BY_WORD, 4, 1), (SEG_KEY_POOL, 4, 1), (SEG_MAIN_ENTS, 8, 1)];
    let (mut accepted, mut changed) = (0, 0);
    for _ in 0..600 {
        let mut b = base.clone();
        let (s, size, nfield) = fields[rng.below(fields.len())];
        let (off, len) = seg(&b, s);
        let n = len / size;
        let at = off + rng.below(n) * size + rng.below(nfield) * 4;
        let cur = le32(&b, at);
        // Every mutant changes a byte: a value equal to the current one is drawn again.
        let mut v = cur;
        while v == cur {
            v = [0, 1, 2, cur.wrapping_sub(1), cur.wrapping_add(1), n as u32, n as u32 + 1, rng.below(64) as u32, u32::MAX][rng.below(9)];
        }
        put32(&mut b, at, v);
        rehash(&mut b);
        if let Ok(core) = parse(CoreBytes::Owned(b.clone().into_boxed_slice())) {
            accepted += 1;
            changed += (b != base) as usize;
            assert_eq!(encode(core.to_parts(), &core.meta), b, "an accepted image round trips");
            surface(&Lexicon::over(Arc::new(core)), &lm);
        }
    }
    assert!(changed == accepted && accepted > 0, "every accepted mutant changed a byte, and some are accepted");
    println!("lexbin structured mutations: 600 tried, {accepted} accepted, {changed} of them changed");
}

// ---- files: the source and settings checks, the atomic write ----

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("shanjie-lexbin-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A data directory with the small lexicon's text files (and an empty rerank-protect list, which the loader reads).
fn small_dir(name: &str) -> std::path::PathBuf {
    let d = scratch(name);
    for (f, t) in [("mcbpmf-data.txt", BASE), ("overlay-add.tsv", OVERLAY), ("sandhi-add.tsv", "ㄅㄚ\t捌\t-6\t0\n"), ("names-add.tsv", "ㄉㄚ\t達\t-6\t0\n"), ("variant-order.tsv", VARIANTS), ("rerank-protect.tsv", "")] {
        std::fs::write(d.join(f), t).unwrap();
    }
    d
}

#[test]
fn a_stale_file_or_other_settings_are_refused() {
    let d = small_dir("stale");
    let image = build_image(&d).unwrap();
    let bin = d.join(crate::engine::LEXICON_BIN_FILE);
    write_atomic(&bin, &image).unwrap();
    let delta = crate::tone3::neutral_delta();
    assert!(open(&bin, &d, true, delta, true).unwrap().is_mapped());
    assert_eq!(open(&bin, &d, false, delta, false).err(), Some(LexbinError::Settings), "--no-names");
    assert_eq!(open(&bin, &d, true, delta + 1.0, false).err(), Some(LexbinError::Settings), "another neutral delta");
    // The engine's loader maps the file in the data directory, and refuses it when a source file's size changed (never the text route instead).
    assert_eq!(crate::engine::load_lexicon_packs_detailed(&d, None).unwrap().0.core_source(), "mmap");
    std::fs::write(d.join("sandhi-add.tsv"), "ㄅㄚ\t捌\t-6\t0\nㄅㄚ\t扒\t-7\t0\n").unwrap();
    assert_eq!(open(&bin, &d, true, delta, false).err(), Some(LexbinError::Stale("sandhi-add.tsv")));
    assert!(crate::engine::load_lexicon_packs_detailed(&d, None).is_err(), "a stale file fails the load");
    // The same size, other bytes: only the evaluation CLI's hash check sees it.
    std::fs::write(d.join("sandhi-add.tsv"), "ㄅㄚ\t捌\t-7\t0\n").unwrap();
    assert!(open(&bin, &d, true, delta, false).is_ok(), "premise: the sizes match");
    assert_eq!(open(&bin, &d, true, delta, true).err(), Some(LexbinError::SourceHash("sandhi-add.tsv")));
    // Without the file the text route; a dangling link of that name is a file that cannot be opened, not a missing one.
    std::fs::remove_file(&bin).unwrap();
    assert_eq!(crate::engine::load_lexicon_packs_detailed(&d, None).unwrap().0.core_source(), "text");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(d.join("no-such.sjlx"), &bin).unwrap();
        assert!(crate::engine::load_lexicon_packs_detailed(&d, None).is_err(), "a dangling lexicon-core.sjlx link fails the load");
        std::fs::remove_file(&bin).unwrap();
    }
    std::fs::remove_dir_all(&d).unwrap();
}

/// `write_atomic` renames a new file over the target (a new inode), so a mapping of the old file keeps reading the old bytes.
#[cfg(unix)]
#[test]
fn the_build_replaces_the_file_by_rename() {
    use std::os::unix::fs::MetadataExt;
    let d = small_dir("atomic");
    let bin = d.join(crate::engine::LEXICON_BIN_FILE);
    let image = build_image(&d).unwrap();
    write_atomic(&bin, &image).unwrap();
    let ino = std::fs::metadata(&bin).unwrap().ino();
    let old = open(&bin, &d, true, crate::tone3::neutral_delta(), false).unwrap();
    write_atomic(&bin, &image).unwrap();
    assert_ne!(std::fs::metadata(&bin).unwrap().ino(), ino, "a new inode");
    assert_eq!(old.image(), &image[..], "the old mapping still reads its bytes");
    assert_eq!(std::fs::read(&bin).unwrap(), image);
    assert!(std::fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".tmp")), "no temporary file left");
    // A file already at the temporary name is not this write's: the write fails and leaves it alone.
    let tmp = d.join(format!(".{}.tmp{}", crate::engine::LEXICON_BIN_FILE, std::process::id()));
    std::fs::write(&tmp, b"someone else's").unwrap();
    assert!(write_atomic(&bin, &image).is_err());
    assert_eq!(std::fs::read(&tmp).unwrap(), b"someone else's", "the other file is kept");
    std::fs::remove_dir_all(&d).unwrap();
}

// ---- the shipped data ----

fn shipped() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("data/lexicon")
}

/// docs/spec/lexicon-binary.md §8: the shipped core built from the text and mapped from its image are the same, field by field (the scores bit
/// for bit); the image passes every check, round trips, and is built the same twice; the text core passes the same `validate`.
#[test]
#[cfg_attr(debug_assertions, ignore = "builds the shipped lexicon three times: the release core job and make test-rust run it")]
fn the_shipped_core_mapped_equals_the_core_built_from_the_text() {
    let dir = shipped();
    let text = crate::engine::load_lexicon_core_text(&dir, true).unwrap();
    assert_eq!(text.core_source(), "text");
    text.core.validate().unwrap();
    let image = build_image(&dir).unwrap();
    assert_eq!(image, build_image(&dir).unwrap(), "two builds, the same bytes");
    println!("lexbin: the shipped image is {} bytes", image.len());
    let names = ["syl_names", "colloq_syl_names", "key_pool", "readings", "ents", "words", "by_word", "manual", "variants", "colloq", "main_ents", "overlay_bits", "overlay_extra"];
    for (name, (off, len)) in names.iter().zip(container(&image).unwrap()) {
        println!("lexbin: section {name} at {off}, {len} bytes");
    }
    assert!((image.len() as u64) * 2 <= MAX_FILE, "the cap stays at least twice the shipped file");
    let d = scratch("shipped");
    let bin = d.join(crate::engine::LEXICON_BIN_FILE);
    write_atomic(&bin, &image).unwrap();
    let mapped = open(&bin, &dir, true, crate::tone3::neutral_delta(), true).unwrap();
    assert!(mapped.is_mapped());
    assert_eq!(encode(mapped.to_parts(), &mapped.meta), image, "serialize(parse(f)) == f");
    let (a, b) = (text.core.to_parts(), mapped.to_parts());
    assert_eq!(a.syl_names, b.syl_names);
    assert_eq!(a.syl_ids, b.syl_ids);
    assert_eq!(a.colloq_syls, b.colloq_syls);
    assert_eq!(a.key_pool, b.key_pool);
    assert_eq!(a.readings, b.readings);
    assert_eq!(a.colloq, b.colloq);
    assert_eq!(a.ents.iter().map(|e| (e.off, e.len, e.score.to_bits())).collect::<Vec<_>>(), b.ents.iter().map(|e| (e.off, e.len, e.score.to_bits())).collect::<Vec<_>>());
    assert_eq!(a.words, b.words);
    assert_eq!(a.by_word, b.by_word);
    assert_eq!(a.manual, b.manual);
    assert_eq!(a.variants, b.variants);
    assert_eq!((a.main_ents, a.max_len, a.base_pool), (b.main_ents, b.max_len, b.base_pool));
    assert_eq!(a.overlay_bits, b.overlay_bits);
    assert_eq!(a.overlay_extra, b.overlay_extra);
    assert_eq!(text.core.image()[HEADER_LEN..], image[HEADER_LEN..], "the tables' bytes are the same");
    drop(mapped);
    std::fs::remove_dir_all(&d).unwrap();
}
