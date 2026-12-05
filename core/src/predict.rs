//! V3 core (docs/spec/prediction.md §2): successor-first prediction candidates for typed zhuyin keys.
//! Port of reference/proto/predict.py (units, compatibility, Index) and predict3.py (reference, order_s);
//! the Python code is ground truth, scores come from `Lm::word` unchanged.

use crate::digits::DigitTable;
use crate::english_next::Followers;
use crate::lm::{CappedLexicon, Lm, Scoring};
use crate::predidx::Image;
use crate::{KeyIds, Lexicon};
use std::sync::Arc;
use std::collections::{HashMap, HashSet};
use std::cmp::Ordering;

const TONES: [char; 4] = ['ˊ', 'ˇ', 'ˋ', '˙'];

/// One typed syllable slot: zhuyin characters, whether a tone key closed it, and that tone (None: first tone).
#[derive(Clone, PartialEq)]
pub struct Unit {
    pub chars: Vec<char>,
    pub done: bool,
    pub tone: Option<char>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Prefix reading only.
    P,
    /// Union of the prefix and the abbreviation reading.
    PA,
}

/// predict.py `units_of`: a tone key (space is the first tone) completes the open unit; the next character opens a new one.
pub fn units_of(keys: &str) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::new();
    for k in keys.chars() {
        let open = out.last_mut().filter(|u| !u.done);
        if k == ' ' || TONES.contains(&k) {
            if let Some(u) = open {
                (u.done, u.tone) = (true, (k != ' ').then_some(k));
            }
        } else if let Some(u) = open {
            u.chars.push(k);
        } else {
            out.push(Unit { chars: vec![k], done: false, tone: None });
        }
    }
    out
}

/// Golden text of a unit sequence: space-separated `chars/done(0|1)/tone`.
pub fn units_str(units: &[Unit]) -> String {
    let one = |u: &Unit| format!("{}/{}/{}", u.chars.iter().collect::<String>(), u.done as u8, u.tone.map_or(String::new(), String::from));
    units.iter().map(one).collect::<Vec<_>>().join(" ")
}

pub fn parse_units(s: &str) -> Option<Vec<Unit>> {
    s.split(' ')
        .map(|t| {
            let mut p = t.split('/');
            let (c, d, tone) = (p.next()?, p.next()?, p.next()?);
            let done = match d {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            Some(Unit { chars: c.chars().collect(), done, tone: tone.chars().next() })
        })
        .collect()
}

#[derive(PartialEq, Debug)]
pub(crate) struct Syl {
    pub(crate) chars: Vec<char>,
    tone: Option<char>,
}

/// predict.py `parse_syl`; a syllable without zhuyin characters is None.
pub(crate) fn parse_syl(s: &str) -> Option<Syl> {
    let mut chars: Vec<char> = s.chars().collect();
    let tone = if chars.last().is_some_and(|c| TONES.contains(c)) {
        chars.pop()
    } else if chars.first() == Some(&'˙') {
        Some(chars.remove(0))
    } else {
        None
    };
    (!chars.is_empty()).then_some(Syl { chars, tone })
}

/// A completed unit for a typed syllable text such as `ㄋㄧˇ` or `˙ㄅㄚ`; None when it has no zhuyin character.
pub fn unit_of_syllable(s: &str) -> Option<Unit> {
    parse_syl(s).map(|y| Unit { chars: y.chars, done: true, tone: y.tone })
}

fn unit_ok(u: &Unit, s: &Syl) -> bool {
    if u.done {
        s.chars == u.chars && s.tone == u.tone
    } else {
        s.chars.starts_with(&u.chars)
    }
}

/// Whether `predict` in `mode` could return a word read `reading` for `units`: a cheap string test on the first
/// syllable first, then the same compatibility test as the scan (the prefix reading, and in `PA` the abbreviation
/// reading, `compat_prefix` / `compat_abbr`). Never false for a reading `predict` would return.
pub fn reading_matches_in(units: &[Unit], reading: &[String], mode: Mode) -> bool {
    let Some(first) = units.first() else { return false };
    // Runs per learned record and start (up to 50,000 records): compare chars, allocate nothing.
    if reading.len() < units.len()
        || !first.chars.iter().copied().eq(reading[0].trim_start_matches('˙').chars().take(first.chars.len()))
    {
        return false;
    }
    let Some((_, init)) = units.split_last() else { return false };
    let abbr = mode == Mode::PA && reading.len() == units.len() && units.iter().all(|u| !u.done);
    (abbr || init.iter().all(|u| u.done)) && units.iter().zip(reading).all(|(u, y)| parse_syl(y).is_some_and(|s| unit_ok(u, &s)))
}

/// A syllable's zhuyin characters and tone, looked up by the lexicon's syllable id.
fn syl_in<'a>(core: &'a [Option<Syl>], layer: &'a [Option<Syl>], s: u32) -> Option<&'a Syl> {
    if (s as usize) < core.len() { core[s as usize].as_ref() } else { layer[s as usize - core.len()].as_ref() }
}

/// `syl` is the index's syllable table (`Index::syl`); an index only lists readings without a zhuyin-less syllable, so every slot a reading names is `Some`.
fn compat_prefix<'a>(units: &[Unit], syls: KeyIds, syl: impl Fn(u32) -> Option<&'a Syl>) -> bool {
    let Some((_, init)) = units.split_last() else { return false };
    syls.len() >= units.len() && init.iter().all(|u| u.done) && units.iter().zip(syls.iter()).all(|(u, s)| syl(s).is_some_and(|y| unit_ok(u, y)))
}

fn compat_abbr<'a>(units: &[Unit], syls: KeyIds, syl: impl Fn(u32) -> Option<&'a Syl>) -> bool {
    !units.is_empty() && syls.len() == units.len() && units.iter().all(|u| !u.done) && units.iter().zip(syls.iter()).all(|(u, s)| syl(s).is_some_and(|y| unit_ok(u, y)))
}

/// One lexicon entry of the index, 24 bytes with no padding on 32-bit and 64-bit targets (all fields are full `f64`/`u32`, nothing is packed).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Ent {
    pub(crate) lp: f64,
    /// Id in the language model (u32::MAX: not in it).
    pub(crate) wid: u32,
    /// The word's dense id, `Lexicon::find_wix` (equal for equal words): in the core's part also its sort rank, the core's `by_word` being
    /// sorted by the word's bytes. The layer's words are numbered after the core's and are not in byte order across the two parts.
    pub(crate) wix: u32,
    /// Reading number in the entry's part; a part numbers its readings in the order of their `-`-joined text, so it is also the reading's sort
    /// rank inside the part (`rd_to_lex` maps it back).
    pub(crate) rd: u32,
    pub(crate) wlen: u32,
}
const _: () = assert!(std::mem::size_of::<Ent>() == 24 && std::mem::align_of::<Ent>() == 8);
/// An entry's bytes in `predidx-core.sjpi` (docs/spec/prediction-index-binary.md §3): `lp` (f64 bits), `wid`, `wix`, `rd`, `wlen`, little-endian.
pub(crate) const ENT_BYTES: usize = 24;

impl Ent {
    pub(crate) fn to_le(self) -> [u8; ENT_BYTES] {
        let mut b = [0; ENT_BYTES];
        b[..8].copy_from_slice(&self.lp.to_bits().to_le_bytes());
        for (i, v) in [self.wid, self.wix, self.rd, self.wlen].into_iter().enumerate() {
            b[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    #[inline]
    fn from_le(b: &[u8; ENT_BYTES]) -> Ent {
        let u = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        Ent { lp: f64::from_bits(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])), wid: u(8), wix: u(12), rd: u(16), wlen: u(20) }
    }
}

/// The index order of two entries of one part: (-lp, word length, reading, word). Shared by the build (the sort) and by the check of a mapped file.
pub(crate) fn ent_order(a: &Ent, b: &Ent) -> Ordering {
    b.lp.partial_cmp(&a.lp).unwrap_or(Ordering::Equal).then(a.wlen.cmp(&b.wlen)).then(a.rd.cmp(&b.rd)).then(a.wix.cmp(&b.wix))
}

/// The entries of the core's part: built on the heap, or the `ents` section of a mapped `predidx-core.sjpi`, each entry decoded little-endian
/// where it is read (no `unsafe`, no reinterpreted slice). The mapped arm holds the image and takes its slice at every access.
pub(crate) enum Ents {
    Built(Vec<Ent>),
    Mapped { image: Arc<Image>, off: usize, n: usize },
}

impl Ents {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            Ents::Built(v) => v.len(),
            Ents::Mapped { n, .. } => *n,
        }
    }
    /// Entry `i`; panics past the end, like a slice.
    #[inline]
    pub(crate) fn get(&self, i: usize) -> Ent {
        self.view().get(i)
    }
    /// Every entry, with where they are found once (`EntsView`).
    #[inline]
    pub(crate) fn view(&self) -> EntsView<'_> {
        match self {
            Ents::Built(v) => EntsView::Native(v),
            Ents::Mapped { image, off, n } => EntsView::Le(image[*off..off + n * ENT_BYTES].as_chunks::<ENT_BYTES>().0),
        }
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = Ent> + '_ {
        let (built, mapped) = match self {
            Ents::Built(v) => (Some(v.iter().copied()), None),
            Ents::Mapped { image, off, n } => (None, Some(image[*off..off + n * ENT_BYTES].as_chunks::<ENT_BYTES>().0.iter().map(Ent::from_le))),
        };
        built.into_iter().flatten().chain(mapped.into_iter().flatten())
    }
}

/// The entries of an `Ents`: native values, or the little-endian bytes of each. What a scan holds (`Merge`), so that an entry costs one bounds
/// check and its decoding, not the walk from the index to the image again.
#[derive(Clone, Copy)]
pub(crate) enum EntsView<'a> {
    Native(&'a [Ent]),
    Le(&'a [[u8; ENT_BYTES]]),
}

impl EntsView<'_> {
    /// Entry `i`; panics past the end, like a slice.
    #[inline]
    pub(crate) fn get(self, i: usize) -> Ent {
        match self {
            EntsView::Native(v) => v[i],
            EntsView::Le(v) => Ent::from_le(&v[i]),
        }
    }
}

/// A table of `u32`: built on the heap, or a section of a mapped `predidx-core.sjpi` read little-endian in place (see `Ents`).
pub(crate) enum U32s {
    Built(Vec<u32>),
    Mapped { image: Arc<Image>, off: usize, n: usize },
}

impl U32s {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            U32s::Built(v) => v.len(),
            U32s::Mapped { n, .. } => *n,
        }
    }
    #[inline]
    pub(crate) fn get(&self, i: usize) -> u32 {
        self.view(i, 1).at(0)
    }
    /// The `len` values from `at`; panics past the end, like a slice.
    #[inline]
    pub(crate) fn view(&self, at: usize, len: usize) -> U32View<'_> {
        match self {
            U32s::Built(v) => U32View::Native(&v[at..at + len]),
            U32s::Mapped { image, off, n } => {
                assert!(at + len <= *n, "a range past the end");
                U32View::Le(image[off + at * 4..off + (at + len) * 4].as_chunks::<4>().0)
            }
        }
    }
    pub(crate) fn all(&self) -> U32View<'_> {
        self.view(0, self.len())
    }
}

/// A run of a `U32s`: native values or little-endian bytes. Values compare as numbers (never as bytes).
#[derive(Clone, Copy)]
pub(crate) enum U32View<'a> {
    Native(&'a [u32]),
    Le(&'a [[u8; 4]]),
}

impl<'a> U32View<'a> {
    #[inline]
    pub(crate) fn len(self) -> usize {
        match self {
            U32View::Native(v) => v.len(),
            U32View::Le(v) => v.len(),
        }
    }
    #[inline]
    pub(crate) fn at(self, i: usize) -> u32 {
        match self {
            U32View::Native(v) => v[i],
            U32View::Le(v) => u32::from_le_bytes(v[i]),
        }
    }
    pub(crate) fn iter(self) -> impl Iterator<Item = u32> + 'a {
        (0..self.len()).map(move |i| self.at(i))
    }
}

