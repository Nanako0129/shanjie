//! docs/spec/prediction-index-binary.md §7: the round trip (the mapped tables against the built ones, field by field), one bad file per check
//! (the content hash recomputed, so each case reaches the check it is about, and the exact error kind asserted), the binding refusals, random
//! mutations with queries run on every accepted image under a time limit, the file cases (mapped, dangling link, a lexicon built from the text),
//! the pinned image of a fixed input, and the shipped data. The small cases use a model made here, so they do not move with the shipped one.

use super::*;
use crate::lm::CappedLexicon;
use crate::predict::{compat_words, predict, units_of, Mode};
use std::path::PathBuf;

/// The first syllable met gets the lowest id: `ㄇㄚ` is id 0 and `ㄅㄚ` id 1, the reverse of their names' order (the lexicon file sorts readings
/// by id, the index numbers them by name). `ㄅㄚ 八` is listed twice (a base may repeat a row under one reading); `打` has two readings; `ˇ` is a
/// syllable without a zhuyin character, alone and inside a reading.
const BASE: &str = "ㄇㄚ 媽 -3\nㄇㄚ 馬 -3.2\nㄅㄚ 八 -3\nㄅㄚ 巴 -3.5\nㄅㄚ 八 -3.4\nㄅㄚ-ㄇㄚ 巴媽 -5\nㄉㄚ 大 -2.9\nㄉㄚ 打 -3.1\nㄉㄚˇ 打 -3.0\nˇ 嗯 -4\nㄅㄚ-ˇ 八嗯 -6\nㄇㄚ˙ 嗎 -3\n";
/// Capped words: `的` the model saw, `䶵` and `叭` it did not.
const OVERLAY: &str = "ㄅㄚ\t叭\t-4.5\tmanual\nㄇㄚ\t的\t-2\twikt\nㄇㄚ\t䶵\t-4\twikt\n";
const VARIANTS: &str = "ㄉㄚ\t打\t大\tx\n";
const TOOL_FIXED: &str = "shanjie predidx test";

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("shanjie-predidx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A model of six of the lexicon's words (ids in byte order after the two markers).
fn toy_lm_with(count_of_ba: u64) -> Lm {
    let mut words = vec!["八", "媽", "馬", "大", "打", "的"];
    words.sort_unstable();
    let all: Vec<&str> = ["<s>", "</s>"].into_iter().chain(words.iter().copied()).collect();
    let id = |w: &str| all.iter().position(|x| *x == w).unwrap() as u32;
    let uni: Vec<u64> = all.iter().map(|w| if *w == "八" { count_of_ba } else if w.starts_with('<') { 0 } else { 2 }).collect();
    let mut succ = vec![(id("八"), 2u32), (id("媽"), 1)];
    succ.sort_unstable();
    Lm::parse(&crate::lm::tests::lm_bytes(&all, &uni, &[(0, 3, &succ)])).unwrap()
}

/// A data folder of the small lexicon with its `lexicon-core.sjlx`, the lexicon mapped from it, and the engine's capped core and built index.
struct Toy {
    dir: PathBuf,
    base: Arc<Lexicon>,
    lm: Lm,
    capped: CappedCore,
    built: IndexCore,
    image: Vec<u8>,
}

impl Drop for Toy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_dir(name: &str, base: &str) -> PathBuf {
    let d = scratch(name);
    for (f, t) in [("mcbpmf-data.txt", base), ("overlay-add.tsv", OVERLAY), ("sandhi-add.tsv", ""), ("names-add.tsv", "ㄉㄚ\t達\t-6\t0\n"), ("variant-order.tsv", VARIANTS), ("rerank-protect.tsv", ""), ("demote.tsv", "")] {
        std::fs::write(d.join(f), t).unwrap();
    }
    // `lexbin::build_image` with a fixed tool string: the lexicon file's hash, which the index binds to, then does not move with the crate's
    // version (and neither does the pinned image below).
    let lex = crate::engine::load_lexicon_core_text(&d, true).unwrap();
    let mut meta = crate::lexbin::Meta { tool: "shanjie lexbin test".into(), neutral_delta_bits: crate::tone3::neutral_delta().to_bits(), ..Default::default() };
    for (i, file) in crate::lexbin::SOURCES.iter().enumerate() {
        let text = std::fs::read(d.join(file)).unwrap();
        meta.sources[i] = (text.len() as u64, crate::eval::sha256(&text));
    }
    crate::lexbin::write_atomic(&d.join(crate::engine::LEXICON_BIN_FILE), &crate::lexbin::encode(lex.core.to_parts(), &meta)).unwrap();
    d
}

fn mapped_base(dir: &Path) -> Arc<Lexicon> {
    let core = crate::lexbin::open(&dir.join(crate::engine::LEXICON_BIN_FILE), dir, true, crate::tone3::neutral_delta(), true).unwrap();
    Arc::new(Lexicon::over(Arc::new(core)))
}

fn capped_of(base: &Lexicon, dir: &Path, lm: &Lm) -> CappedCore {
    crate::engine::capped_core_streamed(base, dir, lm, Some(&crate::lm::Demote::parse("").unwrap())).unwrap()
}

fn toy(name: &str) -> Toy {
    let dir = write_dir(name, BASE);
    let (base, lm) = (mapped_base(&dir), toy_lm_with(2));
    assert_eq!(base.core_source(), "mmap");
    let capped = capped_of(&base, &dir, &lm);
    let built = capped.index_core(base.clone(), &lm);
    let image = encode(&built, &Bind::of(&base, &lm, &capped), TOOL_FIXED);
    Toy { dir, base, lm, capped, built, image }
}

impl Toy {
    fn load(&self, image: Vec<u8>) -> R<IndexCore> {
        load(Arc::new(Image::Owned(image.into_boxed_slice())), self.base.clone(), &self.lm, &self.capped)
    }
    /// The image changed by `f` at the byte level, its hash recomputed: the error loading it gives.
    fn raw(&self, f: impl FnOnce(&mut Vec<u8>)) -> Option<PredidxError> {
        let mut b = self.image.clone();
        f(&mut b);
        rehash(&mut b);
        self.load(b).err()
    }
    /// The tables changed by `f`, written again with the same binding: the error loading them gives.
    fn case(&self, f: impl FnOnce(&mut Parts)) -> Option<PredidxError> {
        let mut p = Parts::of(&self.built);
        f(&mut p);
        self.load(p.image(&Bind::of(&self.base, &self.lm, &self.capped))).err()
    }
}

fn rehash(b: &mut [u8]) {
    if b.len() >= HEADER_LEN {
        let h = content_hash(b);
        b[HASH_AT..HASH_AT + 32].copy_from_slice(&h);
    }
}

fn seg(b: &[u8], i: usize) -> (usize, usize) {
    (le64(b, SEGS_AT + i * 16) as usize, le64(b, SEGS_AT + i * 16 + 8) as usize)
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// The three tables on the heap, the prefix table as (key, bucket) pairs; `tail_chars` and `tail_pos` are values put after the pools' last key.
struct Parts {
    ents: Vec<Ent>,
    rd: Vec<u32>,
    keys: Vec<(Vec<u32>, Vec<u32>)>,
    tail_chars: Vec<u32>,
    tail_pos: Vec<u32>,
}

impl Parts {
    fn of(idx: &IndexCore) -> Parts {
        let (ents, rd, p) = idx.tables();
        Parts { ents: ents.iter().collect(), rd: rd.all().iter().collect(), keys: (0..p.len()).map(|i| (p.key(i).iter().collect(), p.bucket(i).iter().collect())).collect(), tail_chars: Vec::new(), tail_pos: Vec::new() }
    }
    fn image(&self, bind: &Bind) -> Vec<u8> {
        let (mut chars, mut tab, mut pos) = (Vec::new(), Vec::new(), Vec::new());
        for (k, v) in &self.keys {
            tab.extend([chars.len() as u32, k.len() as u32, pos.len() as u32, v.len() as u32]);
            chars.extend(k);
            pos.extend(v);
        }
        chars.extend(&self.tail_chars);
        pos.extend(&self.tail_pos);
        encode_tables(&Ents::Built(self.ents.clone()), &U32s::Built(self.rd.clone()), &Prefixes { chars: U32s::Built(chars), tab: U32s::Built(tab), pos: U32s::Built(pos) }, bind, TOOL_FIXED)
    }
    fn key(&mut self, k: &str) -> &mut (Vec<u32>, Vec<u32>) {
        let k: Vec<u32> = k.chars().map(|c| c as u32).collect();
        self.keys.iter_mut().find(|x| x.0 == k).expect("a key of the small index")
    }
}

/// What the engine reads of an index: both prediction modes and the compatible words for several typed prefixes, the shared word lookup, without
/// and with a pack layer over the core (the layer's tables are built from the core's).
fn queries(t: &Toy, core: IndexCore) {
    let capped = Arc::new(capped_of(&t.base, &t.dir, &t.lm));
    assert!(capped.set_index(core));
    for layer in [None, Some("ㄅㄚ-ㄇㄚ\t八馬\t-2\tacg\nㄆㄧㄚ\t啪\t-5\tacg\nㄇㄚ\t碼\t-3\tacg\n")] {
        let lex = match layer {
            None => t.base.clone(),
            Some(text) => Arc::new(t.base.with_layer(text).unwrap()),
        };
        let cl = CappedLexicon::layered(lex, capped.clone(), &t.lm, None).unwrap();
        let idx = cl.predict_index(&t.lm);
        for keys in ["ㄅ", "ㄅㄚ", "ㄇ", "ㄇㄚ", "ㄉㄚˇ", "ㄅㄚ ㄇ", "ㄉ", "ㄓ", "ㄆㄧ"] {
            let units = units_of(keys);
            for mode in [Mode::P, Mode::PA] {
                let _ = predict(idx, &t.lm, 0.5, "<s>", &units, mode, 10);
            }
            let _ = compat_words(idx, &units);
        }
        let _ = idx.digit_words_shared(&["八", "媽", "打", "啪"].into_iter().collect());
    }
}

#[test]
fn the_small_index_round_trips_and_a_mapped_file_reads_like_the_built_one() {
    let t = toy("roundtrip");
    let p = Parts::of(&t.built);
    // The premises the fixed input is there for.
    let names = |r: u32| t.base.reading_syllables(r as usize).join("-");
    let (ma, ba) = (t.base.find(&t.base.ids(&["ㄇㄚ".into()])).unwrap(), t.base.find(&t.base.ids(&["ㄅㄚ".into()])).unwrap());
    assert!(ma < ba, "premise: the lexicon orders readings by syllable id, ㄇㄚ (met first) before ㄅㄚ");
    let rd_of = |r: usize| p.rd.iter().position(|&x| x as usize == r).unwrap();
    assert!(rd_of(ba) < rd_of(ma), "premise: the index numbers them by name, ㄅㄚ first");
    assert_eq!(t.base.range(ba).filter(|&q| t.base.entry(q).0 == "八").count(), 2, "premise: 八 is listed twice under ㄅㄚ");
    assert_eq!(p.ents.iter().filter(|e| e.rd as usize == rd_of(ba) && t.base.word_by_wix(e.wix) == "八").count(), 2, "and has two entries");
    assert!(p.rd.iter().all(|&r| !names(r).contains('ˇ') || names(r) == "ㄉㄚˇ"), "the two readings with the bare tone are left out");
    assert_eq!(p.rd.len() + 2, t.base.reading_count());
    assert!(p.ents.iter().any(|e| e.wid == u32::MAX) && p.ents.iter().any(|e| e.wid != u32::MAX), "words the model has and words it lacks");
    assert!(p.keys.iter().any(|k| k.0.len() == 2) && p.keys.len() >= 5);

    // In memory: the image loads, reads like the built index, and writes back the same bytes.
    let loaded = t.load(t.image.clone()).unwrap();
    assert_eq!(loaded.source(), "mmap");
    t.built.same_as(&loaded).unwrap();
    assert_eq!(encode(&loaded, &Bind::of(&t.base, &t.lm, &t.capped), TOOL_FIXED), t.image, "serialize(load(f)) == f");
    assert_eq!(p.image(&Bind::of(&t.base, &t.lm, &t.capped)), t.image, "the tables written from the heap are the same bytes");
    queries(&t, loaded);

    // From a file, through the engine's own entry: mapped, a view as long as the section.
    let path = t.dir.join(FILE);
    crate::lexbin::write_atomic(&path, &t.image).unwrap();
    let mapped = open(&path, t.base.clone(), &t.lm, &t.capped).unwrap();
    let Ents::Mapped { n, .. } = mapped.tables().0 else { panic!("a mapped index reads its entries from the image") };
    assert_eq!(*n, seg(&t.image, SEG_ENTS).1 / ENT_BYTES);
    t.built.same_as(&mapped).unwrap();
    let capped = capped_of(&t.base, &t.dir, &t.lm);
    crate::engine::attach_predidx(&t.base, &capped, &t.dir, &t.lm).unwrap();
    assert_eq!(capped.index().map(|i| i.source()), Some("mmap"));

    // A lexicon built from the text with the file there: refused, not skipped.
    let text = Arc::new(crate::engine::load_lexicon_core_text(&t.dir, true).unwrap());
    let text_capped = capped_of(&text, &t.dir, &t.lm);
    assert_eq!(crate::engine::attach_predidx(&text, &text_capped, &t.dir, &t.lm), Err(PredidxError::LexiconNotMapped));
    assert!(text_capped.index().is_none());

    // No file: nothing attached, the index is built on first use. A dangling link of that name is a file that cannot be opened.
    std::fs::remove_file(&path).unwrap();
    let capped = capped_of(&t.base, &t.dir, &t.lm);
    crate::engine::attach_predidx(&t.base, &capped, &t.dir, &t.lm).unwrap();
    assert!(capped.index().is_none());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.dir.join("no-such.sjpi"), &path).unwrap();
        assert_eq!(crate::engine::attach_predidx(&t.base, &capped, &t.dir, &t.lm), Err(PredidxError::Io), "a dangling link");
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::write(&path, b"").unwrap();
    assert_eq!(crate::engine::attach_predidx(&t.base, &capped, &t.dir, &t.lm), Err(PredidxError::Size), "an empty file");
}

#[test]
fn container_hash_and_binding_cases() {
    use PredidxError as E;
    let t = toy("container");
    assert_eq!(t.raw(|b| b.truncate(HEADER_LEN - 1)), Some(E::Size));
    assert_eq!(t.raw(|b| b[0] = b'X'), Some(E::Magic));
    assert_eq!(t.raw(|b| put32(b, 8, VERSION + 1)), Some(E::Version));
    assert_eq!(t.raw(|b| b[TOOL_AT] = 1), Some(E::Header), "a control character in the tool string");
    assert_eq!(t.raw(|b| b[TOOL_AT + TOOL_MAX - 1] = b'x'), Some(E::Header), "a byte after the tool string");
    assert_eq!(t.raw(|b| put32(b, 12, TOOL_MAX as u32 + 1)), Some(E::Header), "a tool string longer than its field");
    assert_eq!(t.raw(|b| put32(b, CEIL_AT, 2)), Some(E::Header), "an unseen-ceiling field that is neither 0 nor 1");
    // The layout: each section where the one before ends (rounded up to 8), zero padding, the last one ending the file.
    assert_eq!(t.raw(|b| { let v = seg(b, 1).0 as u64 + 8; put64(b, SEGS_AT + 16, v) }), Some(E::Layout), "a section not where the last one ends");
    assert_eq!(t.raw(|b| { let v = seg(b, 0).1 as u64 + 4; put64(b, SEGS_AT + 8, v) }), Some(E::Layout), "a length that is no whole number of entries");
    assert_eq!(t.raw(|b| put64(b, SEGS_AT + 4 * 16 + 8, u64::MAX - 3)), Some(E::Layout), "a length that overflows");
    let odd = (0..NSEG - 1).find(|&i| seg(&t.image, i).1 % 8 != 0).expect("premise: a section followed by padding");
    assert_eq!(t.raw(|b| { let at = seg(b, odd).0 + seg(b, odd).1; b[at] = 1 }), Some(E::Layout), "a nonzero padding byte");
    assert_eq!(t.raw(|b| b.extend([0; 8])), Some(E::Layout), "bytes after the last section");
    assert_eq!(t.raw(|b| b.truncate(b.len() - 4)), Some(E::Layout), "the last section cut short");
    // The hash guards the whole file, the header too.
    for at in [HEADER_LEN + 3, LM_HASH_AT, t.image.len() - 1] {
        let mut b = t.image.clone();
        b[at] ^= 0x10;
        assert_eq!(t.load(b).err(), Some(E::Hash), "byte {at} changed, the hash not recomputed");
    }
    // The binding, one kind per field (the hash recomputed).
    assert_eq!(t.raw(|b| put32(b, DERIVE_AT, DERIVE_VERSION + 1)), Some(E::DeriveVersion));
    assert_eq!(t.raw(|b| put32(b, CEIL_AT, 1)), Some(E::UnseenCeil), "built with an unseen ceiling");
    assert_eq!(t.raw(|b| b[LEX_HASH_AT..LEX_HASH_AT + 32].fill(0)), Some(E::ZeroLexHash));
    assert_eq!(t.raw(|b| b[LEX_HASH_AT] ^= 1), Some(E::LexHash));
    assert_eq!(t.raw(|b| b[LM_HASH_AT + 31] ^= 1), Some(E::LmHash));
    assert_eq!(t.raw(|b| b[CAP_HASH_AT + 7] ^= 1), Some(E::CapBits));
    // The same fields against what another run loaded.
    let image = || Arc::new(Image::Owned(t.image.clone().into_boxed_slice()));
    let text = Arc::new(crate::engine::load_lexicon_core_text(&t.dir, true).unwrap());
    assert_eq!(load(image(), text.clone(), &t.lm, &capped_of(&text, &t.dir, &t.lm)).err(), Some(E::LexiconNotMapped), "a lexicon built from the text");
    let other_dir = write_dir("container-other", &format!("{BASE}ㄆㄚ 怕 -3\n"));
    let other = mapped_base(&other_dir);
    assert_eq!(load(image(), other.clone(), &t.lm, &capped_of(&other, &other_dir, &t.lm)).err(), Some(E::LexHash), "another lexicon file");
    std::fs::remove_dir_all(&other_dir).unwrap();
    let lm2 = toy_lm_with(3);
    assert_eq!(load(image(), t.base.clone(), &lm2, &capped_of(&t.base, &t.dir, &lm2)).err(), Some(E::LmHash), "another model");
    // The capping bits: the engine's streamed cap and the cap built from the files' text are the same bits; one more overlay word (what the
    // evaluation CLI's --extra-overlay adds) is not, and neither is an unseen ceiling.
    let demote = crate::lm::Demote::parse("").unwrap();
    let overlay = crate::engine::capping_overlay(&t.dir, "").unwrap();
    let same = CappedCore::build(&t.base, &overlay, "", &t.lm, Some(&demote), None);
    assert_eq!(same.cap_bits_sha256(), t.capped.cap_bits_sha256());
    assert!(load(image(), t.base.clone(), &t.lm, &same).is_ok());
    let extra = CappedCore::build(&t.base, &format!("{overlay}ㄅㄚ\t巴\t-3\tx\n"), "", &t.lm, Some(&demote), None);
    assert_eq!(load(image(), t.base.clone(), &t.lm, &extra).err(), Some(E::CapBits), "an extra overlay word");
    let ceil = CappedCore::build(&t.base, &overlay, "", &t.lm, Some(&demote), Some(0.5));
    assert_eq!(load(image(), t.base.clone(), &t.lm, &ceil).err(), Some(E::UnseenCeil), "this run has an unseen ceiling");
}

/// The serialization the capping bits are hashed in is fixed: tag, length, words, for the three vectors in order.
#[test]
fn the_capping_bits_hash_of_fixed_vectors() {
    let bytes = crate::lm::cap_bits_bytes(&[1, 0x8000_0000_0000_0000], &[], &[5]);
    let mut want = vec![1u8, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80];
    want.extend([2u8, 0, 0, 0, 0, 0, 0, 0, 0]);
    want.extend([3u8, 1, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(bytes, want);
    assert_eq!(crate::eval::sha256_hex(&bytes), "4f1ce07dcaa226e4ba86d977e1cefe33f7600c5d5f6c90563f986f5c98396460");
}

#[test]
fn rd_to_lex_cases() {
    use PredidxError as E;
    let t = toy("rd");
    let n = t.base.reading_count() as u32;
    let bare = (0..n).find(|&r| t.base.reading_syllables(r as usize) == ["ˇ"]).unwrap();
    assert_eq!(t.case(|p| p.rd[0] = n), Some(E::RdRange));
    assert_eq!(t.case(|p| p.rd[0] = bare), Some(E::RdSyllable), "a reading that is a bare tone");
    assert_eq!(t.case(|p| p.rd.swap(0, 1)), Some(E::RdOrder));
    assert_eq!(t.case(|p| p.rd[1] = p.rd[0]), Some(E::RdOrder), "a reading twice");
    assert_eq!(t.case(|p| { p.rd.pop(); }), Some(E::RdCount), "one reading short");
}

#[test]
fn entry_cases() {
    use PredidxError as E;
    let t = toy("ents");
    let p = Parts::of(&t.built);
    let (n_rd, n_words, last) = (p.rd.len() as u32, t.base.core_word_count() as u32, p.ents.len() - 1);
    assert_eq!(t.case(|p| p.ents[last].rd = n_rd), Some(E::EntReading));
    assert_eq!(t.case(|p| p.ents[last].wix = n_words), Some(E::EntWord));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(t.case(|p| p.ents[0].lp = bad), Some(E::EntScore));
    }
    assert_eq!(t.case(|p| p.ents[0].wlen = 0), Some(E::EntWordLen));
    assert_eq!(t.case(|p| p.ents[0].wlen += 1), Some(E::EntWordLen), "not the reading's syllable count");
    assert!(p.ents[0].lp > p.ents[last].lp, "premise: the first and the last entry differ in score");
    assert_eq!(t.case(|p| p.ents.swap(0, last)), Some(E::EntOrder));
    // A model id that is another word's, and one for a word the model lacks.
    let seen = p.ents.iter().position(|e| e.wid != u32::MAX).unwrap();
    let unseen = p.ents.iter().position(|e| e.wid == u32::MAX).unwrap();
    let other = p.ents.iter().map(|e| e.wid).find(|&w| w != u32::MAX && w != p.ents[seen].wid).unwrap();
    assert_eq!(t.case(|p| p.ents[seen].wid = other), Some(E::EntModelId), "another legal model id");
    assert_eq!(t.case(|p| p.ents[seen].wid = u32::MAX), Some(E::EntModelId));
    assert_eq!(t.case(|p| p.ents[unseen].wid = other), Some(E::EntModelId));
    // Another word under the reading (its model id given too, the order kept): not the words the lexicon lists there.
    let lone = (1..last).find(|&i| p.ents[i - 1].lp > p.ents[i].lp && p.ents[i].lp > p.ents[i + 1].lp).expect("premise: an entry that ties with neither neighbour");
    let word = (p.ents[lone].wix + 1) % n_words;
    let wid = t.lm.word_id(t.base.word_by_wix(word)).unwrap_or(u32::MAX);
    assert_eq!(t.case(|p| (p.ents[lone].wix, p.ents[lone].wid) = (word, wid)), Some(E::EntWords));
    // The same in a reading with several entries (as many words as the lexicon lists, one of them another word).
    let multi = (1..last)
        .find(|&i| p.ents[i - 1].lp > p.ents[i].lp && p.ents[i].lp > p.ents[i + 1].lp && p.ents.iter().filter(|e| e.rd == p.ents[i].rd).count() > 1)
        .expect("premise: such an entry in a reading with several");
    let word = (0..n_words).find(|&w| p.ents.iter().all(|e| e.rd != p.ents[multi].rd || e.wix != w)).expect("premise: a word the reading lacks");
    let wid = t.lm.word_id(t.base.word_by_wix(word)).unwrap_or(u32::MAX);
    assert_eq!(t.case(|p| (p.ents[multi].wix, p.ents[multi].wid) = (word, wid)), Some(E::EntWords));
    // Every entry the same word, everything else by the rules: refused by the same check (and at once: see the shipped data's test).
    let w0 = p.ents[0].wix;
    let wid0 = p.ents[0].wid;
    assert_eq!(t.case(|p| p.ents.iter_mut().for_each(|e| (e.wix, e.wid) = (w0, wid0))), Some(E::EntWords));
    // An entry of a repeated row dropped (the buckets left as they are): the reading no longer lists the word twice.
    assert_eq!(t.case(|p| { p.ents.pop(); }), Some(E::EntWords), "an entry short");
}

/// `Lm::word_ids` is `Lm::word_id` word by word, whatever the order of the words: ascending (the lexicon's words by number, one walk),
/// descending, repeated, the markers, words the model lacks.
#[test]
fn word_ids_are_word_id_of_each_word() {
    let t = toy("wids");
    let by_wix: Vec<&str> = (0..t.base.core_word_count() as u32).map(|w| t.base.word_by_wix(w)).collect();
    assert!(by_wix.windows(2).all(|p| p[0].as_bytes() < p[1].as_bytes()), "premise: the lexicon's words ascend with their numbers");
    let mut rev = by_wix.clone();
    rev.reverse();
    let mixed = ["馬", "", "<s>", "八", "八", "</s>", "的", "不在", "\u{10ffff}", "大", "<", "馬"];
    for words in [&by_wix[..], &rev[..], &mixed[..], &[][..]] {
        let want: Vec<u32> = words.iter().map(|w| t.lm.word_id(w).unwrap_or(u32::MAX)).collect();
        assert_eq!(t.lm.word_ids(words.iter().copied()), want, "{words:?}");
    }
    assert!(t.lm.word_ids(by_wix.iter().copied()).iter().any(|&i| i != u32::MAX), "premise: the model has some of the words");
}

#[test]
fn prefix_and_bucket_cases() {
    use PredidxError as E;
    let t = toy("prefix");
    let p = Parts::of(&t.built);
    let n = p.ents.len() as u32;
    let first_of = |e: &Ent| t.base.reading_syllables(p.rd[e.rd as usize] as usize)[0].to_string();
    assert_eq!(t.case(|p| p.keys = vec![(Vec::new(), Vec::new()); MAX_KEYS]), Some(E::PrefixCount));
    // The pools are tiled by the keys in order.
    let tab = seg(&t.image, SEG_KEY_TAB).0;
    assert_eq!(t.raw(|b| { let v = le32(b, tab + 16) + 1; put32(b, tab + 16, v) }), Some(E::PrefixLayout), "a key that does not start where the last one ends");
    assert_eq!(t.raw(|b| { let v = le32(b, tab + 16 + 8) + 1; put32(b, tab + 16 + 8, v) }), Some(E::PrefixLayout), "a bucket that does not start where the last one ends");
    assert_eq!(t.raw(|b| put32(b, tab + 4, u32::MAX)), Some(E::PrefixLayout), "a key longer than the pool");
    assert_eq!(t.raw(|b| put32(b, tab + 12, u32::MAX)), Some(E::PrefixLayout), "a bucket longer than the pool");
    assert_eq!(t.case(|p| p.tail_chars.push('ㄅ' as u32)), Some(E::PrefixLayout), "characters after the last key");
    assert_eq!(t.case(|p| p.tail_pos.push(0)), Some(E::PrefixLayout), "positions after the last bucket");
    // The keys.
    assert_eq!(t.case(|p| p.keys.insert(0, (Vec::new(), vec![0]))), Some(E::PrefixKeyLen), "an empty key");
    assert_eq!(t.case(|p| p.keys.push((vec!['ㄅ' as u32; MAX_KEY_CHARS + 1], vec![0]))), Some(E::PrefixKeyLen), "a key of 33 characters");
    assert_eq!(t.case(|p| p.keys.push((vec![0xD800], vec![0]))), Some(E::PrefixKeyChar), "a surrogate");
    assert_eq!(t.case(|p| p.keys.push((vec![0x11_0000], vec![0]))), Some(E::PrefixKeyChar), "past the last code point");
    assert_eq!(t.case(|p| p.keys.swap(0, 1)), Some(E::PrefixOrder));
    assert_eq!(t.case(|p| { let k = p.keys[0].clone(); p.keys.insert(1, k); }), Some(E::PrefixOrder), "a key twice");
    // The buckets.
    assert_eq!(t.case(|p| p.keys[0].1.clear()), Some(E::BucketEmpty));
    assert_eq!(t.case(|p| p.keys.last_mut().unwrap().1.push(n)), Some(E::BucketRange));
    assert_eq!(t.case(|p| { let b = &mut p.keys[0].1; b.push(*b.last().unwrap()); }), Some(E::BucketOrder), "a position twice");
    assert!(p.keys[0].1.len() >= 2, "premise: the first bucket has two entries");
    assert_eq!(t.case(|p| p.keys[0].1.swap(0, 1)), Some(E::BucketOrder));
    // One entry too many, of another syllable (in order, so only the membership is wrong).
    let stranger = p.ents.iter().position(|e| first_of(e).starts_with('ㄇ')).unwrap() as u32;
    assert_eq!(t.case(|p| { let b = &mut p.key("ㄅ").1; b.push(stranger); b.sort_unstable(); b.dedup(); }), Some(E::BucketMember));
    // One entry short; a prefix between two others missing; the full syllable's key missing: each leaves the total short.
    assert_eq!(t.case(|p| { p.key("ㄅㄚ").1.pop(); }), Some(E::BucketTotal), "a bucket one entry short");
    assert_eq!(t.case(|p| p.keys.retain(|k| k.0 != ['ㄅ' as u32])), Some(E::BucketTotal), "ㄅㄚ without ㄅ");
    assert_eq!(t.case(|p| p.keys.retain(|k| k.0 != ['ㄅ' as u32, 'ㄚ' as u32])), Some(E::BucketTotal), "ㄅ without ㄅㄚ");
    assert_eq!(t.case(|_| ()), None, "the unchanged tables load");
}

/// The values of a mapped table compare as numbers. 1 and 256 are `01 00 00 00` and `00 01 00 00` in the file: as bytes the second sorts
/// first. A reading key (`KeyIds`), a mapped `u32` table and the prefix lookup all order them 1 before 256.
#[test]
fn little_endian_views_compare_by_number() {
    let bytes: Vec<u8> = [1u32, 256].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert!(bytes[..4] > bytes[4..], "premise: as bytes, 1 sorts after 256");
    let (one, big) = (crate::KeyIds::of(&bytes[..4]), crate::KeyIds::of(&bytes[4..]));
    assert!(one < big && one.cmp_ids(&[256]).is_lt() && big.cmp_ids(&[1]).is_gt() && one.cmp_ids(&[1]).is_eq());
    assert_eq!(crate::KeyIds::of(&bytes).iter().collect::<Vec<_>>(), [1, 256]);
    // A prefix table read from little-endian bytes, with the keys U+0001 and U+0100 in that (numeric) order.
    let image = |v: &[u32]| Arc::new(Image::Owned(v.iter().flat_map(|x| x.to_le_bytes()).collect()));
    let table = |v: &[u32]| U32s::Mapped { image: image(v), off: 0, n: v.len() };
    let p = Prefixes { chars: table(&[1, 256]), tab: table(&[0, 1, 0, 1, 1, 1, 1, 1]), pos: table(&[7, 9]) };
    assert_eq!(p.get(&['\u{1}']).map(|b| b.iter().collect::<Vec<_>>()), Some(vec![7]));
    assert_eq!(p.get(&['\u{100}']).map(|b| b.iter().collect::<Vec<_>>()), Some(vec![9]));
    assert!(p.get(&['\u{2}']).is_none());
    assert!(p.key(0).iter().cmp(p.key(1).iter()).is_lt());
}

/// xorshift64*: a fixed seed, the same mutations every run.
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

/// 2,000 images with one to three random bits changed (the hash recomputed): each is refused, or loads into an index that answers the
/// queries. Every image (load, the tables built at load time, the queries) is handled on another thread and this one waits at most 5 s for it:
/// a loop that does not end, or a panic, fails the test.
#[test]
fn random_mutations_are_refused_or_safe_within_the_time_limit() {
    let (tx, rx) = std::sync::mpsc::channel::<(bool, bool)>();
    let worker = std::thread::spawn(move || {
        let t = toy("random");
        let mut rng = Rng(0x5eed_5a91_0001);
        for _ in 0..2000 {
            let mut b = t.image.clone();
            for _ in 0..1 + rng.below(3) {
                let i = rng.below(b.len());
                b[i] ^= 1 << rng.below(8);
            }
            rehash(&mut b);
            let changed = b != t.image;
            let accepted = match t.load(b) {
                Ok(core) => {
                    queries(&t, core);
                    true
                }
                Err(_) => false,
            };
            if tx.send((accepted, changed)).is_err() {
                return;
            }
        }
    });
    // The first answer also covers building the small folder.
    let (mut accepted, mut changed) = (0, 0);
    for i in 0..2000 {
        let (a, c) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_else(|e| panic!("mutation {i}: no answer within 5 s ({e:?}: a loop that does not end, or a panic)"));
        accepted += a as usize;
        changed += (a && c) as usize;
    }
    worker.join().unwrap();
    println!("predidx random mutations: 2000 tried, {accepted} accepted, {changed} of them changed");
    assert!(accepted < 2000, "most mutations are refused");
}

/// The derivation is pinned: the image of the fixed input (the small lexicon, the model made here, a fixed tool string) is these bytes. A
/// change to how the tables are derived or laid out moves this hash; then `DERIVE_VERSION` goes up by one with it (and files of the old
/// version are refused). Built twice, the same bytes.
#[test]
fn the_fixed_input_builds_the_pinned_image() {
    let t = toy("pinned");
    let image = build_image_with(&t.dir, &t.lm, TOOL_FIXED).unwrap();
    assert_eq!(image, build_image_with(&t.dir, &t.lm, TOOL_FIXED).unwrap(), "two builds, the same bytes");
    assert_eq!(image, t.image);
    // The scores are log10 of counts: pinned where the other float goldens are made (macOS); elsewhere the last bit is the platform's.
    if cfg!(target_os = "macos") {
        assert_eq!((DERIVE_VERSION, crate::eval::sha256_hex(&image).as_str()), (1, "c296b646c1e70a5db33ebca04cb6f98c000d58a9050092ed23c2ec71a2e50aed"), "the derivation changed: add one to DERIVE_VERSION and pin the new hash");
    }
    // Without the lexicon file there is nothing to bind to.
    std::fs::remove_file(t.dir.join(crate::engine::LEXICON_BIN_FILE)).unwrap();
    assert!(build_image_with(&t.dir, &t.lm, TOOL_FIXED).unwrap_err().starts_with("no lexicon-core.sjlx in "));
}

// ---- the shipped data ----

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// A data folder of links to data/lexicon's files plus its `lexicon-core.sjlx` (the image never goes into data/lexicon itself).
#[cfg(unix)]
fn shipped_dir(name: &str) -> PathBuf {
    let (dir, d) = (root().join("data/lexicon"), scratch(name));
    for e in std::fs::read_dir(&dir).unwrap() {
        let e = e.unwrap();
        std::os::unix::fs::symlink(e.path(), d.join(e.file_name())).unwrap();
    }
    let bin = d.join(crate::engine::LEXICON_BIN_FILE);
    let _ = std::fs::remove_file(&bin);
    let _ = std::fs::remove_file(d.join(FILE));
    crate::lexbin::write_atomic(&bin, &crate::lexbin::build_image(&dir).unwrap()).unwrap();
    d
}

/// docs/spec/prediction-index-binary.md §7: the shipped index built and mapped from its image are the same, field by field; the image is built
/// the same twice; the mapped entries are a view as long as the section; every entry given one word is refused within 5 s.
#[cfg(unix)]
#[test]
#[cfg_attr(debug_assertions, ignore = "builds the shipped lexicon and index: the release core job and make test-rust run it")]
fn the_shipped_index_mapped_equals_the_index_built() {
    let d = shipped_dir("shipped");
    let lm_path = root().join("data/lm/bigram.sjlm");
    let lm = Lm::load(&lm_path).expect("data/lm/bigram.sjlm and classes.sjc are required");
    let base = mapped_base(&d);
    let demote = crate::lm::Demote::parse(&std::fs::read_to_string(d.join("demote.tsv")).unwrap()).unwrap();
    let capped = crate::engine::capped_core_streamed(&base, &d, &lm, Some(&demote)).unwrap();
    let built = capped.index_core(base.clone(), &lm);
    let by_wix = || (0..base.core_word_count() as u32).map(|w| base.word_by_wix(w));
    assert_eq!(lm.word_ids(by_wix()), by_wix().map(|w| lm.word_id(w).unwrap_or(u32::MAX)).collect::<Vec<u32>>(), "the one walk gives every word its model id");
    let image = build_image(&d, &lm_path).unwrap();
    assert_eq!(image, encode(&built, &Bind::of(&base, &lm, &capped), TOOL), "two builds, the same bytes");
    println!("predidx: the shipped image is {} bytes", image.len());
    for (name, (off, len)) in ["ents", "rd_to_lex", "key_chars", "key_tab", "buckets"].iter().zip(container(&image).unwrap()) {
        println!("predidx: section {name} at {off}, {len} bytes");
    }
    assert!((image.len() as u64) * 2 <= MAX_FILE, "the cap stays at least twice the shipped file");
    let path = d.join(FILE);
    crate::lexbin::write_atomic(&path, &image).unwrap();
    let start = std::time::Instant::now();
    let mapped = open(&path, base.clone(), &lm, &capped).unwrap();
    println!("predidx: the shipped file opened and checked in {:?}", start.elapsed());
    let Ents::Mapped { n, .. } = mapped.tables().0 else { panic!("a mapped index reads its entries from the image") };
    assert_eq!(*n, seg(&image, SEG_ENTS).1 / ENT_BYTES);
    assert_eq!(mapped.source(), "mmap");
    built.same_as(&mapped).unwrap();
    drop(mapped);
    // Every entry one word (its model id with it; score, length, reading and so the order untouched), the hash recomputed: on another
    // thread, refused within 5 s.
    let mut p = Parts::of(&built);
    let (w0, wid0) = (p.ents[0].wix, p.ents[0].wid);
    p.ents.iter_mut().for_each(|e| (e.wix, e.wid) = (w0, wid0));
    let bad = p.image(&Bind::of(&base, &lm, &capped));
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = tx.send(load(Arc::new(Image::Owned(bad.into_boxed_slice())), base, &lm, &capped).err());
    });
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).expect("an answer within 5 s"), Some(PredidxError::EntWords));
    worker.join().unwrap();
    std::fs::remove_dir_all(&d).unwrap();
}