/// The buckets of the core's part: for every prefix of an entry's first syllable (its zhuyin characters), the positions of the entries that have
/// it, ascending. A flat table sorted by the prefix (its characters as code points), searched by bisection: `chars` holds every key's characters
/// one key after another, `pos` every bucket's positions likewise, and `tab` four numbers per key (where its characters start and how many, where its
/// bucket starts and how long it is). The same three tables are the sections of `predidx-core.sjpi`, so a file's content is unique.
pub(crate) struct Prefixes {
    pub(crate) chars: U32s,
    pub(crate) tab: U32s,
    pub(crate) pos: U32s,
}

impl Prefixes {
    fn from_buckets(map: HashMap<Vec<char>, Vec<u32>>) -> Prefixes {
        let mut keys: Vec<(Vec<char>, Vec<u32>)> = map.into_iter().collect();
        keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let (mut chars, mut tab, mut pos) = (Vec::new(), Vec::with_capacity(keys.len() * 4), Vec::with_capacity(keys.iter().map(|k| k.1.len()).sum()));
        for (k, v) in keys {
            tab.extend([chars.len() as u32, k.len() as u32, pos.len() as u32, v.len() as u32]);
            chars.extend(k.iter().map(|&c| c as u32));
            pos.extend(v);
        }
        chars.shrink_to_fit();
        Prefixes { chars: U32s::Built(chars), tab: U32s::Built(tab), pos: U32s::Built(pos) }
    }
    pub(crate) fn len(&self) -> usize {
        self.tab.len() / 4
    }
    /// The characters of key `i` (code points).
    pub(crate) fn key(&self, i: usize) -> U32View<'_> {
        let t = self.tab.view(i * 4, 4);
        self.chars.view(t.at(0) as usize, t.at(1) as usize)
    }
    /// The bucket of key `i`.
    pub(crate) fn bucket(&self, i: usize) -> U32View<'_> {
        let t = self.tab.view(i * 4, 4);
        self.pos.view(t.at(2) as usize, t.at(3) as usize)
    }
    /// The number of the key `p`: a bisection over the sorted keys, comparing code points (the order `Vec<char>` sorts in).
    fn find(&self, p: &[char]) -> Option<usize> {
        crate::search(self.len(), |i| self.key(i).iter().cmp(p.iter().map(|&c| c as u32))).ok()
    }
    /// The bucket of the prefix `p`, `None` when no entry has it.
    pub(crate) fn get(&self, p: &[char]) -> Option<U32View<'_>> {
        self.find(p).map(|i| self.bucket(i))
    }
    /// Every key, in order.
    fn keys(&self) -> Vec<Vec<char>> {
        (0..self.len()).map(|i| self.key(i).iter().map(|c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER)).collect()).collect()
    }
}

/// The syllable tables the core's part is built from and a mapped file is checked against: each syllable of the lexicon's core parsed
/// (`None`: no zhuyin character), and its rank among the syllable names by their text.
pub(crate) struct SylTables {
    pub(crate) syls: Vec<Option<Syl>>,
    rank: Vec<u32>,
}

impl SylTables {
    pub(crate) fn new(base: &Lexicon) -> SylTables {
        let names = base.syllables();
        let syls: Vec<Option<Syl>> = names.iter().map(|s| parse_syl(s)).collect();
        let mut by_name: Vec<u32> = (0..names.len() as u32).collect();
        by_name.sort_unstable_by_key(|&i| names[i as usize].as_str());
        let mut rank = vec![0u32; names.len()];
        for (k, &i) in by_name.iter().enumerate() {
            rank[i as usize] = k as u32;
        }
        SylTables { syls, rank }
    }
    /// Whether the index lists reading `r`: every syllable of it has a zhuyin character.
    pub(crate) fn listed(&self, base: &Lexicon, r: u32) -> bool {
        base.reading_syl_ids(r as usize).iter().all(|s| self.syls.get(s as usize).is_some_and(Option::is_some))
    }
    /// The order the readings are numbered in: joined text compares like the syllable sequence because `-` sorts below every syllable
    /// character, so it is the lexicographic order of the syllables' text ranks (not of their ids).
    pub(crate) fn reading_cmp(&self, base: &Lexicon, a: u32, b: u32) -> Ordering {
        let ranks = |r: u32| base.reading_syl_ids(r as usize).iter().map(|s| self.rank.get(s as usize).copied().unwrap_or(u32::MAX));
        ranks(a).cmp(ranks(b))
    }
    /// The characters of the first syllable of reading `r` (`None`: the reading has no syllable, or one the index does not list).
    pub(crate) fn first_chars(&self, base: &Lexicon, r: u32) -> Option<&[char]> {
        let s = base.reading_syl_ids(r as usize).first()?;
        self.syls.get(s as usize)?.as_ref().map(|y| &y.chars[..])
    }
}

/// Entries sorted by (-lp, word length, reading, word) and bucketed by every prefix of the first syllable's characters (predict.py `Index`).
fn buckets<'s>(ents: &[Ent], first: impl Fn(&Ent) -> &'s [char]) -> HashMap<Vec<char>, Vec<u32>> {
    let mut by_prefix: HashMap<Vec<char>, Vec<u32>> = HashMap::new();
    for (i, e) in ents.iter().enumerate() {
        let c0 = first(e);
        for j in 1..=c0.len() {
            match by_prefix.get_mut(&c0[..j]) {
                Some(v) => v.push(i as u32),
                None => {
                    by_prefix.insert(c0[..j].to_vec(), vec![i as u32]);
                }
            }
        }
    }
    by_prefix.values_mut().for_each(Vec::shrink_to_fit);
    by_prefix
}

/// The core's part of the index (`CappedCore` holds it): the entries of the lexicon's core, independent of the enabled packs and shared by every
/// index over the same capped core. Lexicon entries sorted by (-lp, word length, reading, word) and bucketed by every prefix of the first syllable's
/// characters (predict.py `Index`). Entries with a syllable that has no zhuyin character are left out. Words and readings are read from the shared
/// lexicon (`base`, the core's view), not copied.
///
/// The three large tables (`ents`, `rd_to_lex`, `by_prefix`) are built here (`new`) or read in place from a mapped `predidx-core.sjpi`
/// (`predidx::load`, docs/spec/prediction-index-binary.md); the rest is built at load time either way.
pub struct IndexCore {
    base: Arc<Lexicon>,
    ents: Ents,
    /// Indexed by the lexicon's syllable id; `None` for a syllable with no zhuyin character (the four bare tones).
    syls: Vec<Option<Syl>>,
    /// Reading number `rd` (text order, readings with a `None` syllable left out) -> the lexicon's reading index.
    rd_to_lex: U32s,
    by_prefix: Prefixes,
    toneless: HashSet<Vec<char>>,
    /// `digit_words` of this part alone, per word set (`Index::digit_words_shared`'s key).
    words: std::sync::Mutex<Vec<((usize, u64, u64), Arc<HashMap<String, DigitWord>>)>>,
    /// What the sums of `lp_z` over a prefix's words are read from (contract slowkey-1 §1.2).
    lpz: LpzCore,
}

impl IndexCore {
    /// The part of the core of `base` (a lexicon without a layer); `list(base, r)` gives reading `r`'s entries as main caps them (`CappedLexicon::main_list`).
    pub(crate) fn new(base: Arc<Lexicon>, list: impl Fn(&Lexicon, usize) -> Vec<crate::Ent>, lm: &Lm) -> IndexCore {
        let t = SylTables::new(&base);
        let mut rd_to_lex: Vec<u32> = (0..base.reading_count() as u32).filter(|&r| t.listed(&base, r)).collect();
        rd_to_lex.sort_unstable_by(|&a, &b| t.reading_cmp(&base, a, b));
        let mut lex_to_rd = vec![u32::MAX; base.reading_count()];
        for (k, &r) in rd_to_lex.iter().enumerate() {
            lex_to_rd[r as usize] = k as u32;
        }
        let mut ents: Vec<Ent> = Vec::with_capacity(base.main_ents());
        for r in 0..base.reading_count() {
            let rd = lex_to_rd[r];
            if rd == u32::MAX {
                continue;
            }
            for e in list(&base, r) {
                let word = base.str_at(e.off, e.len);
                let wix = base.find_wix(word).expect("every word of a main reading is in by_word");
                ents.push(Ent { lp: e.score, wid: lm.word_id(word).unwrap_or(u32::MAX), wix, rd, wlen: word.chars().count() as u32 });
            }
        }
        ents.shrink_to_fit();
        // `wix` order is the word's byte order.
        ents.sort_by(ent_order);
        let by_prefix = Prefixes::from_buckets(buckets(&ents, |e| t.first_chars(&base, rd_to_lex[e.rd as usize]).expect("a listed reading has only zhuyin syllables")));
        IndexCore::assemble(base, Ents::Built(ents), t.syls, U32s::Built(rd_to_lex), by_prefix, lm)
    }

    /// The part over its three large tables (built by `new`, or the checked sections of a mapped file): the small tables and the `lp_z` tables
    /// are built here, from the tables given and the models loaded now.
    pub(crate) fn assemble(base: Arc<Lexicon>, ents: Ents, syls: Vec<Option<Syl>>, rd_to_lex: U32s, by_prefix: Prefixes, lm: &Lm) -> IndexCore {
        let toneless: HashSet<Vec<char>> = syls.iter().flatten().map(|s| s.chars.clone()).collect();
        let mut core = IndexCore { base, ents, syls, rd_to_lex, by_prefix, toneless, words: Default::default(), lpz: LpzCore::default() };
        core.lpz = LpzCore::build(&core, lm);
        core
    }

    /// Where the three large tables came from: `mmap` (a mapped `predidx-core.sjpi`) or `text` (built at load time).
    pub fn source(&self) -> &'static str {
        if matches!(self.ents, Ents::Mapped { .. }) { "mmap" } else { "text" }
    }

    /// The three large tables, for `predidx::encode`.
    pub(crate) fn tables(&self) -> (&Ents, &U32s, &Prefixes) {
        (&self.ents, &self.rd_to_lex, &self.by_prefix)
    }

    fn word(&self, e: &Ent) -> &str {
        self.base.word_by_wix(e.wix)
    }

    /// The heap bytes of each field (the step-0 sum of the predidx contract; `core_size` prints it), each with `map` when it is read from a
    /// mapped file instead. A `HashMap`'s share is hashbrown's layout: buckets = the next power of two of capacity·8/7, one control byte each
    /// plus the group's 16. `by_prefix` was a `HashMap<Vec<char>, Vec<u32>>` when step 0 was measured (4.83 MiB with the map's own share);
    /// it is the flat table now, which is what is counted here.
    #[cfg(test)]
    pub(crate) fn field_bytes(&self) -> Vec<(&'static str, usize, &'static str)> {
        fn buckets(cap: usize) -> usize {
            if cap == 0 { 0 } else { (cap * 8 / 7).next_power_of_two().max(4) }
        }
        let u32s = |t: &U32s| match t {
            U32s::Built(v) => (v.capacity() * 4, "heap"),
            U32s::Mapped { n, .. } => (n * 4, "map"),
        };
        let ents = match &self.ents {
            Ents::Built(v) => (v.capacity() * ENT_BYTES, "heap"),
            Ents::Mapped { n, .. } => (n * ENT_BYTES, "map"),
        };
        let (rd, p) = (u32s(&self.rd_to_lex), &self.by_prefix);
        let by_prefix = (u32s(&p.chars).0 + u32s(&p.tab).0 + u32s(&p.pos).0, u32s(&p.pos).1);
        let syls = self.syls.capacity() * std::mem::size_of::<Option<Syl>>() + self.syls.iter().flatten().map(|s| s.chars.capacity() * 4).sum::<usize>();
        let toneless = buckets(self.toneless.capacity()) * (std::mem::size_of::<Vec<char>>() + 1) + 16 + self.toneless.iter().map(|k| k.capacity() * 4).sum::<usize>();
        let cache = self.words.lock().unwrap();
        let words = cache.iter().map(|(_, m)| buckets(m.capacity()) * (std::mem::size_of::<(String, DigitWord)>() + 1) + 16 + m.iter().map(|(k, d)| k.capacity() + d.reading.capacity() * 24 + d.reading.iter().map(|s| s.capacity()).sum::<usize>()).sum::<usize>()).sum::<usize>();
        let c = &self.lpz;
        let lpz = c.tabs.iter().map(PrefixTab::bytes).sum::<usize>() + c.ids.keys().map(|k| k.capacity() * 4 + 24 + 8).sum::<usize>() + c.parent.capacity() * 4 + c.depth.capacity() * 2
            + c.leaf_by_wid.capacity() * 2 + c.pos_by_wid.capacity() * 4 + c.first_by_wix.capacity() * 4 + c.chain.capacity() * 8;
        vec![("ents", ents.0, ents.1), ("rd_to_lex", rd.0, rd.1), ("by_prefix", by_prefix.0, by_prefix.1), ("syls", syls, "heap"), ("toneless", toneless, "heap"), ("lpz", lpz, "heap"), ("words", words, "heap")]
    }

    /// Whether `o` is this part field by field (scores and sums bit for bit; the `words` cache, made at run time, aside): the first field
    /// that differs.
    #[cfg(test)]
    pub(crate) fn same_as(&self, o: &IndexCore) -> Result<(), String> {
        fn eq<T: PartialEq>(name: &str, a: T, b: T) -> Result<(), String> {
            if a == b { Ok(()) } else { Err(name.to_string()) }
        }
        let ent = |e: Ent| (e.lp.to_bits(), e.wid, e.wix, e.rd, e.wlen);
        eq("ents.len", self.ents.len(), o.ents.len())?;
        if let Some(i) = self.ents.iter().zip(o.ents.iter()).position(|(a, b)| ent(a) != ent(b)) {
            return Err(format!("ents[{i}]"));
        }
        let all = |t: &U32s| t.all().iter().collect::<Vec<u32>>();
        eq("rd_to_lex", all(&self.rd_to_lex), all(&o.rd_to_lex))?;
        eq("by_prefix.chars", all(&self.by_prefix.chars), all(&o.by_prefix.chars))?;
        eq("by_prefix.tab", all(&self.by_prefix.tab), all(&o.by_prefix.tab))?;
        eq("by_prefix.pos", all(&self.by_prefix.pos), all(&o.by_prefix.pos))?;
        eq("syls", &self.syls, &o.syls)?;
        eq("toneless", &self.toneless, &o.toneless)?;
        let (a, b) = (&self.lpz, &o.lpz);
        eq("lpz.ids", &a.ids, &b.ids)?;
        eq("lpz.parent", &a.parent, &b.parent)?;
        eq("lpz.depth", &a.depth, &b.depth)?;
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<u64>>();
        let tab = |t: &PrefixTab| (t.n, bits(&t.all), bits(&t.nocls), bits(&t.cls), t.ecw.clone(), bits(&t.ev));
        eq("lpz.tabs", a.tabs.iter().map(tab).collect::<Vec<_>>(), b.tabs.iter().map(tab).collect::<Vec<_>>())?;
        eq("lpz.leaf_by_wid", &a.leaf_by_wid, &b.leaf_by_wid)?;
        eq("lpz.pos_by_wid", &a.pos_by_wid, &b.pos_by_wid)?;
        eq("lpz.first_by_wix", &a.first_by_wix, &b.first_by_wix)?;
        eq("lpz.chain", &a.chain, &b.chain)?;
        eq("lpz.fast", a.fast, b.fast)
    }

    /// Step 0: (entries, readings listed, prefixes, total bucket length).
    #[cfg(test)]
    pub(crate) fn field_counts(&self) -> (usize, usize, usize, usize) {
        (self.ents.len(), self.rd_to_lex.len(), self.by_prefix.len(), self.by_prefix.pos.len())
    }

    /// The syllable ids of the entry's reading.
    fn syl_ids(&self, e: &Ent) -> KeyIds<'_> {
        self.base.reading_syl_ids(self.rd_to_lex.get(e.rd as usize) as usize)
    }
}

/// The layer's part of the index: the readings whose entries the lexicon's layer holds (the core readings it replaces and its own), the same
/// 24-byte entries, with `wix` in the one numbering over both parts.
struct IndexLayer {
    ents: Vec<Ent>,
    /// The syllables only the layer has, from the lexicon's id `core.syls.len()` on.
    syls: Vec<Option<Syl>>,
    /// Layer reading number (text order among the layer's readings) -> the lexicon's reading index.
    rd_to_lex: Vec<u32>,
    /// Per layer reading number: how many core reading numbers sort before it (its place among the core's readings).
    ins: Vec<u32>,
    /// One bit per core reading number: the layer replaces that reading, so the core's entries of it are skipped.
    dead: Vec<u64>,
    /// The same per core entry (its position in the core part's `ents`): what a scan of a bucket tests, in the order it walks.
    dead_ents: Vec<u64>,
    by_prefix: HashMap<Vec<char>, Vec<u32>>,
    toneless: HashSet<Vec<char>>,
    /// The layer's part of the `lp_z` tables and by-word lookups.
    lpz: LayerLpz,
}

impl IndexLayer {
    fn new(core: &IndexCore, capped: &CappedLexicon, lm: &Lm) -> IndexLayer {
        let lex = &**capped.base();
        let (ncs, names) = (core.syls.len(), lex.syl_names());
        let syls: Vec<Option<Syl>> = names[ncs..].iter().map(|s| parse_syl(s)).collect();
        let syl = |s: u32| syl_in(&core.syls, &syls, s);
        let by_text = |a: KeyIds, b: KeyIds| a.iter().map(|s| names[s as usize].as_str()).cmp(b.iter().map(|s| names[s as usize].as_str()));
        let mut kept: Vec<usize> = lex.layer_readings().filter(|&r| lex.key_of(r).iter().all(|s| syl(s).is_some())).collect();
        kept.sort_by(|&a, &b| by_text(lex.key_of(a), lex.key_of(b)));
        let n_core = core.rd_to_lex.len();
        let core_key = |i: usize| core.base.reading_syl_ids(core.rd_to_lex.get(i) as usize);
        let (mut rd_to_lex, mut ents, mut ins, mut dead) = (Vec::new(), Vec::new(), Vec::new(), vec![0u64; n_core.div_ceil(64)]);
        let mut lo = 0;
        for (rank, &r) in kept.iter().enumerate() {
            // Its place among the core's readings; a core reading with the same text is the one the layer replaces.
            // The layer's readings are in text order, so each place is at or after the last one.
            let k = lex.key_of(r);
            lo = crate::gallop(lo, n_core, |i| by_text(core_key(i), k) == Ordering::Less);
            if lo < n_core && by_text(core_key(lo), k) == Ordering::Equal {
                dead[lo / 64] |= 1 << (lo % 64);
            }
            ins.push(lo as u32);
            rd_to_lex.push(r as u32);
            for e in capped.main_list(r, lm) {
                let word = lex.str_at(e.off, e.len);
                ents.push(Ent { lp: e.score, wid: lm.word_id(word).unwrap_or(u32::MAX), wix: lex.find_wix(word).expect("an entry's word"), rd: rank as u32, wlen: word.chars().count() as u32 });
            }
        }
        // Equal in score, word length and reading: the word's bytes decide (the `wix` of the layer's words is not in byte order against the core's).
        ents.sort_by(|a, b| b.lp.partial_cmp(&a.lp).unwrap_or(Ordering::Equal).then(a.wlen.cmp(&b.wlen)).then(a.rd.cmp(&b.rd)).then_with(|| lex.word_by_wix(a.wix).cmp(lex.word_by_wix(b.wix))));
        ents.shrink_to_fit();
        let by_prefix = buckets(&ents, |e| &lex.key_of(rd_to_lex[e.rd as usize] as usize).first().and_then(syl).expect("a listed reading has only zhuyin syllables").chars[..]);
        let mut dead_ents = vec![0u64; core.ents.len().div_ceil(64)];
        for (i, e) in core.ents.iter().enumerate() {
            dead_ents[i / 64] |= (dead[e.rd as usize / 64] >> (e.rd % 64) & 1) << (i % 64);
        }
        let toneless = syls.iter().flatten().map(|s| s.chars.clone()).collect();
        let lpz = LayerLpz::build(core, lex, &ents, &syls, &rd_to_lex, &dead_ents, lm);
        IndexLayer { ents, syls, rd_to_lex, ins, dead, dead_ents, by_prefix, toneless, lpz }
    }
}

/// The prediction index of a capped lexicon: the shared core part, the layer's part, and the lexicon (the layered one) whose words and readings
/// both parts read.
pub struct Index {
    core: Arc<IndexCore>,
    layer: Option<IndexLayer>,
    lex: Arc<Lexicon>,
}

/// The core part's fields are the index's own for a lexicon without a layer (the tests read them so).
impl std::ops::Deref for Index {
    type Target = IndexCore;
    fn deref(&self) -> &IndexCore {
        &self.core
    }
}

/// An entry of the index (a copy: the core's may be decoded from a mapped file) and whether it is the layer's.
#[derive(Clone, Copy)]
struct Hit(Ent, bool);

/// Where an entry is: its position in its part's entries and whether the part is the layer's. 8 bytes where a `Hit` is 32: what a scan
/// keeps of every word it lists (`tiered`), the entry being read again from its place where the order needs it.
#[derive(Clone, Copy)]
struct Pos(u32, bool);

/// Entry positions of one part, in index order: a bucket's list, or every position.
#[derive(Clone, Copy)]
enum Positions<'i> {
    List(U32View<'i>),
    All(usize),
}

impl Positions<'_> {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Positions::List(v) => v.len(),
            Positions::All(n) => *n,
        }
    }
    #[inline]
    fn at(&self, k: usize) -> usize {
        match self {
            Positions::List(v) => v.at(k) as usize,
            Positions::All(_) => k,
        }
    }
}

/// The entries of the two parts' position lists in index order: a merge of two sorted runs, the core's entries of a replaced reading left out.
/// The layer's entries are few and the core's many, so the core's run before the layer's next entry is found by a galloping search and
/// then handed out without a comparison.
struct Merge<'i> {
    idx: &'i Index,
    /// The core's entries, its `rd_to_lex` and the lexicon's keys, each found once for the whole scan.
    ents: EntsView<'i>,
    rds: U32View<'i>,
    keys: crate::Keys<'i>,
    a: Positions<'i>,
    b: Positions<'i>,
    ai: usize,
    bi: usize,
    /// How many of the core's next entries come before the layer's next entry.
    run: usize,
}

impl<'i> Iterator for Merge<'i> {
    type Item = Hit;
    #[inline]
    fn next(&mut self) -> Option<Hit> {
        self.next_pos().map(|p| self.hit(p))
    }
}

impl<'i> Merge<'i> {
    fn new(idx: &'i Index, a: Positions<'i>, b: Positions<'i>) -> Merge<'i> {
        Merge { idx, ents: idx.core.ents.view(), rds: idx.core.rd_to_lex.all(), keys: idx.lex.keys(), a, b, ai: 0, bi: 0, run: 0 }
    }

    /// The entry at `p`.
    #[inline]
    fn hit(&self, p: Pos) -> Hit {
        match (&self.idx.layer, p.1) {
            (Some(l), true) => Hit(l.ents[p.0 as usize], true),
            _ => Hit(self.ents.get(p.0 as usize), false),
        }
    }

    /// The syllable ids of the entry's reading (`Index::hsyl_ids`).
    #[inline]
    fn syl_ids(&self, h: &Hit) -> KeyIds<'i> {
        let r = match (&self.idx.layer, h.1) {
            (Some(l), true) => l.rd_to_lex[h.0.rd as usize],
            _ => self.rds.at(h.0.rd as usize),
        };
        self.keys.key_of(r as usize)
    }