/// The engine over a data folder with both files: `load_lm` maps the index (`predidx_source`), with the demote switch off and with an empty
/// demote table too; an engine built from its shared parts reports the same source; a refused file fails `load_lm` with its kind kept
/// (`predidx_error`), and without the file the tables are built as before.
#[cfg(unix)]
#[test]
#[cfg_attr(debug_assertions, ignore = "loads the shipped lexicon and model several times: the release core job and make test-rust run it")]
fn the_engine_maps_the_file_of_its_data_folder_or_fails_the_load() {
    use crate::engine::{Engine, Layout};
    let d = shipped_dir("engine");
    let lm_path = root().join("data/lm/bigram.sjlm");
    let (path, lex_bin) = (d.join(FILE), d.join(crate::engine::LEXICON_BIN_FILE));
    let image = build_image(&d, &lm_path).unwrap();
    crate::lexbin::write_atomic(&path, &image).unwrap();
    let loaded = |demote: bool| {
        let mut e = Engine::new(&d, Layout::Standard).unwrap();
        e.set_demote(demote).unwrap();
        let r = e.load_lm(&lm_path);
        (r, e)
    };
    let (r, e) = loaded(true);
    r.unwrap();
    assert_eq!((e.lexicon_source(), e.predidx_source(), e.predidx_error()), ("mmap", "mmap", None));
    let shared = Engine::new_shared(&e.share().unwrap(), Layout::Standard, Some((&root().join("data/packs"), 29))).unwrap();
    assert_eq!(shared.predidx_source(), "mmap", "an engine built from shared parts keeps the source");
    drop((shared, e));
    let (r, e) = loaded(false);
    r.unwrap();
    assert_eq!(e.predidx_source(), "mmap", "the demote switch off");
    drop(e);
    // An empty demote table.
    std::fs::remove_file(d.join("demote.tsv")).unwrap();
    std::fs::write(d.join("demote.tsv"), "").unwrap();
    let (r, e) = loaded(true);
    r.unwrap();
    assert_eq!(e.predidx_source(), "mmap", "an empty demote.tsv");
    drop(e);
    // A damaged file, a dangling link: the load fails and says why.
    let mut bad = image.clone();
    let at = bad.len() / 2;
    bad[at] ^= 1;
    crate::lexbin::write_atomic(&path, &bad).unwrap();
    let (r, e) = loaded(true);
    assert_eq!((r, e.predidx_error()), (Err(crate::engine::EngineError::LoadFailed), Some(PredidxError::Hash)));
    drop(e);
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(d.join("no-such.sjpi"), &path).unwrap();
    let (r, e) = loaded(true);
    assert_eq!((r, e.predidx_error()), (Err(crate::engine::EngineError::LoadFailed), Some(PredidxError::Io)));
    drop(e);
    std::fs::remove_file(&path).unwrap();
    // The lexicon built from the text with the file there: refused.
    crate::lexbin::write_atomic(&path, &image).unwrap();
    std::fs::remove_file(&lex_bin).unwrap();
    let (r, e) = loaded(true);
    assert_eq!((e.lexicon_source(), r, e.predidx_error()), ("text", Err(crate::engine::EngineError::LoadFailed), Some(PredidxError::LexiconNotMapped)));
    drop(e);
    // Neither file: built as before.
    std::fs::remove_file(&path).unwrap();
    let (r, e) = loaded(true);
    r.unwrap();
    assert_eq!((e.lexicon_source(), e.predidx_source(), e.predidx_error()), ("text", "text", None));
    drop(e);
    std::fs::remove_dir_all(&d).unwrap();
}