    /// The place of the next entry, in index order (`hit` reads the entry).
    fn next_pos(&mut self) -> Option<Pos> {
        let (idx, ents) = (self.idx, self.ents);
        let Some(l) = &idx.layer else {
            let k = self.ai;
            self.ai += 1;
            return (k < self.a.len()).then(|| Pos(self.a.at(k) as u32, false));
        };
        loop {
            if self.run == 0 {
                let n = self.a.len();
                if self.bi < self.b.len() {
                    let yi = self.b.at(self.bi);
                    let y = l.ents[yi];
                    // The same order as inside a part; two entries of different parts never share a reading, so the reading decides before the word.
                    let before = |k: usize| {
                        let x = ents.get(self.a.at(k));
                        y.lp.partial_cmp(&x.lp).unwrap_or(Ordering::Equal).then(x.wlen.cmp(&y.wlen)).then(if x.rd < l.ins[y.rd as usize] { Ordering::Less } else { Ordering::Greater }) == Ordering::Less
                    };
                    // Gallop: `lo` is before the layer's entry, `hi` is not (or is the end); then a binary search between them.
                    let mut end = self.ai;
                    if end < n && before(end) {
                        let (mut lo, mut hi, mut step) = (end, end + 1, 1);
                        while hi < n && before(hi) {
                            lo = hi;
                            step *= 2;
                            hi = (hi + step).min(n);
                        }
                        let (mut left, mut right) = (lo + 1, hi);
                        while left < right {
                            let mid = (left + right) / 2;
                            if before(mid) { left = mid + 1 } else { right = mid }
                        }
                        end = left;
                    }
                    self.run = end - self.ai;
                    if self.run == 0 {
                        self.bi += 1;
                        return Some(Pos(yi as u32, true));
                    }
                } else if self.ai < n {
                    self.run = n - self.ai;
                } else {
                    return None;
                }
            }
            let i = self.a.at(self.ai);
            self.ai += 1;
            self.run -= 1;
            if l.dead_ents[i / 64] >> (i % 64) & 1 == 0 {
                return Some(Pos(i as u32, false));
            }
        }
    }
}

impl Index {
    /// The index of `lex`, built whole (its own core part; `CappedLexicon::predict_index` is the one that shares the core part).
    pub fn new(lex: &CappedLexicon, lm: &Lm) -> Index {
        Index::over(Arc::new(lex.index_core(lm)), lex, lm)
    }

    /// The index of `capped` over the core's part `core` (of the same capped core).
    pub(crate) fn over(core: Arc<IndexCore>, capped: &CappedLexicon, lm: &Lm) -> Index {
        let layer = capped.base().has_layer().then(|| IndexLayer::new(&core, capped, lm));
        Index { core, layer, lex: capped.base().clone() }
    }

    /// Whether `chars` equals a syllable in `syls` once its tone is stripped (docs/spec/prediction.md §6).
    pub fn has_toneless_syllable(&self, chars: &[char]) -> bool {
        self.core.toneless.contains(chars) || self.layer.as_ref().is_some_and(|l| l.toneless.contains(chars))
    }

    #[inline]
    fn syl(&self, s: u32) -> Option<&Syl> {
        syl_in(&self.core.syls, self.layer.as_ref().map_or(&[], |l| &l.syls), s)
    }

    #[inline]
    fn hword(&self, h: Hit) -> &str {
        self.lex.word_by_wix(h.0.wix)
    }

    /// The syllable ids of the entry's reading.
    #[inline]
    fn hsyl_ids(&self, h: Hit) -> KeyIds<'_> {
        let r = match (&self.layer, h.1) {
            (Some(l), true) => l.rd_to_lex[h.0.rd as usize],
            _ => self.core.rd_to_lex.get(h.0.rd as usize),
        };
        self.lex.reading_syl_ids(r as usize)
    }

    /// The entry's reading as a sort key over both parts: the place among the core's readings first, a layer reading before the core reading
    /// at its place.
    #[inline]
    fn rk(&self, h: Hit) -> u64 {
        match (&self.layer, h.1) {
            (Some(l), true) => (l.ins[h.0.rd as usize] as u64) << 32 | h.0.rd as u64,
            _ => (h.0.rd as u64) << 32 | u32::MAX as u64,
        }
    }

    fn reading_names(&self, h: Hit) -> Vec<String> {
        self.hsyl_ids(h).iter().map(|s| self.lex.syl_names()[s as usize].clone()).collect()
    }

    /// The entries of the bucket of `prefix`, in index order.
    fn bucket<'i>(&'i self, prefix: &[char]) -> Option<Merge<'i>> {
        let a = self.core.by_prefix.get(prefix);
        let b = self.layer.as_ref().and_then(|l| l.by_prefix.get(prefix)).map(|v| U32View::Native(&v[..]));
        let none = U32View::Native(&[]);
        (a.is_some() || b.is_some()).then(|| Merge::new(self, Positions::List(a.unwrap_or(none)), Positions::List(b.unwrap_or(none))))
    }

    /// Every entry, in index order.
    fn all(&self) -> impl Iterator<Item = Hit> + '_ {
        Merge::new(self, Positions::All(self.core.ents.len()), Positions::All(self.layer.as_ref().map_or(0, |l| l.ents.len())))
    }
}

// ---------- the per-prefix tables and by-word lookups of `lp_z` (contract slowkey-1) ----------
//
// For a tail that is one unfinished unit, the words `compat_words` returns are the distinct words of the bucket of the unit's characters `p`, each
// with the score of its first (highest-scored) entry in the bucket. A word's entries are sorted by score, so that is the best score of any live entry
// of the word whose first syllable starts with `p`. `lp_z` is a sum over those words; `Scorer::lp_z` reads it as the words the context has seen
// (found one by one from the model's row of the context, or the count table's rows) plus a total over the whole set that is read from the tables
// below (digits.rs `lp_z_split`). The tables hold, per prefix, the pieces of that total that do not depend on the context.

/// `LpzCore::first_by_wix`, `pos_by_wid`: the word has no entry.
const NO_ENT: u32 = u32::MAX;
/// `LpzCore::leaf_by_wid`: the word has no entry in the core part / has more than one (the entry of the lookup is its best, the others are on the chain).
const LEAF_NONE: u16 = 0xFFFF;
const LEAF_MULTI: u16 = 0x8000;

/// The sums over the words of one prefix, for the two profiles `[chat or none, formal]` (the Kneser-Ney beta `Lm::unigram_back` blends with differs).
/// The layer's part (`LayerLpz::delta`) is the same record as a difference: `n` and the sums are signed changes the layer makes to the core's.
#[derive(Default)]
struct PrefixTab {
    /// Compatible words.
    n: i64,
    /// Σ pb of all the words, added in bucket order.
    all: [f64; 2],
    /// The same over the words with no class / with a class, each in bucket order.
    nocls: [f64; 2],
    cls: [f64; 2],
    /// Σ emit(w) per class over the words with that class, in bucket order: the classes with a non-zero sum, ascending.
    ecw: Vec<u16>,
    ev: Vec<f64>,
}

impl PrefixTab {
    /// One word joins (`plus`) or leaves the prefix: its `pb` for both profiles and its class term. `e` is the per-class `emit` sum the caller keeps.
    fn put(&mut self, plus: bool, pb: [f64; 2], class: Option<(usize, f64)>, e: &mut impl FnMut(usize, f64)) {
        let s = if plus { 1.0 } else { -1.0 };
        self.n += s as i64;
        for i in 0..2 {
            self.all[i] += s * pb[i];
            match class {
                Some(_) => self.cls[i] += s * pb[i],
                None => self.nocls[i] += s * pb[i],
            }
        }
        if let Some((cw, em)) = class {
            e(cw, s * em);
        }
    }

    fn set_classes(&mut self, dense: impl Iterator<Item = (usize, f64)>) {
        for (cw, v) in dense.filter(|x| x.1 != 0.0) {
            self.ecw.push(cw as u16);
            self.ev.push(v);
        }
    }

    fn bytes(&self) -> usize {
        std::mem::size_of::<PrefixTab>() + self.ecw.capacity() * 2 + self.ev.capacity() * 8
    }
}

/// What the core part of the index keeps for `lp_z`: the prefix tables and the lookups of a word's entries by model id and by `wix`.
#[derive(Default)]
struct LpzCore {
    /// Prefix (the characters, as `by_prefix` keys them) -> its number.
    ids: HashMap<Vec<char>, u32>,
    /// The number of the prefix one character shorter (`NO_ENT` for one character), and the length.
    parent: Vec<u32>,
    depth: Vec<u16>,
    tabs: Vec<PrefixTab>,
    /// By model id (the successor ids of the model's rows are ascending, so a scan reads these in address order): the number of the full first
    /// syllable of the word's best entry (`LEAF_NONE`: no entry), `LEAF_MULTI` set when the word has more entries, and that entry's position.
    leaf_by_wid: Vec<u16>,
    pos_by_wid: Vec<u32>,
    /// By `wix`: the position of the word's best entry (`NO_ENT`: none); `chain` links the entries of a word with several, `(position, the next
    /// position)` sorted by position (the next entry has the same or a lower score).
    first_by_wix: Vec<u32>,
    chain: Vec<(u32, u32)>,
    /// False when the prefixes do not fit the lookups' numbers; `Scorer::lp_z` then sums the whole bucket.
    fast: bool,
}

impl LpzCore {
    fn is_prefix(&self, p: u32, leaf: u32) -> bool {
        let (dp, mut dl) = (self.depth[p as usize], self.depth[leaf as usize]);
        if dl < dp {
            return false;
        }
        let mut x = leaf;
        while dl > dp {
            x = self.parent[x as usize];
            dl -= 1;
        }
        x == p
    }

    fn next(&self, pos: u32) -> Option<u32> {
        self.chain.binary_search_by_key(&pos, |c| c.0).ok().map(|i| self.chain[i].1)
    }

    fn build(core: &IndexCore, lm: &Lm) -> LpzCore {
        let ents = &core.ents;
        // Sorted, as the table keeps them.
        let keys = core.by_prefix.keys();
        if keys.len() >= 0x7FFF || ents.len() >= NO_ENT as usize || keys.iter().any(|k| k.len() > 255) {
            return LpzCore::default();
        }
        let np = keys.len();
        let ids: HashMap<Vec<char>, u32> = keys.iter().enumerate().map(|(i, k)| (k.clone(), i as u32)).collect();
        let parent: Vec<u32> = keys.iter().map(|k| if k.len() > 1 { ids.get(&k[..k.len() - 1]).copied().unwrap_or(NO_ENT) } else { NO_ENT }).collect();
        let depth: Vec<u16> = keys.iter().map(|k| k.len() as u16).collect();
        // The number of an entry's full first syllable (without tone): every prefix of it is a key of `by_prefix`.
        let syl_leaf: Vec<u32> = core.syls.iter().map(|y| y.as_ref().and_then(|y| ids.get(&y.chars)).copied().unwrap_or(NO_ENT)).collect();
        let leaf_of: Vec<u32> = ents.iter().map(|e| core.syl_ids(&e).first().map_or(NO_ENT, |s| syl_leaf[s as usize])).collect();
        if leaf_of.contains(&NO_ENT) {
            return LpzCore::default();
        }
        // By word.
        let nw = ents.iter().map(|e| e.wix as usize + 1).max().unwrap_or(0);
        let (mut first_by_wix, mut last) = (vec![NO_ENT; nw], vec![NO_ENT; nw]);
        let mut chain: Vec<(u32, u32)> = Vec::new();
        for (pos, e) in ents.iter().enumerate() {
            let w = e.wix as usize;
            if first_by_wix[w] == NO_ENT {
                first_by_wix[w] = pos as u32;
            } else {
                chain.push((last[w], pos as u32));
            }
            last[w] = pos as u32;
        }
        drop(last);
        chain.sort_unstable_by_key(|c| c.0);
        chain.shrink_to_fit();
        let nid = ents.iter().filter(|e| e.wid != u32::MAX).map(|e| e.wid as usize + 1).max().unwrap_or(0);
        let (mut leaf_by_wid, mut pos_by_wid) = (vec![LEAF_NONE; nid], vec![NO_ENT; nid]);
        for (pos, e) in ents.iter().enumerate().filter(|(_, e)| e.wid != u32::MAX) {
            let w = e.wid as usize;
            if leaf_by_wid[w] == LEAF_NONE {
                (leaf_by_wid[w], pos_by_wid[w]) = (leaf_of[pos] as u16, pos as u32);
            } else {
                leaf_by_wid[w] |= LEAF_MULTI;
            }
        }
        let mut me = LpzCore { ids, parent, depth, tabs: Vec::new(), leaf_by_wid, pos_by_wid, first_by_wix, chain, fast: true };
        // The tables: every entry, in index order, is the first of its word in the bucket of each of its prefixes that no earlier entry of the word
        // has, so each prefix's sums come out in bucket order.
        let slots = lm.class_slots();
        let mut tabs: Vec<PrefixTab> = (0..np).map(|_| PrefixTab::default()).collect();
        let mut dense: Vec<Vec<f64>> = (0..np).map(|_| vec![0.0; slots]).collect();
        let (mut anc, mut earlier) = (Vec::new(), Vec::new());
        for (pos, e) in ents.iter().enumerate() {
            let leaf = leaf_of[pos];
            earlier.clear();
            let mut q = me.first_by_wix[e.wix as usize];
            while q != pos as u32 {
                earlier.push(leaf_of[q as usize]);
                q = me.next(q).expect("an entry after the first of its word is on the chain");
            }
            anc.clear();
            let mut x = leaf;
            while x != NO_ENT {
                anc.push(x);
                x = me.parent[x as usize];
            }
            let wid = (e.wid != u32::MAX).then_some(e.wid);
            let mut word: Option<([f64; 2], Option<(usize, f64)>)> = None;
            for &pid in anc.iter().rev() {
                if earlier.iter().any(|&l| me.is_prefix(pid, l)) {
                    continue;
                }
                let (pb, class) = *word.get_or_insert_with(|| (lm.unigram_back_both(wid, e.lp), lm.class_emit(wid)));
                let d = &mut dense[pid as usize];
                tabs[pid as usize].put(true, pb, class, &mut |cw, v| d[cw] += v);
            }
        }
        for (t, d) in tabs.iter_mut().zip(&dense) {
            t.set_classes(d.iter().copied().enumerate());
        }
        me.tabs = tabs;
        me
    }
}

/// The layer's part of the tables: how it changes the core's sums (the words it brings and the words whose core entries it replaces, for every
/// prefix of their entries) and the lookups of its own entries by `wix` and by model id.
#[derive(Default)]
struct LayerLpz {
    /// `(wix, position)` of every entry of the layer, sorted.
    by_wix: Vec<(u32, u32)>,
    /// `(model id, position)` of the layer's entries that have one, sorted; `wid_bits` has a bit per model id up to the largest.
    by_wid: Vec<(u32, u32)>,
    wid_bits: Vec<u64>,
    /// The prefixes of the layer's syllables the core has no bucket of, numbered after the core's.
    extra: HashMap<Vec<char>, u32>,
    /// Indexed by prefix number (the core's, then `extra`'s).
    delta: Vec<PrefixTab>,
}

impl LayerLpz {
    fn has_wid(&self, wid: u32) -> bool {
        self.wid_bits.get(wid as usize / 64).is_some_and(|b| b >> (wid % 64) & 1 == 1)
    }

    /// The layer's entries (positions) of the word.
    fn of_wix(&self, wix: u32) -> impl Iterator<Item = u32> + '_ {
        let lo = self.by_wix.partition_point(|x| x.0 < wix);
        self.by_wix[lo..].iter().take_while(move |x| x.0 == wix).map(|x| x.1)
    }

    fn of_wid(&self, wid: u32) -> impl Iterator<Item = u32> + '_ {
        let lo = self.by_wid.partition_point(|x| x.0 < wid);
        self.by_wid[lo..].iter().take_while(move |x| x.0 == wid).map(|x| x.1)
    }

    fn build(core: &IndexCore, lex: &Lexicon, ents: &[Ent], syls: &[Option<Syl>], rd_to_lex: &[u32], dead_ents: &[u64], lm: &Lm) -> LayerLpz {
        let c = &core.lpz;
        if !c.fast {
            return LayerLpz::default();
        }
        let n0 = c.tabs.len() as u32;
        let syl = |s: u32| syl_in(&core.syls, syls, s);
        let chars_of = |e: &Ent| -> &[char] { &lex.key_of(rd_to_lex[e.rd as usize] as usize).first().and_then(syl).expect("a listed reading has only zhuyin syllables").chars[..] };
        let mut by_wix: Vec<(u32, u32)> = ents.iter().enumerate().map(|(i, e)| (e.wix, i as u32)).collect();
        by_wix.sort_unstable();
        let mut by_wid: Vec<(u32, u32)> = ents.iter().enumerate().filter(|(_, e)| e.wid != u32::MAX).map(|(i, e)| (e.wid, i as u32)).collect();
        by_wid.sort_unstable();
        let mut wid_bits = vec![0u64; by_wid.last().map_or(0, |x| x.0 as usize / 64 + 1)];
        for &(w, _) in &by_wid {
            wid_bits[w as usize / 64] |= 1 << (w % 64);
        }
        // The words whose contribution changes: the layer's words and the words of the core entries the layer replaces.
        let mut affected: Vec<u32> = ents.iter().map(|e| e.wix).collect();
        for (k, &word) in dead_ents.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                affected.push(core.ents.get(k * 64 + bits.trailing_zeros() as usize).wix);
                bits &= bits - 1;
            }
        }
        affected.sort_unstable();
        affected.dedup();
        let mut extra: HashMap<Vec<char>, u32> = HashMap::new();
        let mut pid_of = |chars: &[char]| -> u32 {
            match c.ids.get(chars) {
                Some(&p) => p,
                None => {
                    let k = extra.len() as u32;
                    *extra.entry(chars.to_vec()).or_insert(n0 + k)
                }
            }
        };
        let slots = lm.class_slots();
        let mut acc: HashMap<u32, (PrefixTab, Vec<f64>)> = HashMap::new();
        let (mut old, mut new): (Vec<(u32, f64)>, Vec<(u32, f64)>) = (Vec::new(), Vec::new());
        let best = |v: &mut Vec<(u32, f64)>, pid: u32, lp: f64| match v.iter_mut().find(|x| x.0 == pid) {
            Some(x) => x.1 = x.1.max(lp),
            None => v.push((pid, lp)),
        };
        for &w in &affected {
            (old.clear(), new.clear());
            let mut wid = None;
            if let Some(&f) = c.first_by_wix.get(w as usize).filter(|&&f| f != NO_ENT) {
                let mut pos = f;
                loop {
                    let e = &core.ents.get(pos as usize);
                    wid = wid.or((e.wid != u32::MAX).then_some(e.wid));
                    let dead = dead_ents[pos as usize / 64] >> (pos % 64) & 1 == 1;
                    let chars = &core.syl_ids(e).first().and_then(|s| core.syls[s as usize].as_ref()).expect("a listed reading has only zhuyin syllables").chars;
                    for j in 1..=chars.len() {
                        let pid = *c.ids.get(&chars[..j]).expect("every prefix of a core entry's first syllable is a bucket");
                        best(&mut old, pid, e.lp);
                        if !dead {
                            best(&mut new, pid, e.lp);
                        }
                    }
                    match c.next(pos) {
                        Some(n) => pos = n,
                        None => break,
                    }
                }
            }
            for i in by_wix.partition_point(|x| x.0 < w)..by_wix.len() {
                if by_wix[i].0 != w {
                    break;
                }
                let e = &ents[by_wix[i].1 as usize];
                wid = wid.or((e.wid != u32::MAX).then_some(e.wid));
                let chars = chars_of(e);
                for j in 1..=chars.len() {
                    let pid = pid_of(&chars[..j]);
                    best(&mut new, pid, e.lp);
                }
            }
            let mut pids: Vec<u32> = old.iter().chain(&new).map(|x| x.0).collect();
            pids.sort_unstable();
            pids.dedup();
            for pid in pids {
                let (o, n) = (old.iter().find(|x| x.0 == pid).map(|x| x.1), new.iter().find(|x| x.0 == pid).map(|x| x.1));
                if o.map(f64::to_bits) == n.map(f64::to_bits) {
                    continue;
                }
                let (tab, dense) = acc.entry(pid).or_insert_with(|| (PrefixTab::default(), vec![0.0; slots]));
                let class = lm.class_emit(wid);
                for (lp, plus) in [o.map(|l| (l, false)), n.map(|l| (l, true))].into_iter().flatten() {
                    tab.put(plus, lm.unigram_back_both(wid, lp), class, &mut |cw, v| dense[cw] += v);
                }
            }
        }
        let mut delta: Vec<PrefixTab> = (0..n0 as usize + extra.len()).map(|_| PrefixTab::default()).collect();
        for (pid, (mut tab, dense)) in acc {
            tab.set_classes(dense.iter().copied().enumerate());
            delta[pid as usize] = tab;
        }
        LayerLpz { by_wix, by_wid, wid_bits, extra, delta }
    }
}

/// What `Index::prefix_sums` hands out: one prefix's sums for one profile, the layer's part already added.
pub(crate) struct PSums<'a> {
    pub all: f64,
    pub nocls: f64,
    pub cls: f64,
    core_e: (&'a [u16], &'a [f64]),
    layer_e: (&'a [u16], &'a [f64]),
}

impl PSums<'_> {
    /// `f(class, Σ emit)` for every class with a non-zero sum, ascending by class.
    pub fn classes(&self, mut f: impl FnMut(usize, f64)) {
        let (mut i, mut j) = (0, 0);
        loop {
            let (a, b) = (self.core_e.0.get(i), self.layer_e.0.get(j));
            let (cw, v) = match (a, b) {
                (None, None) => return,
                (Some(&c), Some(&d)) if c == d => {
                    (i, j) = (i + 1, j + 1);
                    (c, self.core_e.1[i - 1] + self.layer_e.1[j - 1])
                }
                (Some(&c), Some(&d)) if d < c => {
                    j += 1;
                    (d, self.layer_e.1[j - 1])
                }
                (Some(&c), _) => {
                    i += 1;
                    (c, self.core_e.1[i - 1])
                }
                (None, Some(&d)) => {
                    j += 1;
                    (d, self.layer_e.1[j - 1])
                }
            };
            if v != 0.0 {
                f(cw as usize, v);
            }
        }
    }
}

impl Index {
    /// Whether the `lp_z` tables could be built (see `LpzCore::fast`).
    pub(crate) fn lpz_fast(&self) -> bool {
        self.core.lpz.fast
    }

    /// Every prefix that has a bucket (tests).
    #[cfg(test)]
    pub(crate) fn prefixes(&self) -> Vec<Vec<char>> {
        let mut v: Vec<Vec<char>> = self.core.by_prefix.keys().into_iter().chain(self.layer.iter().flat_map(|l| l.by_prefix.keys().cloned())).collect();
        v.sort();
        v.dedup();
        v
    }

    /// How many prefixes have a number (the core's and the layer's own).
    pub(crate) fn n_pids(&self) -> usize {
        self.core.lpz.tabs.len() + self.layer.as_ref().map_or(0, |l| l.lpz.extra.len())
    }

    pub(crate) fn pid(&self, p: &[char]) -> Option<u32> {
        self.core.lpz.ids.get(p).copied().or_else(|| self.layer.as_ref().and_then(|l| l.lpz.extra.get(p).copied()))
    }

    /// The sums over the words compatible with the unit `p` for profile slot `prof` (0 chat or none, 1 formal); `None` when there is no such word.
    pub(crate) fn prefix_sums(&self, p: &[char], prof: usize) -> Option<PSums<'_>> {
        let pid = self.pid(p)? as usize;
        let t0 = self.core.lpz.tabs.get(pid);
        let d = self.layer.as_ref().and_then(|l| l.lpz.delta.get(pid));
        if t0.map_or(0, |t| t.n) + d.map_or(0, |t| t.n) <= 0 {
            return None;
        }
        let sum = |f: fn(&PrefixTab) -> f64| match (t0, d) {
            (Some(a), Some(b)) => f(a) + f(b),
            (Some(a), None) => f(a),
            (None, Some(b)) => f(b),
            (None, None) => 0.0,
        };
        fn e(t: Option<&PrefixTab>) -> (&[u16], &[f64]) {
            t.map_or((&[][..], &[][..]), |t| (&t.ecw[..], &t.ev[..]))
        }
        Some(PSums {
            all: if prof == 0 { sum(|t| t.all[0]) } else { sum(|t| t.all[1]) },
            nocls: if prof == 0 { sum(|t| t.nocls[0]) } else { sum(|t| t.nocls[1]) },
            cls: if prof == 0 { sum(|t| t.cls[0]) } else { sum(|t| t.cls[1]) },
            core_e: e(t0),
            layer_e: e(d),
        })
    }

    /// Whether the entry's first syllable starts with `p`, and then its score.
    fn first_syllable_lp(&self, h: Hit, p: &[char]) -> Option<f64> {
        self.hsyl_ids(h).first().and_then(|s| self.syl(s)).is_some_and(|y| y.chars.starts_with(p)).then_some(h.0.lp)
    }

    /// The best score of the live core entries of the word whose best entry is at `first`, among those whose first syllable starts with `p`.
    fn core_lp(&self, first: u32, p: &[char]) -> Option<f64> {
        let mut pos = first;
        loop {
            let dead = self.layer.as_ref().is_some_and(|l| l.dead_ents[pos as usize / 64] >> (pos % 64) & 1 == 1);
            if !dead {
                if let Some(lp) = self.first_syllable_lp(Hit(self.core.ents.get(pos as usize), false), p) {
                    return Some(lp);
                }
            }
            pos = self.core.lpz.next(pos)?;
        }
    }

    fn layer_lp(&self, l: &IndexLayer, poss: impl Iterator<Item = u32>, p: &[char]) -> Option<f64> {
        // The layer's entries are in index order: the first match is the best.
        poss.filter_map(|i| self.first_syllable_lp(Hit(l.ents[i as usize], true), p)).next()
    }

    /// The score `compat_words` gives the word with model id `wid` for the unit `p` (number `pid`): the best of its live entries whose first
    /// syllable starts with `p`; `None` when it has none.
    pub(crate) fn seen_lp(&self, wid: u32, p: &[char], pid: u32) -> Option<f64> {
        let c = &self.core.lpz;
        let mut best = None;
        if let Some(&v) = c.leaf_by_wid.get(wid as usize).filter(|&&v| v != LEAF_NONE) {
            // Without further entries only the best can match, and its leaf says so.
            if pid < c.tabs.len() as u32 && (v & LEAF_MULTI != 0 || c.is_prefix(pid, (v & !LEAF_MULTI) as u32)) {
                best = self.core_lp(c.pos_by_wid[wid as usize], p);
            }
        }
        if let Some(l) = self.layer.as_ref().filter(|l| l.lpz.has_wid(wid)) {
            if let Some(x) = self.layer_lp(l, l.lpz.of_wid(wid), p) {
                best = Some(best.map_or(x, |b: f64| b.max(x)));
            }
        }
        best
    }

    /// Whether the word `wix` has a live entry whose first syllable starts with `p`.
    pub(crate) fn word_compat(&self, wix: u32, p: &[char]) -> bool {
        let core = self.core.lpz.first_by_wix.get(wix as usize).filter(|&&f| f != NO_ENT).and_then(|&f| self.core_lp(f, p));
        core.is_some() || self.layer.as_ref().is_some_and(|l| self.layer_lp(l, l.lpz.of_wix(wix), p).is_some())
    }

    /// The numbers of the prefixes the live entries of the word `wix` have (every prefix of the first syllable's characters), each once, pushed to `out`.
    pub(crate) fn word_pids(&self, wix: u32, out: &mut Vec<u32>) {
        let mut push = |this: &Index, h: Hit| {
            if let Some(y) = this.hsyl_ids(h).first().and_then(|s| this.syl(s)) {
                for j in 1..=y.chars.len() {
                    if let Some(pid) = this.pid(&y.chars[..j]) {
                        if !out.contains(&pid) {
                            out.push(pid);
                        }
                    }
                }
            }
        };
        if let Some(&f) = self.core.lpz.first_by_wix.get(wix as usize).filter(|&&f| f != NO_ENT) {
            let mut pos = f;
            loop {
                let dead = self.layer.as_ref().is_some_and(|l| l.dead_ents[pos as usize / 64] >> (pos % 64) & 1 == 1);
                if !dead {
                    push(self, Hit(self.core.ents.get(pos as usize), false));
                }
                match self.core.lpz.next(pos) {
                    Some(n) => pos = n,
                    None => break,
                }
            }
        }
        if let Some(l) = &self.layer {
            for i in l.lpz.of_wix(wix) {
                push(self, Hit(l.ents[i as usize], true));
            }
        }
    }

    /// The resident bytes of what this slice adds, item by item (the memory test of contract slowkey-1 §3.5): the core's part and the layer's.
    #[doc(hidden)]
    pub fn lpz_bytes(&self) -> (Vec<(&'static str, usize)>, Vec<(&'static str, usize)>) {
        let c = &self.core.lpz;
        let keys: usize = c.ids.keys().map(|k| k.capacity() * 4 + 24 + 8).sum();
        let core = vec![
            ("core: prefix tables (sums, class sums)", c.tabs.iter().map(PrefixTab::bytes).sum::<usize>() + keys + c.parent.capacity() * 4 + c.depth.capacity() * 2),
            ("core: by model id, leaf of the best entry (u16)", c.leaf_by_wid.capacity() * 2),
            ("core: by model id, position of the best entry (u32)", c.pos_by_wid.capacity() * 4),
            ("core: by word, position of the best entry (u32)", c.first_by_wix.capacity() * 4),
            ("core: by word, chain of further entries", c.chain.capacity() * 8),
        ];
        let layer = self.layer.as_ref().map_or_else(Vec::new, |l| {
            let l = &l.lpz;
            vec![
                ("layer: prefix tables (differences)", l.delta.iter().map(PrefixTab::bytes).sum::<usize>() + l.extra.keys().map(|k| k.capacity() * 4 + 24 + 8).sum::<usize>()),
                ("layer: by word", l.by_wix.capacity() * 8),
                ("layer: by model id", l.by_wid.capacity() * 8 + l.wid_bits.capacity() * 8),
            ]
        });
        (core, layer)
    }
}

/// At most this many cuts of the unfinished symbols are queried (docs/spec/prediction.md §6).
pub const ABBR_MAX_CUTS: usize = 64;

/// The column of a Zhuyin symbol: 0 initial, 1 medial (ㄧㄨㄩ), 2 final.
pub fn abbr_column(c: char) -> usize {
    match c {
        'ㄅ'..='ㄙ' => 0,
        'ㄧ' | 'ㄨ' | 'ㄩ' => 1,
        _ => 2,
    }
}

/// Every cut of `symbols` (in typing order) into units that keeps the typing order (docs/spec/prediction.md §6):
/// inside a unit the columns (`abbr_column`) only go strictly forward, so a symbol whose column is not after the
/// one typed before it must open a unit (a forced split), and any other symbol may join the unit or open one.
/// Under R3, when a run between forced splits satisfies `is_syllable`, a cut may either keep the whole run as one
/// unit or split every symbol into its own unit; runs that are not syllables are unrestricted.
/// No cut has more than `max_units` units, and `completed_syls` plus a cut's units never exceeds `max_composition`.
/// Both filters run before truncating to `ABBR_MAX_CUTS`; the flag reports whether a valid cut was truncated there.
/// Order: the cut that joins wherever it may first, then by increasing unit count, a later split before an earlier one.
pub fn abbr_cuts(
    symbols: &[char],
    completed_syls: usize,
    max_units: usize,
    max_composition: usize,
    is_syllable: impl Fn(&[char]) -> bool,
) -> (Vec<Vec<String>>, bool) {
    if symbols.is_empty() {
        return (Vec::new(), false);
    }
    let free = |i: usize| abbr_column(symbols[i]) > abbr_column(symbols[i - 1]);
    let opt: Vec<usize> = (1..symbols.len()).rev().filter(|&i| free(i)).collect();
    let forced = symbols.len() - 1 - opt.len();
    let mut constrained: Vec<(usize, usize)> = Vec::new();
    let mut run_start = 0;
    for i in 1..=symbols.len() {
        if i == symbols.len() || !free(i) {
            if i - run_start >= 3 && is_syllable(&symbols[run_start..i]) {
                constrained.push((run_start, i));
            }
            run_start = i;
        }
    }
    let limit = max_units.min(max_composition.saturating_sub(completed_syls));
    let mut out: Vec<Vec<String>> = Vec::new();
    for j in 0..=opt.len() {
        if forced + 1 + j > limit {
            break;
        }
        let mut pick: Vec<usize> = (0..j).collect();
        loop {
            let ok = constrained.iter().all(|&(a, b)| {
                let s = pick.iter().filter(|&&p| a < opt[p] && opt[p] < b).count();
                s == 0 || s == b - a - 1
            });
            if ok {
                if out.len() == ABBR_MAX_CUTS {
                    return (out, true);
                }
                let mut cut: Vec<String> = Vec::new();
                for (i, &c) in symbols.iter().enumerate() {
                    if i == 0 || !free(i) || pick.iter().any(|&p| opt[p] == i) {
                        cut.push(String::new());
                    }
                    cut.last_mut().expect("the first symbol opens a unit").push(c);
                }
                out.push(cut);
            }
            let Some(t) = (0..j).rev().find(|&t| pick[t] != t + opt.len() - j) else { break };
            pick[t] += 1;
            for u in t + 1..j {
                pick[u] = pick[u - 1] + 1;
            }
        }
    }
    (out, false)
}

/// Candidates of `units` in order S, at most `limit`: (word, score, is a successor of `v`, reading). The reading is the
/// syllable texts of the compatible reading that reached the word's `lp_max` (the one the order uses). `v` is the history word
/// (`lm::history`, maybe `<s>`). Tier one holds the words listed after `v`, tier two the rest; each tier is ordered by
/// (-score, word length, reading, word), where the reading is the smallest compatible one reaching the word's best
/// compatible score. That score (`lp_max`) is the first compatible entry of the word in bucket order.
pub fn predict(idx: &Index, lm: &Lm, cfg: impl Into<Scoring>, v: &str, units: &[Unit], mode: Mode, limit: usize) -> Vec<(String, f64, bool, Vec<String>)> {
    predict_capped(idx, lm, cfg, v, units, mode, limit, None)
}

/// `predict` with an optional upper bound `max_chars` on candidate word length (in Unicode scalar values), skipped during
/// the bucket scan before `limit` applies (docs/spec/prediction.md §3.3, §6).
#[allow(clippy::too_many_arguments)]
pub(crate) fn predict_capped(
    idx: &Index,
    lm: &Lm,
    cfg: impl Into<Scoring>,
    v: &str,
    units: &[Unit],
    mode: Mode,
    limit: usize,
    max_chars: Option<usize>,
) -> Vec<(String, f64, bool, Vec<String>)> {
    let cfg = cfg.into();
    let (succ, ctx) = (lm.successor_ids(v), lm.context_of(v));
    let classify = |Hit(e, _): Hit| {
        let wid = (e.wid != u32::MAX).then_some(e.wid);
        (!wid.is_some_and(|w| succ.binary_search(&w).is_ok()) as usize, lm.word_by_id(cfg, ctx, wid, e.lp))
    };
    tiered(idx, units, mode, limit, max_chars, classify).into_iter().map(|(h, s, t)| (idx.hword(h).to_string(), s, t == 0, idx.reading_names(h))).collect()
}

/// The words compatible with `units` (prefix reading, or also the abbreviation reading in `Mode::PA`), one entry per word in bucket order,
/// split into tiers by `classify` (tier, score) from the entry (its word, `Index::hword`, is a walk into the lexicon that only a `classify`
/// that needs it pays), each tier ordered by (-score, word length, reading, word) and cut to `limit`, the tiers
/// in order, at most `limit` in all: (entry, score, tier). When `max_chars` is `Some(mc)`, words longer than `mc` characters are skipped
/// during the scan before `limit`. Shared by `predict`, `predict_digits` and `predict_english`.
fn tiered<'i>(
    idx: &'i Index,
    units: &[Unit],
    mode: Mode,
    limit: usize,
    max_chars: Option<usize>,
    mut classify: impl FnMut(Hit) -> (usize, f64),
) -> Vec<(Hit, f64, usize)> {
    let Some(mut bucket) = units.first().and_then(|u| idx.bucket(u.chars.as_slice())) else { return Vec::new() };
    let mut seen = HashSet::new();
    // A tier keeps each word's score and the place of its entry, not the entry: a bucket lists tens of thousands of words.
    let mut tiers: [Vec<(f64, Pos)>; 3] = Default::default();
    let syl = |s: u32| idx.syl(s);
    while let Some(p) = bucket.next_pos() {
        let h = bucket.hit(p);
        let e = &h.0;
        if max_chars.is_some_and(|mc| e.wlen as usize > mc) {
            continue;
        }
        let syls = bucket.syl_ids(&h);
        if (compat_prefix(units, syls, syl) || (mode == Mode::PA && compat_abbr(units, syls, syl))) && seen.insert(e.wix) {
            let (t, s) = classify(h);
            tiers[t].push((s, p));
        }
    }
    let mut out: Vec<(Hit, f64, usize)> = Vec::new();
    for (t, tier) in tiers.iter_mut().enumerate() {
        // Equal in score, word length and reading: the word's bytes (the `wix` order is the byte order inside the core's part only).
        let order = |a: &(f64, Pos), b: &(f64, Pos)| {
            b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal).then_with(|| {
                let (x, y) = (bucket.hit(a.1), bucket.hit(b.1));
                x.0.wlen.cmp(&y.0.wlen).then_with(|| idx.rk(x).cmp(&idx.rk(y))).then_with(|| if !x.1 && !y.1 { x.0.wix.cmp(&y.0.wix) } else { idx.hword(x).cmp(idx.hword(y)) })
            })
        };
        if tier.len() > limit && limit > 0 {
            tier.select_nth_unstable_by(limit - 1, order);
            tier.truncate(limit);
        }
        tier.sort_by(order);
        out.extend(tier.iter().map(|&(s, p)| (bucket.hit(p), s, t)));
    }
    out.truncate(limit);
    out
}

#[cfg(feature = "pred-probe")]
impl Index {
    /// Probe (contract slowkey-0 §1.1): how many entries `compat_words` scans for `units`: the entries `bucket` walks for the first unit, that is the
    /// core's part without the readings a pack layer replaced plus the layer's part (0 with no bucket).
    pub(crate) fn probe_first_bucket_len(&self, units: &[Unit]) -> usize {
        units.first().and_then(|u| self.bucket(u.chars.as_slice())).map_or(0, |b| b.count())
    }
}

/// The words compatible (prefix reading) with `units`, one entry per word in bucket order: (word, score, model id). The first compatible
/// entry of a word is its best, so the score is the word's best compatible lp (predict3.reference of the Python baseline).
pub fn compat_words<'i>(idx: &'i Index, units: &[Unit]) -> Vec<(&'i str, f64, Option<u32>)> {
    let Some(mut bucket) = units.first().and_then(|u| idx.bucket(u.chars.as_slice())) else { return Vec::new() };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while let Some(h) = bucket.next() {
        if compat_prefix(units, bucket.syl_ids(&h), |s| idx.syl(s)) && seen.insert(h.0.wix) {
            out.push((idx.hword(h), h.0.lp, (h.0.wid != u32::MAX).then_some(h.0.wid)));
        }
    }
    out
}

/// What the row of the digit context needs of a word when no syllable is unfinished: its best entry (`lex.by_word` of the baseline).
#[derive(Clone)]
pub struct DigitWord {
    lp: f64,
    /// The reading's sort key (`Index::rk`).
    rk: u64,
    wlen: u32,
    wid: Option<u32>,
    reading: Vec<String>,
    /// The word's dense id (`Ent::wix`).
    wix: u32,
}

/// The best entry of each word of a set (docs/spec/english-mixed.md §7.6), built once per index and table: the core part's (shared by every
/// index over the same core) and, over it, the words whose best entry the layer changes.
pub struct DigitWords {
    core: Arc<HashMap<String, DigitWord>>,
    layer: HashMap<String, DigitWord>,
}

impl DigitWords {
    fn get(&self, w: &str) -> Option<&DigitWord> {
        self.layer.get(w).or_else(|| self.core.get(w))
    }

    /// The dense id (`Ent::wix`) of a word of the set that the lexicon has.
    pub(crate) fn wix(&self, w: &str) -> Option<u32> {
        self.get(w).map(|d| d.wix)
    }

    /// Every word with its best entry (score bits, word length, model id, reading), sorted by word: what a check compares two builds by.
    #[doc(hidden)]
    pub fn rows(&self) -> Vec<(String, u64, u32, Option<u32>, Vec<String>)> {
        let mut out: Vec<_> = self.core.keys().chain(self.layer.keys()).collect::<HashSet<_>>().into_iter().map(|w| {
            let d = self.get(w).unwrap();
            (w.clone(), d.lp.to_bits(), d.wlen, d.wid, d.reading.clone())
        }).collect();
        out.sort();
        out
    }
}

impl Index {
    fn digit_word(&self, h: Hit) -> DigitWord {
        DigitWord { lp: h.0.lp, rk: self.rk(h), wlen: h.0.wlen, wid: (h.0.wid != u32::MAX).then_some(h.0.wid), reading: self.reading_names(h), wix: h.0.wix }
    }

    /// The first entry in the index order (highest score, then word length, reading, word) of every word in `words` that has one.
    pub fn digit_words(&self, words: &HashSet<&str>) -> DigitWords {
        let mut out: HashMap<String, DigitWord> = HashMap::new();
        for h in self.all() {
            let w = self.hword(h);
            if words.contains(w) && !out.contains_key(w) {
                out.insert(w.to_string(), self.digit_word(h));
            }
        }
        DigitWords { core: Arc::new(out), layer: HashMap::new() }
    }

    /// `digit_words`, with the core part's answer kept on the shared core part per word set (its size and an order-free hash of its words), so
    /// an index that differs only in its layer scans the layer's entries alone.
    pub fn digit_words_shared(&self, words: &HashSet<&str>) -> DigitWords {
        use std::hash::{Hash, Hasher};
        let mix = words.iter().fold((0u64, 0u64), |(x, sum), w| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            w.hash(&mut h);
            (x ^ h.finish(), sum.wrapping_add(h.finish()))
        });
        let key = (words.len(), mix.0, mix.1);
        let cpart = &self.core;
        let core = {
            let mut cache = self.core.words.lock().unwrap();
            match cache.iter().find(|(k, _)| *k == key) {
                Some((_, m)) => m.clone(),
                None => {
                    let mut m: HashMap<String, DigitWord> = HashMap::new();
                    for e in cpart.ents.iter() {
                        let (e, w) = (&e, cpart.word(&e));
                        if words.contains(w) && !m.contains_key(w) {
                            // The core part's own key and reading (no layer in sight).
                            let reading = cpart.syl_ids(e).iter().map(|s| cpart.base.syllables()[s as usize].clone()).collect();
                            m.insert(w.to_string(), DigitWord { lp: e.lp, rk: (e.rd as u64) << 32 | u32::MAX as u64, wlen: e.wlen, wid: (e.wid != u32::MAX).then_some(e.wid), reading, wix: e.wix });
                        }
                    }
                    let m = Arc::new(m);
                    cache.push((key, m.clone()));
                    m
                }
            }
        };
        let mut layer: HashMap<String, DigitWord> = HashMap::new();
        if let Some(l) = &self.layer {
            let dead = |rk: u64| l.dead[(rk >> 32) as usize / 64] >> ((rk >> 32) % 64) & 1 == 1;
            let better = |a: &DigitWord, b: &DigitWord| b.lp.partial_cmp(&a.lp).unwrap_or(Ordering::Equal).then(a.wlen.cmp(&b.wlen)).then(a.rk.cmp(&b.rk)) == Ordering::Less;
            // A word whose core answer sits in a replaced reading: the core's next entry of it has to be looked for.
            let mut again: HashMap<&str, DigitWord> = HashMap::new();
            for &e in &l.ents {
                let (h, w) = (Hit(e, true), self.hword(Hit(e, true)));
                if !words.contains(w) || layer.contains_key(w) || again.contains_key(w) {
                    continue;
                }
                let mine = self.digit_word(h);
                match core.get(w) {
                    Some(c) if dead(c.rk) => {
                        again.insert(w, mine);
                    }
                    Some(c) if better(c, &mine) => {}
                    _ => {
                        layer.insert(w.to_string(), mine);
                    }
                }
            }
            if !again.is_empty() {
                let mut found: HashSet<&str> = HashSet::new();
                // The words looked for, by number: `wix` is equal for equal words over both parts and each of these words is the core's
                // (it has a core answer), so a core entry's word is one of them exactly when its number is. The walk over every core entry
                // then compares numbers; the word is read only for a hit.
                let mut wanted: Vec<u32> = again.values().map(|d| d.wix).collect();
                wanted.sort_unstable();
                let wanted = |e: &Ent| {
                    let hit = wanted.binary_search(&e.wix).is_ok();
                    debug_assert!(hit || !again.contains_key(cpart.word(e)), "a wanted word is found by its number");
                    hit
                };
                for e in cpart.ents.iter().filter(|e| wanted(e) && l.dead[e.rd as usize / 64] >> (e.rd % 64) & 1 == 0) {
                    let w = cpart.word(&e);
                    if let (Some(mine), false) = (again.get(w), found.contains(w)) {
                        found.insert(w);
                        let c = self.digit_word(Hit(e, false));
                        layer.insert(w.to_string(), if better(&c, mine) { c } else { mine.clone() });
                    }
                }
                for (w, mine) in again {
                    layer.entry(w.to_string()).or_insert(mine);
                }
            }
        }
        DigitWords { core, layer }
    }
}

/// The prediction row after digits (docs/spec/english-mixed.md §7.6): (word, score, reading), best first, at most `limit`. `v` is the run's history word,
/// `cfg` the profile's scoring (`Lm::scoring`: its lambda and Kneser-Ney beta; a plain lambda keeps the side file's beta). With units (an unfinished syllable): the candidates of `predict` (compatibility, buckets, dedupe, order),
/// scored `lam * log10 P(w | v, D) + (1 - lam) * lp`, the successor layer (N(v,D->w) > 0 or N(D->w) > 0) first. Without units: the words of
/// the successor layer that the lexicon has, scored `log10 P(w | v, D)` alone, ordered the same way.
pub fn predict_digits(idx: &Index, lm: &Lm, table: &DigitTable, words: &DigitWords, cfg: impl Into<Scoring>, v: &str, units: &[Unit], limit: usize) -> Vec<(String, f64, Vec<String>)> {
    predict_digits_capped(idx, lm, table, words, cfg, v, units, limit, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn predict_digits_capped(
    idx: &Index,
    lm: &Lm,
    table: &DigitTable,
    words: &DigitWords,
    cfg: impl Into<Scoring>,
    v: &str,
    units: &[Unit],
    limit: usize,
    max_chars: Option<usize>,
) -> Vec<(String, f64, Vec<String>)> {
    let cfg = cfg.into();
    if units.is_empty() {
        let rows = table.successors(v).filter_map(|w| {
            let info = words.get(w)?;
            Some((table.p_w_given_vd(w, v, lm.unigram_back(cfg, info.wid, info.lp)).log10(), w, info))
        });
        return known_row(rows, limit);
    }
    let classify = |h: Hit| {
        let (e, word) = (h.0, idx.hword(h));
        let p = table.p_w_given_vd(word, v, lm.unigram_back(cfg, (e.wid != u32::MAX).then_some(e.wid), e.lp));
        (!table.is_successor(v, word) as usize, if p > 0.0 { cfg.lam * p.log10() + (1.0 - cfg.lam) * e.lp } else { f64::NEG_INFINITY })
    };
    tiered(idx, units, Mode::P, limit, max_chars, classify).into_iter().map(|(h, s, _)| (idx.hword(h).to_string(), s, idx.reading_names(h))).collect()
}

/// The words of a set that the lexicon has, ordered by (-score, word length, reading, word), at most `limit`: (word, score, reading).
fn known_row<'a>(rows: impl Iterator<Item = (f64, &'a str, &'a DigitWord)>, limit: usize) -> Vec<(String, f64, Vec<String>)> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal).then(a.2.wlen.cmp(&b.2.wlen)).then(a.2.rk.cmp(&b.2.rk)).then(a.1.cmp(b.1)));
    rows.truncate(limit);
    rows.into_iter().map(|(s, w, info)| (w.to_string(), s, info.reading.clone())).collect()
}

/// The prediction row behind an English word (docs/spec/english-mixed.md §8): (word, score, reading), best first, at most `limit`. `f` is the
/// word's row of the table, `v` the history word of the text before (`<s>` after English). With units: the words of `f` that are
/// compatible come first, scored `lam * log10 P(w | e) + (1 - lam) * lp`; then the other compatible words as `predict` orders them
/// (successors of `v` first). Without units: the words of `f` that the lexicon has, scored `log10 P(w | e)`.
pub fn predict_english(idx: &Index, lm: &Lm, f: &Followers, words: &DigitWords, cfg: impl Into<Scoring>, v: &str, units: &[Unit], mode: Mode, limit: usize) -> Vec<(String, f64, Vec<String>)> {
    predict_english_capped(idx, lm, f, words, cfg, v, units, mode, limit, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn predict_english_capped(
    idx: &Index,
    lm: &Lm,
    f: &Followers,
    words: &DigitWords,
    cfg: impl Into<Scoring>,
    v: &str,
    units: &[Unit],
    mode: Mode,
    limit: usize,
    max_chars: Option<usize>,
) -> Vec<(String, f64, Vec<String>)> {
    let cfg = cfg.into();
    if units.is_empty() {
        let rows = f.words().filter_map(|w| {
            let info = words.get(w)?;
            Some((f.p_w_given_e(w, lm.unigram_back(cfg, info.wid, info.lp)).log10(), w, info))
        });
        return known_row(rows, limit);
    }
    let (succ, ctx) = (lm.successor_ids(v), lm.context_of(v));
    let classify = |h: Hit| {
        let (e, word) = (h.0, idx.hword(h));
        let wid = (e.wid != u32::MAX).then_some(e.wid);
        if f.contains(word) {
            (0, cfg.lam * f.p_w_given_e(word, lm.unigram_back(cfg, wid, e.lp)).log10() + (1.0 - cfg.lam) * e.lp)
        } else {
            (1 + !wid.is_some_and(|w| succ.binary_search(&w).is_ok()) as usize, lm.word_by_id(cfg, ctx, wid, e.lp))
        }
    };
    tiered(idx, units, mode, limit, max_chars, classify).into_iter().map(|(h, s, _)| (idx.hword(h).to_string(), s, idx.reading_names(h))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
    }

    fn lm() -> Lm {
        Lm::load(&data_root().join("data/lm/bigram.sjlm")).unwrap()
    }

    fn toy(text: &str, lm: &Lm) -> Index {
        let capped = CappedLexicon::new(Arc::new(Lexicon::parse(text).unwrap()), "", lm, None).unwrap();
        Index::new(&capped, lm)
    }

    fn words(idx: &Index) -> Vec<&str> {
        idx.ents.iter().map(|e| idx.word(&e)).collect()
    }

    /// `rd_to_lex` lists readings by the byte order of their `-`-joined text, none of them with a bare-tone syllable, and `ents`,
    /// `by_prefix` and `toneless` hold nothing of the left-out ones.
    fn check_reading_order(idx: &Index) {
        let joined = |r: u32| idx.base.reading_syllables(r as usize).join("-");
        let rds: Vec<u32> = idx.rd_to_lex.all().iter().collect();
        assert!(rds.windows(2).all(|w| joined(w[0]) < joined(w[1])), "rd_to_lex is not in the order of the joined text");
        let kept: HashSet<u32> = rds.iter().copied().collect();
        for r in 0..idx.base.reading_count() as u32 {
            let bare = idx.base.reading_syl_ids(r as usize).iter().any(|s| idx.syls[s as usize].is_none());
            assert_eq!(kept.contains(&r), !bare, "reading {}", joined(r));
        }
        assert!(idx.ents.iter().all(|e| kept.contains(&idx.rd_to_lex.get(e.rd as usize))));
        assert!(idx.ents.iter().all(|e| idx.syl_ids(&e).iter().all(|s| idx.syls[s as usize].is_some())));
        assert!(!idx.toneless.contains(&Vec::new()));
        // The build route: a `Vec`, exactly allocated. (The mapped route's own check is `predidx`'s round trip: a view as long as the section.)
        let Ents::Built(v) = &idx.ents else { panic!("an index built here holds its entries on the heap") };
        assert_eq!(v.capacity(), v.len());
    }

    #[test]
    fn ent_is_24_bytes() {
        assert_eq!(std::mem::size_of::<Ent>(), 24);
        assert_eq!(std::mem::align_of::<Ent>(), 8);
    }

    #[test]
    fn reading_numbers_follow_the_joined_text_and_bare_tones_are_left_out() {
        let lm = lm();
        // "ㄅ" < "ㄅ-ㄚ" < "ㄅㄚ" < "ㄅㄚˋ": the `-` sorts below every syllable character, so a shorter key is not always first;
        // the neutral tone's mark `˙` (U+02D9) leads its syllable and sorts below the zhuyin letters.
        let idx = toy(
            "ㄅㄚˋ 爸 -1.5\nㄅㄚ 把 -1.0\nㄅ-ㄚ 甲乙 -1.0\nㄅ 不 -1.0\nˇ 嗯 -1.0\nㄅ-ˇ 把嗯 -1.0\nˊ-ㄅㄚ 嗯爸 -1.0\n˙ㄅㄚ 吧 -3.0\nㄅㄚ-ㄅㄚ 爸爸 -1.0\n",
            &lm,
        );
        check_reading_order(&idx);
        let order: Vec<String> = idx.rd_to_lex.all().iter().map(|r| idx.base.reading_syllables(r as usize).join("-")).collect();
        assert_eq!(order, ["˙ㄅㄚ", "ㄅ", "ㄅ-ㄚ", "ㄅㄚ", "ㄅㄚ-ㄅㄚ", "ㄅㄚˋ"]);
        let left_out = ["嗯", "把嗯", "嗯爸"];
        assert!(words(&idx).iter().all(|w| !left_out.contains(w)));
        let first = idx.by_prefix.get(&['ㄅ']).expect("the bucket of ㄅ");
        assert!(first.len() > 0 && first.iter().all(|i| !left_out.contains(&idx.word(&idx.ents.get(i as usize)))));
        assert!(!idx.has_toneless_syllable(&['ˇ']) && !idx.has_toneless_syllable(&['ˊ']));
        assert!(idx.has_toneless_syllable(&['ㄅ', 'ㄚ']) && idx.has_toneless_syllable(&['ㄅ']));
    }

    #[test]
    fn a_300_character_word_and_equal_scores_break_ties_by_length_reading_then_word_bytes() {
        let lm = lm();
        let long_reading = vec!["ㄅ"; 300].join("-");
        let long_word = "戊".repeat(300);
        let text = format!("ㄅㄚ 乙 -1.0\nㄅㄚ 甲 -1.0\nㄅㄚ 丙 -1.0\nㄅㄚˋ 丁 -1.0\n{long_reading} {long_word} -1.0\nㄅ 不 -2.0\n");
        let idx = toy(&text, &lm);
        // Same score: shorter word first; then the reading in text order (ㄅㄚ before ㄅㄚˋ, though 丁 sorts below the words of ㄅㄚ);
        // then the word's bytes (丙 U+4E19 < 乙 U+4E59 < 甲 U+7532).
        assert_eq!(words(&idx), ["丙", "乙", "甲", "丁", long_word.as_str(), "不"]);
        assert_eq!(idx.ents.get(4).wlen, 300);
        let order: Vec<&str> = compat_words(&idx, &units_of("ㄅ")).into_iter().map(|x| x.0).collect();
        assert_eq!(order, ["丙", "乙", "甲", "丁", long_word.as_str(), "不"]);
        check_reading_order(&idx);
    }

    #[test]
    fn the_shipped_lexicon_numbers_readings_in_text_order() {
        let (dir, packs) = (data_root().join("data/lexicon"), data_root().join("data/packs"));
        let mask = 31;
        let (lex, pack_text) = crate::engine::load_lexicon_packs(&dir, Some((&packs, mask))).unwrap();
        let overlay = crate::engine::capping_overlay(&dir, &pack_text).unwrap();
        let demote = crate::lm::Demote::parse(&std::fs::read_to_string(dir.join("demote.tsv")).unwrap()).unwrap();
        let lm = lm();
        let oov = crate::engine::read_packs_detailed(&packs, mask & crate::engine::PACK_OOV).unwrap();
        let capped = CappedLexicon::with_packs(lex, &overlay, &oov, &lm, Some(&demote)).unwrap();
        let idx = Index::new(&capped, &lm);
        check_reading_order(&idx);
        let left_out = idx.base.reading_count() - idx.rd_to_lex.len();
        assert_eq!(left_out, 4, "the four bare-tone readings");
    }

    /// A word whose best core entry is in a reading the layer replaces: `digit_words_shared` walks the core's entries for its next one, by
    /// word number, and gives what `digit_words` gives over the same rows parsed as one text. In a build with debug assertions the walk also
    /// checks that no entry it passes over by number is a word it looks for.
    #[test]
    fn the_digit_words_of_a_replaced_reading_are_found_by_word_number() {
        let lm = lm();
        let (base, pack) = ("ㄅㄚ 八 -3\nㄅㄚˊ 八 -3.5\nㄅㄚˊ 拔 -3\nㄇㄚ 媽 -3\n", "ㄅㄚ\t㐀\t-4\tacg\n");
        let core = Arc::new(Lexicon::parse(base).unwrap());
        let one = Arc::new(Lexicon::parse_with(base, Some(pack)).unwrap());
        let layered = Arc::new(core.with_layer(pack).unwrap());
        let cap = |l: &Arc<Lexicon>| CappedLexicon::with_packs(l.clone(), pack, "", &lm, None).unwrap();
        let (ca, cb) = (cap(&one), cap(&layered));
        let (ia, ib) = (ca.predict_index(&lm), cb.predict_index(&lm));
        let l = ib.layer.as_ref().expect("premise: a layer");
        let ba = ib.core.ents.iter().find(|e| ib.core.word(e) == "八" && e.wlen == 1).expect("premise: 八 in the core");
        assert!(l.dead[ba.rd as usize / 64] >> (ba.rd % 64) & 1 == 1, "premise: the best core entry of 八 is in the replaced reading");
        assert_eq!(ib.core.ents.iter().filter(|e| ib.core.word(e) == "八").count(), 2, "premise: the core has another entry of 八");
        let set: HashSet<&str> = ["八", "拔", "媽", "㐀", "無"].into_iter().collect();
        let (wa, wb) = (ia.digit_words(&set), ib.digit_words_shared(&set));
        assert_eq!(wa.rows().len(), 4);
        assert_eq!(wa.rows(), wb.rows());
    }

    /// The probe counts the entries `compat_words` walks. A pack layer that replaces a reading leaves the core's entries of that reading out and
    /// brings its own in, so the count equals the bucket of the index built from one text.
    #[cfg(feature = "pred-probe")]
    #[test]
    fn the_probe_counts_the_bucket_the_scan_walks_with_a_pack_layer() {
        let lm = lm();
        let (base, overlay, pack) = ("ㄅㄚ 八 -3\nㄇㄚ 媽 -3\n", "ㄅㄚ\t䶵\t-4\twikt\n", "ㄅㄚ\t㐀\t-4\tacg\n");
        let both = format!("{overlay}{pack}");
        let core = Arc::new(Lexicon::parse_with(base, Some(overlay)).unwrap());
        let one = Arc::new(Lexicon::parse_with(base, Some(&both)).unwrap());
        let layered = Arc::new(core.with_layer(pack).unwrap());
        let cap = |l: &Arc<Lexicon>| CappedLexicon::with_packs(l.clone(), &both, "", &lm, None).unwrap();
        let (ca, cb) = (cap(&one), cap(&layered));
        let (ia, ib) = (ca.predict_index(&lm), cb.predict_index(&lm));
        let u = [Unit { chars: vec!['ㄅ'], done: false, tone: None }];
        let n = ia.by_prefix.get(&['ㄅ'][..]).map_or(0, |b| b.len());
        assert_eq!(n, 3, "premise: 八, 䶵 and 㐀 in the one-text bucket");
        assert_eq!(ia.probe_first_bucket_len(&u), n, "one text");
        assert_eq!(ib.probe_first_bucket_len(&u), n, "layered: the core's replaced entries out, the layer's in");
        assert!(compat_words(ib, &u).len() <= ib.probe_first_bucket_len(&u));
    }
}
