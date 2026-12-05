//! S0 core: port of reference/proto/ime.py (lexicon, to_syllables, beam decode, learners).
//! R2 (docs/spec/privacy.md): errors carry a kind and a length only, never input text.

pub mod colloquial;
pub mod digits;
pub mod engine;
pub mod english_auto;
pub mod english_next;
pub mod eval;
pub mod ffi;
pub mod fuzzy;
pub mod learn;
pub mod learn_store;
pub mod lexbin;
pub mod lm;
pub mod mixed;
mod mmap;
#[cfg(feature = "phase-timing")]
pub mod phase;
pub mod predict;
pub mod predidx;
pub mod reading;
pub mod tinylm;
pub mod tone3;
mod trigram;

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::fmt;
use std::sync::Arc;

pub const BEAM: usize = 32;
pub const PER_KEY: usize = 12;
/// S1 candidate path (docs/spec/decoder.md §4.1): 64 candidates need a beam of at least 64. S0 BEAM stays for `unigram`/golden.
pub const BEAM_S1: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    BadScore { token_len: usize },
    EmptyLexicon,
    NoPath { len: usize },
    MissingSeparator { line_len: usize },
    BadOverlayRow { line_len: usize },
    OverlayDuplicate { word_len: usize },
    BadVariants { line: usize },
    BadForms { line: usize },
    BadFormsExtra { line: usize },
    BadAccept { line: usize },
    AcceptMismatch { row: usize },
    BadVariantOrder { line: usize },
    /// A row tagged `tone3::COLLOQ_TAG` in the rows of a pack layer (row number from 1, over all the layer's rows): the core holds those rows.
    LayerColloqRow { row: usize },
    /// The always-on lexicon built from the text exceeds a cap of its `SJLX0001` image (docs/spec/lexicon-binary.md §4.3: the syllable names,
    /// the manual, variant or `overlay_extra` rows, a manual or variant row's length): the kind of the cap.
    LexiconCap(lexbin::LexbinError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadScore { token_len } => write!(f, "bad score (token length {token_len})"),
            Error::EmptyLexicon => write!(f, "empty lexicon"),
            Error::NoPath { len } => write!(f, "no decode path (input length {len})"),
            Error::MissingSeparator { line_len } => {
                write!(f, "missing separator (line length {line_len})")
            }
            Error::BadOverlayRow { line_len } => write!(f, "bad overlay row (line length {line_len})"),
            Error::OverlayDuplicate { word_len } => {
                write!(f, "overlay duplicates a base entry (word length {word_len})")
            }
            Error::BadVariants { line } => write!(f, "bad variants table (line {line})"),
            Error::BadForms { line } => write!(f, "bad forms table (line {line})"),
            Error::BadFormsExtra { line } => write!(f, "bad forms-extra table (line {line})"),
            Error::BadAccept { line } => write!(f, "bad accept file (line {line})"),
            Error::AcceptMismatch { row } => write!(f, "accept file does not match the rows (row {row})"),
            Error::BadVariantOrder { line } => write!(f, "bad variant-order table (line {line})"),
            Error::LayerColloqRow { row } => write!(f, "a colloquial row in the pack rows (row {row}): the packs may not hold them"),
            Error::LexiconCap(e) => write!(f, "the always-on lexicon exceeds a cap of lexicon-core.sjlx ({e:?})"),
        }
    }
}
impl std::error::Error for Error {}

/// `ph!(ID)`: time the rest of the enclosing block as phase `ID` (core/src/phase.rs); nothing without the `phase-timing` feature.
macro_rules! ph {
    ($id:ident) => {
        #[cfg(feature = "phase-timing")]
        let _ph = crate::phase::span(crate::phase::$id);
    };
}
/// `lap!("name")`: a startup lap (core/src/phase.rs).
macro_rules! lap {
    ($n:expr) => {
        #[cfg(feature = "phase-timing")]
        crate::phase::lap($n);
    };
}
pub(crate) use lap;
pub(crate) use ph;

pub type Syls = Vec<String>;

/// The lexicon as its users see it: the always-on rows (`Core`: the base, the overlay, the sandhi and the names layers), read-only and shared
/// between engines, and over it the rows of the enabled packs (`Layer`), looked up at query time. A lexicon parsed from text alone has no layer.
/// Positions: a reading index below `core.readings.len()` is a core reading, one from there on a reading only the layer has; an entry position
/// below `core.ents.len()` is a core entry, one from there on a layer entry. A core reading the layer replaces (`Layer::over`) keeps its index
/// and answers with the layer's entries.
pub struct Lexicon {
    pub max_len: usize,
    core: Arc<Core>,
    layer: Option<Layer>,
    /// The overlay rows tagged `manual` (the core's, then the layer's) and the rerank-protect rows (`with_protected`; docs/spec/decoder.md §7),
    /// shared with every rerank job of an engine built on this lexicon.
    manual: Arc<ManualSet>,
    /// Fuzzy input tables (docs/spec/decoder.md §6.2), built once, at the first lookup that needs them (`tol`): a
    /// lexicon that is only ever read without fuzzy input never builds them.
    tol: OnceLock<fuzzy::Tolerance>,
}

/// A core's tables as the builder makes them (layout in docs/spec/lexicon-and-packs.md §1.3): syllables are interned ids; readings are sorted
/// id sequences with contiguous entry ranges; words live in one string pool. `Core::from_parts` writes them into one `SJLX0001` image
/// (docs/spec/lexicon-binary.md) and reads the core from it; `Core::to_parts` decodes them back.
struct CoreParts {
    max_len: usize,
    syl_ids: HashMap<String, u32>,
    syl_names: Vec<String>,
    key_pool: Vec<u32>,
    readings: Vec<Reading>,
    ents: Vec<Ent>,
    words: String,
    /// Entry positions of each distinct word's by_word winner, sorted by word bytes.
    by_word: Vec<u32>,
    /// The overlay rows tagged `manual`, as parsed.
    manual: ManualSet,
    /// The variant-order rows (docs/spec/decoder.md §2.3) the lexicon was built with, each with its reading index, in the table's row order
    /// (the order `lm.rs` applies them and `variant_rows` lists them); empty without a table.
    variants: Vec<(usize, VariantRow)>,
    /// The colloquial rows (overlay rows tagged `tone3::COLLOQ_TAG`; docs/spec/decoder.md §8.7), kept apart from everything above: their readings sorted like
    /// `readings` (keys in `key_pool`, entries in `ents[main_ents..]`), and the syllables only they use, numbered after `syl_names`. Nothing but
    /// `colloq_range` finds them, so a lexicon read without it is the lexicon without these rows (the switch off, `Engine::set_tone3`).
    colloq: Vec<Reading>,
    colloq_syls: HashMap<String, u32>,
    main_ents: usize,
    /// Bit `wi` is set when the `wi`-th word of `by_word` came in through overlay-add.tsv or an enabled pack and mcbpmf-data.txt lacks it
    /// (`is_overlay_only`; the colloquial term's k, docs/spec/semantic-rerank.md §4). Sandhi, names and `--extra-overlay` rows do not set it.
    /// A core is built from the always-on files, so only overlay-add.tsv rows (and the packs' rows of a lexicon parsed from one text) set it here.
    overlay_bits: Vec<u64>,
    /// The words of that kind that sit in no `by_word` entry: colloquial-tagged rows the lexicon dropped (their word does not have one
    /// character per syllable). Sorted; empty for the shipped data.
    overlay_extra: Box<[Box<str>]>,
    /// Length of the string pool after the base rows (the rows before the overlay): an entry whose string starts below it is a base row.
    base_pool: u32,
}

/// The bytes a core reads its large tables from: one `SJLX0001` image (docs/spec/lexicon-binary.md), built in memory from the text
/// (`Core::from_parts`) or mapped read-only from `lexicon-core.sjlx` (`lexbin::open`). The mapping is unmapped with the last core that holds it.
enum CoreBytes {
    Owned(Box<[u8]>),
    Mapped(mmap::Mapped),
}

/// Where a table read in place sits in the image: its first byte and how many elements it has.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Tab {
    off: usize,
    n: usize,
}

/// The always-on lexicon, read-only and shared (`CoreParts` is what it holds). The large tables (`readings`, `ents`, the string pool `words`,
/// `by_word`, `colloq`, `overlay_bits`, the key pool) stay in the image and each element is decoded little-endian where it is read; the syllable
/// tables and the small tables are decoded to the heap when the core is made (docs/spec/lexicon-binary.md §5).
struct Core {
    bytes: CoreBytes,
    max_len: usize,
    syl_ids: HashMap<String, u32>,
    syl_names: Vec<String>,
    key_pool: Tab,
    readings: Tab,
    ents: Tab,
    words: Tab,
    by_word: Tab,
    manual: ManualSet,
    variants: Vec<(usize, VariantRow)>,
    colloq: Tab,
    colloq_syls: HashMap<String, u32>,
    main_ents: usize,
    overlay_bits: Tab,
    overlay_extra: Box<[Box<str>]>,
    base_pool: u32,
    /// The image's header fields that are not tables (docs/spec/lexicon-binary.md §2).
    meta: lexbin::Meta,
}

/// The key of a reading: its syllable ids, each read little-endian from the 4 bytes it has in the image's key pool (or the layer's), where it is
/// used. No `unsafe` and no reinterpreted slice: the bytes need no alignment. Two keys, or a key and a list of ids, compare by the decoded
/// numbers in order (the bytes of an id above 255 do not sort like the number), which is the order the readings are sorted in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyIds<'a>(&'a [[u8; 4]]);

impl<'a> KeyIds<'a> {
    /// The key in `bytes` (4 per id; a tail shorter than 4 is not read).
    fn of(bytes: &'a [u8]) -> KeyIds<'a> {
        KeyIds(bytes.as_chunks::<4>().0)
    }
    #[inline]
    pub(crate) fn len(self) -> usize {
        self.0.len()
    }
    #[inline]
    pub(crate) fn first(self) -> Option<u32> {
        self.0.first().map(|b| u32::from_le_bytes(*b))
    }
    #[inline]
    pub(crate) fn iter(self) -> impl DoubleEndedIterator<Item = u32> + ExactSizeIterator + Clone + 'a {
        self.0.iter().map(|b| u32::from_le_bytes(*b))
    }
    #[inline]
    pub(crate) fn cmp_ids(self, ids: &[u32]) -> std::cmp::Ordering {
        self.iter().cmp(ids.iter().copied())
    }
}

impl PartialEq for KeyIds<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl Eq for KeyIds<'_> {}
impl PartialOrd for KeyIds<'_> {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for KeyIds<'_> {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.iter().cmp(o.iter())
    }
}

/// `slice::binary_search_by` over the indices `0..n` (a table read in place is no slice). The keys it is used on are unique, so the answer is
/// the one `binary_search_by` gives.
fn search(n: usize, cmp: impl Fn(usize) -> std::cmp::Ordering) -> Result<usize, usize> {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let m = lo + (hi - lo) / 2;
        match cmp(m) {
            std::cmp::Ordering::Less => lo = m + 1,
            std::cmp::Ordering::Greater => hi = m,
            std::cmp::Ordering::Equal => return Ok(m),
        }
    }
    Err(lo)
}

/// `slice::partition_point` over the indices `0..n`.
fn partition(n: usize, pred: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let m = lo + (hi - lo) / 2;
        if pred(m) { lo = m + 1 } else { hi = m }
    }
    lo
}

/// Reading `i` of the table `t` of the image `b`.
#[inline]
fn reading_at(b: &[u8], t: Tab, i: usize) -> Reading {
    let at = t.off + i * 12;
    Reading { key_off: le32(b, at), key_len: le32(b, at + 4), start: le32(b, at + 8) }
}

/// The key of `r`, read in place from the key pool of the image `b`; empty for a range outside the pool (a validated image has none).
#[inline]
fn key_at<'a>(b: &'a [u8], key_pool: Tab, r: &Reading) -> KeyIds<'a> {
    let (off, len) = (r.key_off as usize, r.key_len as usize);
    if off + len > key_pool.n {
        return KeyIds(&[]);
    }
    KeyIds::of(b.get(key_pool.off + off * 4..key_pool.off + (off + len) * 4).unwrap_or(&[]))
}

/// The keys of a lexicon's readings (`Lexicon::keys`), with where they are (the image's bytes, the two tables, the layer) found once: a scan
/// that reads a key per entry (`predict::tiered`) pays for the walk from the lexicon to its image once, not at every entry.
#[derive(Clone, Copy)]
pub(crate) struct Keys<'a> {
    b: &'a [u8],
    readings: Tab,
    key_pool: Tab,
    layer: Option<&'a Layer>,
}

impl<'a> Keys<'a> {
    /// The key of reading `r` (`Lexicon::key_of`).
    #[inline]
    pub(crate) fn key_of(&self, r: usize) -> KeyIds<'a> {
        if r < self.readings.n {
            key_at(self.b, self.key_pool, &reading_at(self.b, self.readings, r))
        } else {
            let l = self.layer.expect("a layer reading index");
            let x = &l.readings[r - self.readings.n];
            KeyIds(&l.key_pool[x.key_off as usize..(x.key_off + x.key_len) as usize])
        }
    }
}

/// Little-endian reads; a range past the end reads as zeros (a validated image never asks for one).
#[inline]
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b.get(at..at + 4).and_then(|s| s.try_into().ok()).unwrap_or([0; 4]))
}
#[inline]
fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b.get(at..at + 8).and_then(|s| s.try_into().ok()).unwrap_or([0; 8]))
}

/// The rows of the enabled packs over a `Core` (docs/spec/lexicon-and-packs.md §1.1): every reading whose entry list differs from the core's
/// (it holds a pack row, or a core entry there has the string of a pack word, which the cap then treats differently) is kept whole here, sorted as
/// the lexicon built from one text sorts it. Nothing in the core is copied but the entries of those readings. The evaluation CLI's
/// `--extra-overlay` rows join the packs' rows here.
struct Layer {
    /// The syllables only the packs have (ids continue the core's `syl_names`; the colloquial syllables of the core are a separate number
    /// space, `Core::colloq_syls`), and every syllable name (the core's, then these) when there is one.
    syl_ids: HashMap<String, u32>,
    syl_names: Vec<String>,
    /// The keys of `readings`, each id as its 4 little-endian bytes (what `KeyIds` reads, like the core's pool).
    key_pool: Vec<[u8; 4]>,
    /// The readings only the packs have, sorted by syllable ids; `start` is an offset into `ents`.
    readings: Vec<Reading>,
    /// The core readings this layer replaces: (core reading index, start in `ents`, entry count), sorted by reading index; their entries come first in `ents`.
    over: Vec<(u32, u32, u32)>,
    /// One bit per core reading: it is in `over`.
    over_bits: Vec<u64>,
    /// Entries of `over`'s readings, then of `readings`. `off` below the core's pool length points into the core's pool, else into `words`.
    ents: Vec<Ent>,
    /// Per entry of `ents`: the core entry position it copies, `u32::MAX` for a pack row.
    src: Vec<u32>,
    words: String,
    /// by_word winners (entry positions in the view's numbering) of every word whose winner the layer decides, sorted by word bytes.
    by_word: Vec<u32>,
    /// One bit per word of `by_word` (the layer's own table): `is_overlay_only` of the word (the colloquial term's k).
    overlay_bits: Vec<u64>,
    /// The words of the layer's rows that the core has too (rare: the pack builders keep their words out of every always-on layer), each
    /// with its `flags`.
    hit: HashMap<String, u8>,
    /// Per entry of `ents` that is a layer row (0 for a copy): what the cap needs to know of the row's word (docs/spec/decoder.md §2.5),
    /// by string, so every row of a word carries the same bits: `ROW_EXEMPT` (a row of the word is of the packs whose unseen words keep their
    /// score), `ROW_FORCED` (a row of the word of those packs is tagged `lm::PACK_OOV_TAG`; the tag means nothing on any other row, as in
    /// `CappedLexicon::with_packs`) and `ROW_PACK` (a row of the word is a pack row, as opposed to an `--extra-overlay` row).
    flags: Vec<u8>,
    /// Whether a row reads one syllable (the reading table then cannot be the core's).
    single: bool,
    /// One bit per index of the core's `by_word`: this layer's `by_word` has that word (so a core word the layer leaves alone is answered by
    /// the core's table alone, at the cost of this bit).
    over_words: Vec<u64>,
    /// A filter over the keys of `readings` (one bit per `key_hash`, `FILTER_BITS` bits): a span that is no core reading and misses here is no
    /// reading at all, without the search. Most spans the decoder tries are no reading.
    filter: Vec<u64>,
}

pub(crate) const ROW_EXEMPT: u8 = 1;
pub(crate) const ROW_FORCED: u8 = 2;
pub(crate) const ROW_PACK: u8 = 4;

const FILTER_BITS: usize = 1 << 19;

/// The first index in `lo..n` where `less` is false (`less` is true on a prefix), found by doubling steps from `lo` and a binary search in
/// the last step: for walking a sorted table alongside sorted lookups, where the next answer is near the last one.
pub(crate) fn gallop(lo: usize, n: usize, less: impl Fn(usize) -> bool) -> usize {
    let (mut a, mut b, mut step) = (lo, lo, 1);
    while b < n && less(b) {
        a = b + 1;
        b += step;
        step *= 2;
    }
    b = b.min(n);
    while a < b {
        let m = (a + b) / 2;
        if less(m) { a = m + 1 } else { b = m }
    }
    a
}

/// FNV-1a over the syllable ids, folded to `FILTER_BITS`.
fn key_hash(ids: &[u32]) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for &i in ids {
        h = (h ^ i as u64).wrapping_mul(0x100000001b3);
    }
    (h ^ (h >> 29)) as usize % FILTER_BITS
}

/// The words added by hand (`manual` rows of overlay-add.tsv) and the rerank-protect words (`Lexicon::with_protected`) as (word, reading):
/// the small model's rerank must not take one out of the n-gram's first choice (`tinylm::manual_mask`). Built where the lexicon is loaded
/// (`Lexicon::parse_with`, then `engine::load_lexicon_split` adds the protect rows), so the engine and the evaluation CLI share it.
/// A row whose word does not have one character per syllable is not kept (the lexicon guarantees it for the shipped rows).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ManualSet {
    words: Vec<(Vec<char>, Vec<String>)>,
}

impl ManualSet {
    /// A set of (word, reading with `-` between the syllables) pairs; for tests.
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> ManualSet {
        let mut set = ManualSet::default();
        pairs.into_iter().for_each(|(w, r)| set.push(w, r));
        set
    }

    fn push(&mut self, word: &str, reading: &str) {
        let chars: Vec<char> = word.chars().collect();
        let syls: Vec<String> = reading.split('-').map(String::from).collect();
        if chars.len() == syls.len() {
            self.words.push((chars, syls));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// The (word, syllables) pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&[char], &[String])> {
        self.words.iter().map(|(w, r)| (w.as_slice(), r.as_slice()))
    }
}

/// One row of `data/lexicon/variant-order.tsv` (docs/spec/decoder.md §2.3): under `reading`, the lexicon score of `less` (the
/// spelling people type less) is at most that of `more` minus `VARIANT_GAP`. Mirrored by `load_variant_order` in reference/proto/ime.py.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantRow {
    pub reading: Vec<String>,
    pub less: String,
    pub more: String,
}

/// The gap the variant-order rows keep between the two spellings' scores.
pub const VARIANT_GAP: f64 = 0.01;

/// The parsed variant-order table. `parse` is as strict as the Python loader: 4 fields without surrounding whitespace, a (reading, less)
/// key only once, less != more, no `more` that is another row's `less` (no chains). That both spellings exist under the reading is
/// checked where the table meets a lexicon (`Lexicon::parse_with_variants`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariantOrder {
    rows: Vec<(usize, VariantRow)>,
}

impl VariantOrder {
    /// `Err(BadVariantOrder { line })` names the first bad line (1-based).
    pub fn parse(text: &str) -> Result<VariantOrder, Error> {
        let mut rows: Vec<(usize, VariantRow)> = Vec::new();
        for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty() && !l.starts_with('#')) {
            let bad = Error::BadVariantOrder { line: i + 1 };
            let f: Vec<&str> = line.split('\t').collect();
            let [reading, less, more, source] = f[..] else { return Err(bad) };
            let edge = |s: &str| s.is_empty() || s.starts_with(lm::DEMOTE_EDGE) || s.ends_with(lm::DEMOTE_EDGE);
            if [reading, less, more, source].into_iter().any(edge) || less == more || rows.iter().any(|(_, r)| r.reading.join("-") == reading && r.less == less) {
                return Err(bad);
            }
            rows.push((i + 1, VariantRow { reading: reading.split('-').map(String::from).collect(), less: less.to_string(), more: more.to_string() }));
        }
        for (line, r) in &rows {
            if rows.iter().any(|(_, o)| o.less == r.more) {
                return Err(Error::BadVariantOrder { line: *line });
            }
        }
        Ok(VariantOrder { rows })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reading {
    key_off: u32,
    key_len: u32,
    start: u32,
}

#[derive(Clone, Copy, Debug)]
struct Ent {
    off: u32,
    len: u32,
    score: f64,
}

/// File-order row while parsing: an `Ent` plus where its reading ids sit in the key pool.
struct Raw {
    ent: Ent,
    key_off: u32,
    key_len: u32,
}

/// Where an overlay row comes from (`Builder::feed_overlay`, and the parts of a layer, `Lexicon::with_layer_parts`): only `Overlay`, `PackOov`
/// and `PackOther` rows count for `Lexicon::is_overlay_only`. `PackOov` is a row of an enabled `PACK_OOV` pack (the text `engine::read_packs_split`
/// reads first), `PackOther` one of any other pack.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayLayer {
    Overlay,
    Sandhi,
    Names,
    PackOov,
    PackOther,
    Extra,
}

const SRC_BASE: u8 = 1;
const SRC_OVL_PACK: u8 = 2;

/// Streaming lexicon builder: `feed_base` once, `feed_overlay` per layer in file order (each text can be dropped right after), then `finish`.
/// Feeding the layers one by one is the same as feeding their concatenation.
#[derive(Default)]
pub(crate) struct Builder {
    syl_ids: HashMap<String, u32>,
    syl_names: Vec<String>,
    key_pool: Vec<u32>,
    raw: Vec<Raw>,
    words: String,
    /// `SRC_*` flags of each row of `raw`.
    src: Vec<u8>,
    base_n: usize,
    /// Length of `words` after the base rows (`finish_base`): a row whose string starts below it is a base row (`Core::base_pool`).
    base_pool: u32,
    /// The base score error, reported first (`parse` returned it before reading any overlay row).
    bad_base: Option<Error>,
    /// A bad overlay row stops reading the overlay (later layers too) but is reported only if no earlier row is a duplicate.
    bad_row: Option<Error>,
    manual: ManualSet,
    /// The colloquial rows (reading, word, score, counts for `is_overlay_only`) in file order, put in after everything else (`finish`).
    colloq: Vec<(String, String, f64, bool)>,
}

impl Builder {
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
        self.raw.push(Raw { ent, key_off, key_len: self.key_pool.len() as u32 - key_off });
        self.src.push(src);
    }

    pub(crate) fn feed_base_line(&mut self, line: &str) {
        if self.bad_base.is_some() || matches!(line.chars().next(), Some('#') | Some('_')) {
            return;
        }
        let mut it = line.split_whitespace();
        let (Some(reading), Some(word), Some(score), None) = (it.next(), it.next(), it.next(), it.next()) else {
            return;
        };
        if word.chars().count() != reading.split('-').count() {
            return;
        }
        // A score that is not a finite number (`parse` takes `NaN` and `inf`) is refused like any other bad score: the image check refuses
        // it too (docs/spec/lexicon-binary.md §4, invariant 16), and a NaN is no total order for the sorts below.
        let Some(score) = score.parse::<f64>().ok().filter(|s| s.is_finite()) else {
            self.bad_base = Some(Error::BadScore { token_len: score.chars().count() });
            return;
        };
        self.push(reading, word, score, SRC_BASE);
    }

    pub(crate) fn finish_base(&mut self) {
        self.base_n = self.raw.len();
        self.base_pool = self.words.len() as u32;
    }

    /// The rows of mcbpmf-data.txt (`reading word score`, whitespace separated; `#` / `_` lines, other field counts and rows without one
    /// syllable per character are skipped).
    pub(crate) fn feed_base(&mut self, text: &str) {
        for line in text.lines() {
            self.feed_base_line(line);
            if self.bad_base.is_some() {
                break;
            }
        }
        self.finish_base();
    }

    /// One row `reading\tword\tscore\ttag` of a layer; nothing once a bad base score or a bad overlay row has been seen.
    pub(crate) fn feed_overlay_line(&mut self, line: &str, layer: OverlayLayer) {
        if self.bad_base.is_some() || self.bad_row.is_some() {
            return;
        }
        let counts = matches!(layer, OverlayLayer::Overlay | OverlayLayer::PackOov | OverlayLayer::PackOther);
        // The rows carry `tone3::DELTA_NEUTRAL`; the evaluation CLI's `--neutral-delta` moves them with the constant (0.0 otherwise).
        let shift = tone3::DELTA_NEUTRAL - tone3::neutral_delta();
        match overlay_row(line) {
            Some((r, w, s, tag)) if tag == tone3::COLLOQ_TAG => self.colloq.push((r.to_string(), w.to_string(), s + shift, counts)),
            Some((r, w, s, tag)) => {
                self.push(r, w, s, if counts { SRC_OVL_PACK } else { 0 });
                if tag == MANUAL_TAG {
                    self.manual.push(w, r);
                }
            }
            None => self.bad_row = Some(Error::BadOverlayRow { line_len: line.chars().count() }),
        }
    }

    /// Overlay rows of one layer, appended in file order.
    pub(crate) fn feed_overlay(&mut self, text: &str, layer: OverlayLayer) {
        for line in text.lines() {
            self.feed_overlay_line(line, layer);
        }
    }
}

/// (reading, word, score, tag) of an overlay row.
fn overlay_row(line: &str) -> Option<(&str, &str, f64, &str)> {
    let mut it = line.split('\t');
    let (Some(r), Some(w), Some(s), Some(tag), None) = (it.next(), it.next(), it.next(), it.next(), it.next()) else {
        return None;
    };
    // A score that is not a finite number makes the row a bad row (as in `Builder::feed_base_line`).
    Some((r, w, s.parse::<f64>().ok().filter(|s| s.is_finite())?, tag))
}

/// The tag of the rows `ManualSet` collects (tools/build_overlay.py puts overlay-manual.tsv in with it).
const MANUAL_TAG: &str = "manual";

impl Lexicon {
    pub fn parse(text: &str) -> Result<Lexicon, Error> {
        Self::parse_with(text, None)
    }

    /// Parsed from one text in layers, each with the kind of its rows (which of them count for `is_overlay_only`): the lexicon the pack layer is
    /// compared with in the tests (`parse_with_variants` takes every overlay row as an `OverlayLayer::Overlay` row).
    #[doc(hidden)]
    pub fn parse_layers(base: &str, layers: &[(&str, OverlayLayer)], variants: Option<&VariantOrder>) -> Result<Lexicon, Error> {
        let mut b = Builder::default();
        b.feed_base(base);
        for &(text, layer) in layers {
            b.feed_overlay(text, layer);
        }
        b.finish(variants, apply_variant_order)
    }

    /// Base parse, then overlay rows `reading\tword\tscore\ttag` appended in file order, then one stable sort.
    pub fn parse_with(text: &str, overlay: Option<&str>) -> Result<Lexicon, Error> {
        Self::parse_with_variants(text, overlay, None)
    }

    /// `parse_with`, then the variant-order rows (docs/spec/decoder.md §2.3): before sorting, under each row's reading the score of
    /// `less` becomes min(its score, `more`'s score - `VARIANT_GAP`). A row naming a spelling the lexicon lacks under that reading is an error.
    pub fn parse_with_variants(text: &str, overlay: Option<&str>, variants: Option<&VariantOrder>) -> Result<Lexicon, Error> {
        Self::parse_applying(text, overlay, variants, apply_variant_order)
    }

    /// `parse_with_variants` with the variant-order step given, so a test can build the lexicon with the step as it was written before.
    fn parse_applying(text: &str, overlay: Option<&str>, variants: Option<&VariantOrder>, apply: ApplyVariants) -> Result<Lexicon, Error> {
        let mut b = Builder::default();
        b.feed_base(text);
        b.feed_overlay(overlay.unwrap_or(""), OverlayLayer::Overlay);
        b.finish(variants, apply)
    }
}

/// The variant-order step of `Builder::finish`: the rows of the table applied to the file-order rows (`raw`) in table order.
type ApplyVariants = fn(&mut [Raw], &str, &[u32], &HashMap<String, u32>, &[(usize, VariantRow)]) -> Result<(), Error>;

fn apply_variant_order(raw: &mut [Raw], words: &str, key_pool: &[u32], syl_ids: &HashMap<String, u32>, var_rows: &[(usize, VariantRow)]) -> Result<(), Error> {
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

/// The step as it was before the one-pass rewrite (every variant row scanned all rows twice), kept for the test that builds both ways.
#[cfg(test)]
fn apply_variant_order_scanning(raw: &mut [Raw], words: &str, key_pool: &[u32], syl_ids: &HashMap<String, u32>, var_rows: &[(usize, VariantRow)]) -> Result<(), Error> {
    let n = raw.len();
    for (line, v) in var_rows {
        let bad = Error::BadVariantOrder { line: *line };
        let ids: Vec<u32> = v.reading.iter().map(|s| syl_ids.get(s).copied().ok_or(bad.clone())).collect::<Result<_, _>>()?;
        let at = |w: &str| -> Vec<usize> {
            (0..n)
                .filter(|&f| {
                    let r = &raw[f];
                    r.ent.len as usize == w.len()
                        && &words[r.ent.off as usize..(r.ent.off + r.ent.len) as usize] == w
                        && key_pool[r.key_off as usize..(r.key_off + r.key_len) as usize] == ids[..]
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

impl Builder {
    pub(crate) fn finish(self, variants: Option<&VariantOrder>, apply: ApplyVariants) -> Result<Lexicon, Error> {
        let Builder { syl_ids, syl_names, key_pool, mut raw, words, src, base_n, base_pool, bad_base, bad_row, manual, colloq: colloq_rows } = self;
        if let Some(e) = bad_base {
            return Err(e);
        }
        let n = raw.len();
        // What the colloquial rows will add (the rows whose word has one character per syllable, the readings they sit under), so `ents`,
        // `words`, `fkeys` and `colloq` are allocated once at their final size instead of growing past it.
        let (colloq_ents, colloq_word_bytes, colloq_fkeys, colloq_readings) = {
            let (mut cnt, mut wbytes, mut fklen, mut rc) = (0usize, 0usize, 0usize, 0usize);
            let mut seen: HashSet<&str> = HashSet::new();
            for (r, w, _, _) in &colloq_rows {
                let klen = r.split('-').count();
                if w.chars().count() == klen {
                    cnt += 1;
                    wbytes += w.len();
                    if seen.insert(r.as_str()) {
                        rc += 1;
                        fklen += klen;
                    }
                }
            }
            (cnt, wbytes, fklen, rc)
        };
        // Variant order, on the file-order rows, before by_word and the per-reading sort read the scores.
        apply(&mut raw, &words, &key_pool, &syl_ids, variants.map_or(&[][..], |v| &v.rows[..]))?;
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
        let nw = (0..n).filter(|&i| i == 0 || word(widx[i]) != word(widx[i - 1])).count();
        let mut winners: Vec<u32> = Vec::with_capacity(nw);
        // Per distinct word (`by_word` index `wi`): the bit of `overlay_only` (some overlay or pack row, no base row) and of "has a base row".
        let mut overlay_bits = vec![0u64; nw / 64 + 1];
        let mut base_bits = vec![0u64; nw / 64 + 1];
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
        let (reading_count, main_fkeys) = {
            let (mut rc, mut fk) = (0usize, 0usize);
            for p in 0..n {
                if p == 0 || key(order[p]) != key(order[p - 1]) {
                    rc += 1;
                    fk += key(order[p]).len();
                }
            }
            (rc, fk)
        };
        let mut readings: Vec<Reading> = Vec::with_capacity(reading_count);
        let mut fkeys: Vec<u32> = Vec::with_capacity(main_fkeys + colloq_fkeys);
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
        let mut ents: Vec<Ent> = Vec::with_capacity(n + colloq_ents);
        ents.extend(order.iter().map(|&f| raw[f as usize].ent));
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
                    Ok(wi) => {
                        if base_bits[wi >> 6] >> (wi & 63) & 1 == 0 {
                            overlay_bits[wi >> 6] |= 1 << (wi & 63);
                        }
                    }
                    Err(_) => overlay_extra.push(w.as_str().into()),
                }
            }
        }
        drop(base_bits);
        overlay_extra.sort();
        overlay_extra.dedup();
        let (mut fkeys, mut words) = (fkeys, words);
        words.reserve_exact(colloq_word_bytes);
        // The colloquial rows: their own syllable numbers after the lexicon's, their readings sorted by key (file order kept under one), best score first.
        let mut colloq_syls: HashMap<String, u32> = HashMap::new();
        let mut rows: Vec<(Vec<u32>, Ent)> = Vec::with_capacity(colloq_ents);
        for (reading, word, score) in colloq_rows.iter().map(|(r, w, s, _)| (r.as_str(), w.as_str(), *s)) {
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
        let mut colloq: Vec<Reading> = Vec::with_capacity(colloq_readings);
        for (i, (key, ent)) in rows.iter().enumerate() {
            if i == 0 || rows[i - 1].0 != *key {
                colloq.push(Reading { key_off: fkeys.len() as u32, key_len: key.len() as u32, start: ents.len() as u32 });
                fkeys.extend_from_slice(key);
            }
            ents.push(*ent);
        }
        drop(rows);
        let mut core = CoreParts { max_len, syl_ids, syl_names, key_pool: fkeys, readings, ents, words, by_word, manual, variants: Vec::new(), colloq, colloq_syls, main_ents, overlay_bits, overlay_extra: overlay_extra.into_boxed_slice(), base_pool };
        core.variants = variants.map_or(&[][..], |v| &v.rows[..]).iter().filter_map(|(_, v)| Some((core.find(&core.ids(&v.reading))?, v.clone()))).collect();
        Ok(Lexicon::over(Arc::new(Core::from_parts(core)?)))
    }
}

impl CoreParts {
    fn key_of(&self, r: &Reading) -> &[u32] {
        &self.key_pool[r.key_off as usize..(r.key_off + r.key_len) as usize]
    }
    fn ids(&self, syls: &[String]) -> Vec<u32> {
        syls.iter().map(|s| self.syl_ids.get(s).copied().unwrap_or(u32::MAX)).collect()
    }
    fn find(&self, ids: &[u32]) -> Option<usize> {
        self.readings.binary_search_by(|r| self.key_of(r).cmp(ids)).ok()
    }
}

impl Core {
    /// The core of `parts`, its tables written into one in-memory image (the text route; no file, no hash checked). The tables are consumed
    /// while the image is written (`encode_unhashed`). Text past a cap that `lexbin::decode` counts (or an image past `MAX_FILE`, `LexiconCap(Size)`
    /// from `container`) is an error. The text route never runs `Core::validate`: the invariants only it checks (a reading of over 64
    /// syllables, a syllable name over 32 bytes or with a control character) are enforced by `lexbin build` and by loading a file.
    fn from_parts(parts: CoreParts) -> Result<Core, Error> {
        let max_len = parts.max_len;
        let image = lexbin::encode_unhashed(parts, &lexbin::Meta::default());
        let core = lexbin::decode(CoreBytes::Owned(image.into_boxed_slice())).map_err(Error::LexiconCap)?;
        debug_assert_eq!(core.max_len, max_len, "the decoded max_len is the builder's");
        Ok(core)
    }
    /// Whether the image is a mapped file (`lexicon: source=mmap`) rather than built from the text in memory.
    fn is_mapped(&self) -> bool {
        matches!(self.bytes, CoreBytes::Mapped(_))
    }
    #[inline]
    fn b(&self) -> &[u8] {
        match &self.bytes {
            CoreBytes::Owned(b) => b,
            CoreBytes::Mapped(m) => m,
        }
    }
    fn n_readings(&self) -> usize {
        self.readings.n
    }
    fn n_ents(&self) -> usize {
        self.ents.n
    }
    fn n_words(&self) -> usize {
        self.by_word.n
    }
    fn n_colloq(&self) -> usize {
        self.colloq.n
    }
    fn pool_len(&self) -> usize {
        self.words.n
    }
    #[inline]
    fn reading_in(&self, t: Tab, i: usize) -> Reading {
        reading_at(self.b(), t, i)
    }
    #[inline]
    fn reading(&self, i: usize) -> Reading {
        self.reading_in(self.readings, i)
    }
    #[inline]
    fn colloq_reading(&self, i: usize) -> Reading {
        self.reading_in(self.colloq, i)
    }
    #[inline]
    fn ent(&self, p: usize) -> Ent {
        let (b, at) = (self.b(), self.ents.off + p * 16);
        Ent { off: le32(b, at), len: le32(b, at + 4), score: f64::from_bits(le64(b, at + 8)) }
    }
    #[inline]
    fn by_word_at(&self, i: usize) -> u32 {
        le32(self.b(), self.by_word.off + i * 4)
    }
    /// The bytes of the pool at (`off`, `len`); empty for a range outside the pool (a validated image has none).
    #[inline]
    fn pool_bytes(&self, off: u32, len: u32) -> &[u8] {
        let (off, len) = (off as usize, len as usize);
        if off + len > self.words.n {
            return &[];
        }
        self.b().get(self.words.off + off..self.words.off + off + len).unwrap_or(&[])
    }
    /// The string of the pool at (`off`, `len`), checked as UTF-8 here; empty when it is none (a validated image has none).
    #[inline]
    fn pool_str(&self, off: u32, len: u32) -> &str {
        std::str::from_utf8(self.pool_bytes(off, len)).unwrap_or("")
    }
    #[inline]
    fn word_bytes(&self, p: usize) -> &[u8] {
        let e = self.ent(p);
        self.pool_bytes(e.off, e.len)
    }
    fn word(&self, p: usize) -> &str {
        let e = self.ent(p);
        self.pool_str(e.off, e.len)
    }
    /// The key of `r`, read in place from the image's key pool; empty for a range outside the pool (a validated image has none).
    #[inline]
    fn key_of(&self, r: &Reading) -> KeyIds<'_> {
        key_at(self.b(), self.key_pool, r)
    }
    fn ids(&self, syls: &[String]) -> Vec<u32> {
        syls.iter().map(|s| self.syl_ids.get(s).copied().unwrap_or(u32::MAX)).collect()
    }
    fn find(&self, ids: &[u32]) -> Option<usize> {
        search(self.readings.n, |i| self.key_of(&self.reading(i)).cmp_ids(ids)).ok()
    }
    fn range(&self, r: usize) -> std::ops::Range<usize> {
        let end = if r + 1 < self.readings.n { self.reading(r + 1).start as usize } else { self.main_ents };
        self.reading(r).start as usize..end
    }
    /// The entry range of colloquial reading `i`.
    fn colloq_range_of(&self, i: usize) -> std::ops::Range<usize> {
        let end = if i + 1 < self.colloq.n { self.colloq_reading(i + 1).start as usize } else { self.ents.n };
        self.colloq_reading(i).start as usize..end
    }
    /// The `by_word` index of `w`.
    fn word_index(&self, w: &str) -> Result<usize, usize> {
        search(self.by_word.n, |i| self.word_bytes(self.by_word_at(i) as usize).cmp(w.as_bytes()))
    }
    fn winner(&self, w: &str) -> Option<usize> {
        self.word_index(w).ok().map(|i| self.by_word_at(i) as usize)
    }
    fn overlay_bit(&self, wi: usize) -> bool {
        le64(self.b(), self.overlay_bits.off + wi / 64 * 8) >> (wi % 64) & 1 == 1
    }
    /// Whether a base row (a row of the first text, before any overlay) has `w`. The scan over the entries (a word whose winning row is an overlay
    /// row may still have a base row) is the rare path: it is taken for a word a pack and the core both have.
    fn in_base(&self, w: &str) -> bool {
        match self.winner(w) {
            None => false,
            Some(p) if self.ent(p).off < self.base_pool => true,
            Some(_) => (0..self.main_ents).map(|p| self.ent(p)).any(|e| e.off < self.base_pool && self.pool_bytes(e.off, e.len) == w.as_bytes()),
        }
    }
    /// `Lexicon::is_overlay_only` for the core alone.
    fn is_overlay_only(&self, w: &str) -> bool {
        match self.word_index(w) {
            Ok(wi) => self.overlay_bit(wi),
            Err(_) => self.overlay_extra.binary_search_by(|x| (**x).cmp(w)).is_ok(),
        }
    }
}

fn bit(bits: &[u64], p: usize) -> bool {
    bits[p / 64] >> (p % 64) & 1 == 1
}

impl Lexicon {
    /// The lexicon of a core alone (no layer).
    fn over(core: Arc<Core>) -> Lexicon {
        Lexicon { max_len: core.max_len, manual: Arc::new(core.manual.clone()), core, layer: None, tol: OnceLock::new() }
    }

    /// This lexicon without its layer (the same core, shared; no rerank-protect rows).
    pub fn core_view(&self) -> Lexicon {
        Lexicon::over(self.core.clone())
    }

    /// Whether `other` is built on the same core (the same allocation).
    pub fn same_core(&self, other: &Lexicon) -> bool {
        Arc::ptr_eq(&self.core, &other.core)
    }

    /// This lexicon's core with the rows of `text` over it as a layer (the enabled packs' rows, then the evaluation-only extra rows: the
    /// text that follows names-add.tsv when the lexicon is parsed from one text). Any layer `self` has is left out; an empty `text` gives the
    /// core alone. The result reads exactly as `parse_with_variants` on the core's text followed by `text` does, errors included
    /// (`OverlayDuplicate` before `BadOverlayRow`). The rerank-protect rows are not carried over (`with_protected` runs on the result).
    pub fn with_layer(&self, text: &str) -> Result<Lexicon, Error> {
        self.with_layer_exempt(text, 0)
    }

    /// `with_layer`, where the first `exempt` bytes of `text` are the rows of the packs the cap exempts (`engine::PACK_OOV`, read first): the
    /// layer remembers which words those are and which are forced, so the capped lexicon and the colloquial word set are built from the
    /// layer alone and nobody keeps the text. Every row of `text` is a pack row.
    pub fn with_layer_exempt(&self, text: &str, exempt: usize) -> Result<Lexicon, Error> {
        // `line` is a slice of `text`, so its address gives its offset.
        let rows: Vec<(&str, OverlayLayer)> = text.lines().map(|l| (l, if (l.as_ptr() as usize - text.as_ptr() as usize) < exempt { OverlayLayer::PackOov } else { OverlayLayer::PackOther })).collect();
        self.with_layer_rows(&rows)
    }

    /// The layer of the texts of `parts`, in this order, each with the kind of its rows (`PackOov`, `PackOther`, and `Extra` for the evaluation
    /// CLI's `--extra-overlay` rows, which are overlay words to the cap but not pack rows).
    pub(crate) fn with_layer_parts(&self, parts: &[(&str, OverlayLayer)]) -> Result<Lexicon, Error> {
        let rows: Vec<(&str, OverlayLayer)> = parts.iter().flat_map(|&(t, k)| t.lines().map(move |l| (l, k))).collect();
        self.with_layer_rows(&rows)
    }

    fn with_layer_rows(&self, input: &[(&str, OverlayLayer)]) -> Result<Lexicon, Error> {
        let core = &self.core;
        if input.is_empty() {
            return Ok(self.core_view());
        }
        let (n, cw) = (core.n_ents(), core.pool_len() as u32);
        let mut l = Layer { syl_ids: HashMap::new(), syl_names: Vec::new(), key_pool: Vec::new(), readings: Vec::new(), over: Vec::new(), over_bits: vec![0; core.n_readings().div_ceil(64)], ents: Vec::new(), src: Vec::new(), words: String::new(), by_word: Vec::new(), overlay_bits: Vec::new(), hit: HashMap::new(), flags: Vec::new(), single: false, over_words: vec![0; core.n_words().div_ceil(64)], filter: vec![0; FILTER_BITS / 64] };
        // The rows, in file order: (key offset, key length) into `keys`, and the entry (its string in the layer's pool).
        let (mut rows, mut keys): (Vec<(u32, u32, Ent)>, Vec<u32>) = (Vec::new(), Vec::new());
        let (mut bad_row, mut manual, mut new_names) = (None, core.manual.clone(), Vec::new());
        // Per row: the cap's bits of the row itself; folded per word below.
        let mut row_flags: Vec<u8> = Vec::new();
        for (at, &(line, kind)) in input.iter().enumerate() {
            let Some((r, w, score, tag)) = overlay_row(line) else {
                bad_row = Some(Error::BadOverlayRow { line_len: line.chars().count() });
                break;
            };
            // A colloquial row (docs/spec/lexicon-and-packs.md §1.5) belongs to the core: the layer does not hold them.
            if tag == tone3::COLLOQ_TAG {
                return Err(Error::LayerColloqRow { row: at + 1 });
            }
            let key_off = keys.len() as u32;
            for syl in r.split('-') {
                let id = match core.syl_ids.get(syl).or_else(|| l.syl_ids.get(syl)) {
                    Some(&i) => i,
                    None => {
                        let i = (core.syl_names.len() + new_names.len()) as u32;
                        l.syl_ids.insert(syl.to_string(), i);
                        new_names.push(syl.to_string());
                        i
                    }
                };
                keys.push(id);
            }
            rows.push((key_off, keys.len() as u32 - key_off, Ent { off: cw + l.words.len() as u32, len: w.len() as u32, score }));
            row_flags.push(match kind {
                OverlayLayer::PackOov => ROW_PACK | ROW_EXEMPT | if tag == lm::PACK_OOV_TAG { ROW_FORCED } else { 0 },
                OverlayLayer::PackOther => ROW_PACK,
                _ => 0,
            });
            l.single |= keys.len() as u32 - key_off == 1;
            l.words.push_str(w);
            if tag == MANUAL_TAG {
                manual.push(w, r);
            }
        }
        let key = |i: u32| {
            let r = &rows[i as usize];
            &keys[r.0 as usize..(r.0 + r.1) as usize]
        };
        let lwords = std::mem::take(&mut l.words);
        let str_at = |e: &Ent| -> &str {
            if e.off < cw || e.len == 0 { core.pool_str(e.off, e.len) } else { &lwords[(e.off - cw) as usize..(e.off - cw + e.len) as usize] }
        };
        // Rows grouped by reading (stable: file order inside a group); a group is a core reading the layer replaces, or a reading of its own.
        let mut order: Vec<u32> = (0..rows.len() as u32).collect();
        order.sort_by(|&a, &b| key(a).cmp(key(b)));
        let mut over: std::collections::BTreeMap<usize, Vec<u32>> = std::collections::BTreeMap::new();
        let mut fresh: Vec<&[u32]> = Vec::new();
        // The groups come in the order of the core's readings, so each is looked for from where the last one was found (`gallop`).
        let (mut s, mut rp) = (0, 0);
        while s < order.len() {
            let mut e = s + 1;
            while e < order.len() && key(order[e]) == key(order[s]) {
                e += 1;
            }
            let k = key(order[s]);
            rp = gallop(rp, core.n_readings(), |i| core.key_of(&core.reading(i)).cmp_ids(k).is_lt());
            if rp < core.n_readings() && core.key_of(&core.reading(rp)).cmp_ids(k).is_eq() {
                over.insert(rp, order[s..e].to_vec());
            } else {
                fresh.push(&order[s..e]);
            }
            s = e;
        }
        // The rows by word (stable: file order inside a word), as runs of one word each; the core's by_word is walked alongside.
        let word = |i: u32| str_at(&rows[i as usize].2);
        let mut by_w: Vec<u32> = (0..rows.len() as u32).collect();
        by_w.sort_by(|&a, &b| word(a).cmp(word(b)));
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut s = 0;
        while s < by_w.len() {
            let mut e = s + 1;
            while e < by_w.len() && word(by_w[e]) == word(by_w[s]) {
                e += 1;
            }
            runs.push((s, e));
            s = e;
        }
        // A pack word the core has too: the cap goes by string, so every core reading that holds it is the layer's as well (docs/spec/lexicon-and-packs.md §1.4).
        let mut hit: HashSet<&str> = HashSet::new();
        let mut wp = 0;
        for &(s, _) in &runs {
            let w = word(by_w[s]);
            wp = gallop(wp, core.n_words(), |i| core.word_bytes(core.by_word_at(i) as usize) < w.as_bytes());
            if wp < core.n_words() && core.word_bytes(core.by_word_at(wp) as usize) == w.as_bytes() {
                hit.insert(w);
            }
        }
        if !hit.is_empty() {
            for r in 0..core.n_readings() {
                if core.range(r).any(|p| hit.contains(core.word(p))) {
                    over.entry(r).or_default();
                }
            }
        }
        // The first pack row (file order) that repeats an earlier row of its reading.
        let mut dup: Option<u32> = None;
        let mut row_pos = vec![0u32; rows.len()];
        let by_score = |a: &(Ent, u32, u32), b: &(Ent, u32, u32)| b.0.score.partial_cmp(&a.0.score).unwrap_or(std::cmp::Ordering::Equal);
        // One reading's rows in file order, (entry, core position or MAX, row or MAX): checked for a repeat, then the stable sort the lexicon gives
        // every reading. The variant-order step has nothing to redo: both spellings of a row are core rows of its reading, and a layer row with
        // the same (reading, word) is a repeat, so the core's scores stand.
        let mut put = |l: &mut Layer, mut list: Vec<(Ent, u32, u32)>, dup: &mut Option<u32>| {
            for q in 0..list.len() {
                let f = list[q].2;
                if f != u32::MAX && list[..q].iter().any(|x| str_at(&x.0) == str_at(&list[q].0)) {
                    *dup = Some(dup.map_or(f, |d| d.min(f)));
                    break;
                }
            }
            list.sort_by(by_score);
            for (e, src, row) in list {
                if row != u32::MAX {
                    row_pos[row as usize] = (n + l.ents.len()) as u32;
                }
                l.ents.push(e);
                l.src.push(src);
            }
        };
        for (&r, packed) in &over {
            let mut list: Vec<(Ent, u32, u32)> = core.range(r).map(|p| (core.ent(p), p as u32, u32::MAX)).collect();
            // Back to file order (the pool grows in file order), what the one-text parse sorts from. The entries are already best first, so
            // only a score that is not a number can make the stable sort below answer differently without this.
            list.sort_by_key(|x| x.0.off);
            list.extend(packed.iter().map(|&i| (rows[i as usize].2, u32::MAX, i)));
            let start = l.ents.len() as u32;
            put(&mut l, list, &mut dup);
            l.over.push((r as u32, start, l.ents.len() as u32 - start));
            l.over_bits[r / 64] |= 1 << (r % 64);
        }
        let mut max_len = core.max_len;
        for g in fresh {
            let k = key(g[0]);
            l.readings.push(Reading { key_off: l.key_pool.len() as u32, key_len: k.len() as u32, start: l.ents.len() as u32 });
            l.key_pool.extend(k.iter().map(|i| i.to_le_bytes()));
            let h = key_hash(k);
            l.filter[h / 64] |= 1 << (h % 64);
            max_len = max_len.max(k.len());
            put(&mut l, g.iter().map(|&i| (rows[i as usize].2, u32::MAX, i)).collect(), &mut dup);
        }
        drop(put);
        if let Some(f) = dup {
            return Err(Error::OverlayDuplicate { word_len: str_at(&rows[f as usize].2).chars().count() });
        }
        if let Some(e) = bad_row {
            return Err(e);
        }
        // The cap's bits per word (every row of a word carries them), and by_word. A word the core has too is worked out over all its entries;
        // any other pack word over its own rows (the first maximum in file order); a copied core winner keeps winning from its new position.
        l.flags = vec![0; l.ents.len()];
        let score_of = |i: u32| l.ents[row_pos[i as usize] as usize - n].score;
        let mut pack_winners: Vec<u32> = Vec::new(); // in word order, as the runs are
        for &(s, e) in &runs {
            let (w, f) = (word(by_w[s]), by_w[s..e].iter().fold(0, |f, &i| f | row_flags[i as usize]));
            by_w[s..e].iter().for_each(|&i| l.flags[row_pos[i as usize] as usize - n] = f);
            if hit.contains(w) {
                l.hit.insert(w.to_string(), f);
            } else {
                let best = by_w[s + 1..e].iter().fold(by_w[s], |b, &i| if score_of(i) > score_of(b) { i } else { b });
                pack_winners.push(row_pos[best as usize]);
            }
        }
        let redo = hit;
        // The core's words the layer's table answers for: a copied core winner, or a word of both parts. Each has its bit in `over_words`
        // (set for every copied entry's word: `winner` falls back to the core's table when the layer has no row for it).
        let mut others: Vec<u32> = Vec::new();
        let mut over_words = std::mem::take(&mut l.over_words);
        for (i, &src) in l.src.iter().enumerate().filter(|(_, &s)| s != u32::MAX) {
            let w = core.word(src as usize);
            let at = core.word_index(w).expect("a core entry's word");
            over_words[at / 64] |= 1 << (at % 64);
            if core.by_word_at(at) == src && !redo.contains(w) {
                others.push((n + i) as u32);
            }
        }
        for w in &redo {
            let at = core.word_index(w).expect("a word of both parts");
            over_words[at / 64] |= 1 << (at % 64);
        }
        l.over_words = over_words;
        if !redo.is_empty() {
            // (pool offset, score, position): the first maximum in file order wins.
            let mut all: HashMap<&str, Vec<(u32, f64, u32)>> = HashMap::new();
            for r in (0..core.n_readings()).filter(|&r| !bit(&l.over_bits, r)) {
                for p in core.range(r) {
                    if let Some(&w) = redo.get(core.word(p)) {
                        let e = core.ent(p);
                        all.entry(w).or_default().push((e.off, e.score, p as u32));
                    }
                }
            }
            for (i, e) in l.ents.iter().enumerate() {
                if let Some(&w) = redo.get(str_at(e)) {
                    all.entry(w).or_default().push((e.off, e.score, (n + i) as u32));
                }
            }
            for v in all.values_mut() {
                v.sort_by_key(|x| x.0);
                let mut cur = v[0];
                for x in &v[1..] {
                    if x.1 > cur.1 {
                        cur = *x;
                    }
                }
                others.push(cur.2);
            }
        }
        // One table sorted by word: the pack words' winners are in order already, the others are few; no word is in both lists.
        let at = |p: u32| if (p as usize) < n { core.word(p as usize) } else { str_at(&l.ents[p as usize - n]) };
        others.sort_by(|&a, &b| at(a).cmp(at(b)));
        let mut winners: Vec<u32> = Vec::with_capacity(pack_winners.len() + others.len());
        let (mut a, mut b) = (pack_winners.iter().copied().peekable(), others.iter().copied().peekable());
        while let (Some(&x), Some(&y)) = (a.peek(), b.peek()) {
            winners.push(if at(x) < at(y) { a.next() } else { b.next() }.unwrap());
        }
        winners.extend(a);
        winners.extend(b);
        // `is_overlay_only` of each word of the table (the colloquial term's k): a word with a pack row counts unless the core has a base row of it;
        // any other word (a copy of a core winner, or a word of `--extra-overlay` rows alone) is as the core has it.
        let mut obits = vec![0u64; winners.len() / 64 + 1];
        for (j, &p) in winners.iter().enumerate() {
            let w = at(p);
            let f = if p as usize >= n && l.src[p as usize - n] == u32::MAX { l.flags[p as usize - n] } else { l.hit.get(w).copied().unwrap_or(0) };
            if if f & ROW_PACK != 0 { !core.in_base(w) } else { core.is_overlay_only(w) } {
                obits[j / 64] |= 1 << (j % 64);
            }
        }
        l.overlay_bits = obits;
        l.by_word = winners;
        l.words = lwords;
        l.words.shrink_to_fit();
        if !new_names.is_empty() {
            l.syl_names = core.syl_names.iter().cloned().chain(new_names).collect();
        }
        Ok(Lexicon { max_len, core: self.core.clone(), layer: Some(l), manual: Arc::new(manual), tol: OnceLock::new() })
    }

    /// How many entries the layer holds (0 without one), and of them how many are copies of core entries.
    pub fn layer_stats(&self) -> (usize, usize, usize, usize) {
        self.layer.as_ref().map_or((0, 0, 0, 0), |l| (l.ents.len(), l.src.iter().filter(|&&s| s != u32::MAX).count(), l.over.len(), l.readings.len()))
    }

    /// The variant-order rows this lexicon was built with (empty without a table).
    pub fn variant_rows(&self) -> impl Iterator<Item = &VariantRow> {
        self.core.variants.iter().map(|(_, v)| v)
    }

    /// The variant-order rows with their reading index.
    pub(crate) fn variants(&self) -> &[(usize, VariantRow)] {
        &self.core.variants
    }

    /// The `manual` words of the overlay this lexicon was built with, plus the rerank-protect words `with_protected` added (empty without
    /// either).
    pub fn manual(&self) -> &Arc<ManualSet> {
        &self.manual
    }

    /// The rerank-protect rows (`data/lexicon/rerank-protect.tsv`, docs/spec/lexicon-and-packs.md §2.12) join the set `manual()` returns,
    /// so the rerank mask (`tinylm::manual_mask`) protects them like the manual words; no score and no entry changes, and a base word is
    /// allowed. Rows are `word<TAB>reading<TAB>note` with the syllables space-separated; `#` lines and blank lines are skipped. A row that is
    /// not three fields, not all Han characters, not one character per syllable, or whose (reading, word) is in no layer of this lexicon is
    /// an error naming the line: a mistyped protect word must not quietly protect nothing.
    pub fn with_protected(mut self, text: &str) -> Result<Lexicon, String> {
        let mut rows = Vec::new();
        for (i, l) in text.lines().enumerate() {
            if l.trim().is_empty() || l.starts_with('#') {
                continue;
            }
            let n = i + 1;
            let f: Vec<&str> = l.split('\t').collect();
            let [w, reading, _] = f[..] else { return Err(format!("line {n}: expected word<TAB>reading<TAB>note")) };
            let syls: Syls = reading.split(' ').filter(|s| !s.is_empty()).map(String::from).collect();
            if w.is_empty() || !w.chars().all(learn::is_han) {
                return Err(format!("line {n}: the word is not all Han characters"));
            }
            if w.chars().count() != syls.len() {
                return Err(format!("line {n}: the word's length differs from its syllable count"));
            }
            if !self.has(&syls, w) {
                return Err(format!("line {n}: the lexicon has no entry for this word under this reading"));
            }
            rows.push((w.to_string(), syls.join("-")));
        }
        let manual = Arc::make_mut(&mut self.manual);
        rows.iter().for_each(|(w, r)| manual.push(w, r));
        Ok(self)
    }

    // The seam between the core and the layer: everything below reads the lexicon through these.

    /// How many entry positions the core has: positions from here on are the layer's.
    pub(crate) fn core_ents(&self) -> usize {
        self.core.n_ents()
    }
    /// The layer's entries (file scores, each reading best first) and, per entry, the core position it copies (`u32::MAX`: a pack row).
    pub(crate) fn layer_ents(&self) -> (&[Ent], &[u32]) {
        self.layer.as_ref().map_or((&[][..], &[][..]), |l| (&l.ents, &l.src))
    }
    /// Per layer entry (the index into `layer_ents`), what the cap needs of it: whether its word is a word of a layer row, and the
    /// `ROW_*` bits of that word. A copied core entry gets them only when a layer row has its string.
    pub(crate) fn layer_cap_class(&self, i: usize, word: &str) -> (bool, u8) {
        let l = self.layer.as_ref().expect("a layer");
        if l.src[i] == u32::MAX { (true, l.flags[i]) } else { l.hit.get(word).map_or((false, 0), |&f| (true, f)) }
    }
    /// The words of the layer's rows (one per row).
    pub fn layer_row_words(&self) -> impl Iterator<Item = &str> + '_ {
        self.layer.iter().flat_map(move |l| l.ents.iter().zip(&l.src).filter(|(_, &s)| s == u32::MAX).map(move |(e, _)| self.str_at(e.off, e.len)))
    }
    /// How many distinct words of the layer's rows the core has too (the pack builders keep it at 0).
    pub fn layer_shared_words(&self) -> usize {
        self.layer.as_ref().map_or(0, |l| l.hit.len())
    }
    /// Whether a row of the layer reads one syllable.
    pub fn layer_has_single(&self) -> bool {
        self.layer.as_ref().is_some_and(|l| l.single)
    }
    /// The core's entry at position `p` (`p < core_ents()`; file score, each reading best first), decoded from the image.
    pub(crate) fn core_ent(&self, p: usize) -> Ent {
        self.core.ent(p)
    }
    /// Where this lexicon's core came from: `mmap` (a mapped `lexicon-core.sjlx`) or `text` (built from the text files).
    pub fn core_source(&self) -> &'static str {
        if self.core.is_mapped() { "mmap" } else { "text" }
    }
    /// The content hash in the header of the `lexicon-core.sjlx` this lexicon's core is mapped from; `None` for a core built from the text
    /// (its in-memory image has no hash). What `predidx-core.sjpi` is bound to.
    pub(crate) fn core_image_hash(&self) -> Option<[u8; 32]> {
        let b = self.core.b();
        self.core.is_mapped().then(|| b.get(lexbin::HASH_AT..lexbin::HASH_AT + 32).and_then(|h| h.try_into().ok())).flatten()
    }
    /// The reading indices whose entries are the layer's: the core readings it replaces, then its own.
    pub(crate) fn layer_readings(&self) -> impl Iterator<Item = usize> + '_ {
        let rc = self.core.n_readings();
        self.layer.iter().flat_map(move |l| l.over.iter().map(|o| o.0 as usize).chain(rc..rc + l.readings.len()))
    }
    /// Whether the layer holds the entries of reading `r`.
    pub(crate) fn in_layer(&self, r: usize) -> bool {
        self.layer.as_ref().is_some_and(|l| r >= self.core.n_readings() || bit(&l.over_bits, r))
    }
    pub(crate) fn has_layer(&self) -> bool {
        self.layer.is_some()
    }
    fn ent(&self, p: usize) -> Ent {
        let n = self.core.n_ents();
        if p < n { self.core.ent(p) } else { self.layer.as_ref().expect("a layer entry position").ents[p - n] }
    }
    /// The string at a pool offset: the core's pool, or the layer's past its end.
    pub(crate) fn str_at(&self, off: u32, len: u32) -> &str {
        let cw = self.core.pool_len() as u32;
        if off < cw || len == 0 {
            self.core.pool_str(off, len)
        } else {
            &self.layer.as_ref().expect("a layer string offset").words[(off - cw) as usize..(off - cw + len) as usize]
        }
    }
    fn word(&self, p: usize) -> &str {
        let e = self.ent(p);
        self.str_at(e.off, e.len)
    }
    pub(crate) fn n_readings(&self) -> usize {
        self.core.n_readings() + self.layer.as_ref().map_or(0, |l| l.readings.len())
    }
    #[inline]
    pub(crate) fn key_of(&self, r: usize) -> KeyIds<'_> {
        self.keys().key_of(r)
    }
    /// The keys of this lexicon's readings, for a loop that reads many (`Keys`).
    #[inline]
    pub(crate) fn keys(&self) -> Keys<'_> {
        Keys { b: self.core.b(), readings: self.core.readings, key_pool: self.core.key_pool, layer: self.layer.as_ref() }
    }
    pub(crate) fn syl_names(&self) -> &[String] {
        match &self.layer {
            Some(l) if !l.syl_names.is_empty() => &l.syl_names,
            _ => &self.core.syl_names,
        }
    }
    /// Syllable ids; unknown syllables map to u32::MAX, which no reading contains.
    pub(crate) fn ids(&self, syls: &[String]) -> Vec<u32> {
        syls.iter().map(|s| self.syl_id(s).unwrap_or(u32::MAX)).collect()
    }
    pub(crate) fn find(&self, ids: &[u32]) -> Option<usize> {
        if let Some(r) = self.core.find(ids) {
            return Some(r);
        }
        let l = self.layer.as_ref().filter(|l| bit(&l.filter, key_hash(ids)))?;
        let at = |x: &Reading| KeyIds(&l.key_pool[x.key_off as usize..(x.key_off + x.key_len) as usize]);
        l.readings.binary_search_by(|x| at(x).cmp_ids(ids)).ok().map(|i| self.core.n_readings() + i)
    }
    pub(crate) fn range(&self, r: usize) -> std::ops::Range<usize> {
        let (c, n) = (&self.core, self.core.n_ents());
        match &self.layer {
            Some(l) if r >= c.n_readings() => {
                let i = r - c.n_readings();
                n + l.readings[i].start as usize..n + l.readings.get(i + 1).map_or(l.ents.len(), |x| x.start as usize)
            }
            Some(l) if bit(&l.over_bits, r) => {
                let (_, s, k) = l.over[l.over.binary_search_by_key(&(r as u32), |o| o.0).expect("a replaced reading")];
                n + s as usize..n + (s + k) as usize
            }
            _ => c.range(r),
        }
    }
    /// The entry positions of the colloquial rows under the typed reading `syls` (docs/spec/decoder.md §8.7); `None` when it has none. The one way to them:
    /// the caller is who knows the switch (`Engine::set_tone3`, `--no-tone3`).
    pub(crate) fn colloq_range(&self, syls: &[String]) -> Option<std::ops::Range<usize>> {
        if self.core.n_colloq() == 0 {
            return None;
        }
        let c = &self.core;
        // The core's own two syllable numberings: a syllable that only a pack has is no syllable of a colloquial row.
        let ids: Vec<u32> = syls.iter().map(|s| c.syl_ids.get(s).or_else(|| c.colloq_syls.get(s)).copied().unwrap_or(u32::MAX)).collect();
        let i = search(c.n_colloq(), |i| c.key_of(&c.colloq_reading(i)).cmp_ids(&ids)).ok()?;
        Some(c.colloq_range_of(i))
    }
    /// Whether `w` came in through overlay-add.tsv or an enabled pack and mcbpmf-data.txt lacks it: the words the colloquial term's k counts
    /// (`colloquial::Colloquial::k`). Sandhi, names and `--extra-overlay` rows do not count. The layer's own table first, then the core's.
    pub fn is_overlay_only(&self, w: &str) -> bool {
        if let Some(l) = &self.layer {
            if let Ok(j) = l.by_word.binary_search_by(|&p| self.word(p as usize).cmp(w)) {
                return bit(&l.overlay_bits, j);
            }
        }
        self.core.is_overlay_only(w)
    }
    /// The colloquial rows as (the syllables of the reading, the word), by the readings' text; the pack-layer tests compare them (by the syllables' text, the
    /// two syllable numberings of the colloquial readings being the core's own) and keep the packs' words off them.
    #[doc(hidden)]
    pub fn colloq_rows(&self) -> Vec<(Vec<String>, String)> {
        let c = &self.core;
        let name = |s: u32| c.syl_names.get(s as usize).cloned().or_else(|| c.colloq_syls.iter().find(|&(_, &i)| i == s).map(|(n, _)| n.clone())).expect("a colloquial syllable");
        let mut rows: Vec<(Vec<String>, String)> = self.colloq_ranges().enumerate().flat_map(|(i, range)| {
            let key: Vec<String> = c.key_of(&c.colloq_reading(i)).iter().map(name).collect();
            range.map(move |p| (key.clone(), self.word(p).to_string()))
        }).collect();
        // By the readings' text (the readings are in the order of their syllable numbers, which differ by design); a reading's own rows keep their order.
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }
    /// The entry ranges of all colloquial readings (for `CappedLexicon`, which caps their words like any other).
    pub(crate) fn colloq_ranges(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        let c = &self.core;
        (0..c.n_colloq()).map(move |i| c.colloq_range_of(i))
    }
    /// `entries` with the colloquial rows of `key` too when `colloq` (the switch on), in one list, best first (a tie keeps the plain entry first).
    pub fn entries_with(&self, key: &[String], colloq: bool) -> Vec<(&str, f64)> {
        let mut out = self.entries(key);
        if let Some(r) = self.colloq_range(key).filter(|_| colloq) {
            out.extend(r.map(|p| (self.word(p), self.ent(p).score)));
            out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        }
        out
    }
    /// `has` with the colloquial rows of `key` too when `colloq`.
    pub fn has_with(&self, key: &[String], word: &str, colloq: bool) -> bool {
        self.has(key, word) || (colloq && self.colloq_range(key).is_some_and(|r| r.into_iter().any(|p| self.word(p) == word)))
    }
    fn reading_entries(&self, r: usize) -> impl Iterator<Item = (&str, f64)> {
        self.range(r).map(|p| (self.word(p), self.ent(p).score))
    }
    /// Entry position of the by_word winner.
    fn winner(&self, w: &str) -> Option<usize> {
        let c = &self.core;
        let mine = |l: &Layer| l.by_word.binary_search_by(|&p| self.word(p as usize).cmp(w)).ok().map(|i| l.by_word[i] as usize);
        match (c.word_index(w), &self.layer) {
            // The bit is set for every copied core entry's word; the layer's table has it only when a copy (or a row) is the winner.
            (Ok(i), Some(l)) if bit(&l.over_words, i) => mine(l).or(Some(c.by_word_at(i) as usize)),
            (Ok(i), _) => Some(c.by_word_at(i) as usize),
            (Err(_), l) => l.as_ref().and_then(mine),
        }
    }
    /// Read-only accessors of the prediction index (`predict::Index`), which shares this lexicon's words and readings.
    /// The `by_word` index of `w`, one numbering over both parts: the core's words first (their rank among the distinct words by bytes), then the
    /// layer's own words (the layer's `by_word` index after the core's count). A dense number per distinct word, equal for equal words.
    pub(crate) fn find_wix(&self, w: &str) -> Option<u32> {
        let c = &self.core;
        if let Ok(i) = c.word_index(w) {
            return Some(i as u32);
        }
        let l = self.layer.as_ref()?;
        l.by_word.binary_search_by(|&p| self.word(p as usize).cmp(w)).ok().map(|i| (c.n_words() + i) as u32)
    }
    pub(crate) fn word_by_wix(&self, wix: u32) -> &str {
        let (c, wix) = (&self.core, wix as usize);
        match &self.layer {
            Some(l) if wix >= c.n_words() => self.word(l.by_word[wix - c.n_words()] as usize),
            _ => c.word(c.by_word_at(wix) as usize),
        }
    }
    #[inline]
    pub(crate) fn reading_syl_ids(&self, r: usize) -> KeyIds<'_> {
        self.key_of(r)
    }
    /// The number of distinct words of the core (the length of the core's word bits, `CapMask`).
    pub(crate) fn core_word_count(&self) -> usize {
        self.core.n_words()
    }
    pub(crate) fn main_ents(&self) -> usize {
        self.core.main_ents
    }
    fn reading_of(&self, p: usize) -> usize {
        let (c, n) = (&self.core, self.core.n_ents());
        if p < n {
            return partition(c.n_readings(), |i| c.reading(i).start as usize <= p) - 1;
        }
        let (l, q) = (self.layer.as_ref().expect("a layer entry position"), (p - n) as u32);
        if q < l.readings.first().map_or(l.ents.len() as u32, |r| r.start) {
            l.over[l.over.partition_point(|o| o.1 <= q) - 1].0 as usize
        } else {
            c.n_readings() + l.readings.partition_point(|r| r.start <= q) - 1
        }
    }
    /// The one-syllable readings: (syllable id, entry positions).
    pub(crate) fn single_readings(&self) -> impl Iterator<Item = (u32, std::ops::Range<usize>)> + '_ {
        (0..self.n_readings()).filter_map(|r| Some((self.key_of(r).first().filter(|_| self.key_of(r).len() == 1)?, self.range(r))))
    }
    /// The word and the file score of the entry at `p`.
    pub(crate) fn entry(&self, p: usize) -> (&str, f64) {
        (self.word(p), self.ent(p).score)
    }

    /// The tolerance tables, built on first use. An adjacent-key alternative must have a one-syllable entry (the interned syllables
    /// include the packs', and a pack word may be the only place a syllable stands): the decoder reads an unknown syllable alone through
    /// its alternatives' one-syllable entries, so an alternative without one could leave a composition no path covers.
    fn tol(&self) -> &fuzzy::Tolerance {
        self.tol.get_or_init(|| {
            let single: HashSet<u32> = self.single_readings().map(|(s, _)| s).collect();
            fuzzy::Tolerance::build(self.syl_names(), &single)
        })
    }

    /// Whether `syl` is a syllable of some reading (an interned one; `ids` maps any other to `u32::MAX`).
    pub fn has_syllable(&self, syl: &str) -> bool {
        self.syl_id(syl).is_some()
    }

    /// The interned id of `syl`, `None` for a syllable of no reading (the core's, then the layer's).
    pub fn syl_id(&self, syl: &str) -> Option<u32> {
        self.core.syl_ids.get(syl).or_else(|| self.layer.as_ref().and_then(|l| l.syl_ids.get(syl))).copied()
    }

    /// Whether the lexicon has a one-syllable entry under `syl`: what `finish_syllable` calls "the lexicon has this syllable".
    pub fn has_single(&self, syl: &str) -> bool {
        self.syl_id(syl).is_some_and(|id| self.find(&[id]).is_some())
    }

    /// Every interned syllable (any reading of any entry).
    pub fn syllables(&self) -> &[String] {
        self.syl_names()
    }

    /// Fuzzy sound (bits 0-3 of `flags`): the other lexicon syllables that read as `syl` once the enabled pairs are merged,
    /// sorted by name. Empty for a syllable the lexicon does not have.
    pub fn sound_alts(&self, syl: &str, flags: u32) -> Vec<&str> {
        let Some(id) = self.syl_id(syl) else { return Vec::new() };
        self.tol().sound(id, flags).iter().map(|&i| self.syl_names()[i as usize].as_str()).collect()
    }

    /// Adjacent key: the lexicon syllables that show as `shown` when one key of them is typed as a left/right neighbour in the
    /// same keyboard row (standard layout, composer columns applied), sorted by name.
    pub fn adjacent_alts(&self, shown: &str) -> Vec<&str> {
        self.tol().adjacent(shown).iter().map(|&i| self.syl_names()[i as usize].as_str()).collect()
    }

    /// One symbol (bit 5): the lexicon syllables that show as the unknown `shown` when one symbol of them is replaced by another of its column
    /// (docs/spec/decoder.md §6.2), sorted by name. Empty for a syllable the lexicon has.
    pub fn one_sym_alts(&self, shown: &str) -> Vec<&str> {
        self.tol().one_sym(shown).iter().map(|&i| self.syl_names()[i as usize].as_str()).collect()
    }

    /// The lexicon syllables an unknown syllable `syl` is read through under `flags` (docs/spec/decoder.md §6.3): without bit 5 only
    /// the adjacent-key table (the table of every flags value before bit 5 existed: never `one_sym`); bit 5 alone only the one-symbol table; both bits the
    /// adjacent table first and, with `extra`, the one-symbol syllables the adjacent table does not hold (the second source, a larger penalty).
    fn unknown_alts(&self, syl: &str, flags: u32, extra: bool) -> Vec<u32> {
        let one = flags & fuzzy::FUZZY_ONE_SYM != 0;
        let both = one && flags & fuzzy::FUZZY_ADJACENT != 0;
        if extra {
            let adj = self.tol().adjacent(syl);
            return if both { self.tol().one_sym(syl).iter().copied().filter(|a| !adj.contains(a)).collect() } else { Vec::new() };
        }
        if one && !both { self.tol().one_sym(syl).to_vec() } else { self.tol().adjacent(syl).to_vec() }
    }

    /// The readings (syllable ids) of the words a span may be tolerantly read as: exactly one syllable replaced. A span with an
    /// unknown syllable (id `u32::MAX`) replaces that syllable by its adjacent alternatives (none when it has two or more
    /// unknown ones); a span of known syllables replaces each syllable by its fuzzy-sound alternatives (`flags` bits 0-3).
    /// Order: position, then alternative name. The exact reading itself is never among them.
    ///
    /// `t3` is the span's slice of the sandhi position table (docs/spec/decoder.md §6.6; empty for none): an unknown syllable the table marks unaccepted (or an
    /// unaccepted tail) was accepted by the sandhi rule, not as a slip, so it has no adjacent reading here, whatever the adjacent bit says: it is read as Xˇ only.
    ///
    /// Bit 5 (docs/spec/decoder.md §6.4): see `unknown_alts`; `extra` asks for the second source of a span read through both bits.
    pub(crate) fn tolerant_readings(&self, ids: &[u32], syls: &[String], flags: u32, t3: &[tone3::Pos], extra: bool) -> Vec<Vec<u32>> {
        let mut out = Vec::new();
        let mut put = |j: usize, alts: &[u32]| {
            for &a in alts {
                let mut r = ids.to_vec();
                r[j] = a;
                out.push(r);
            }
        };
        let unknown: Vec<usize> = (0..ids.len()).filter(|&j| ids[j] == u32::MAX).collect();
        match unknown[..] {
            [j] if t3.get(j).is_some_and(|p| p.unaccepted) => {}
            [j] => put(j, &self.unknown_alts(&syls[j], flags, extra)),
            [] if flags & fuzzy::FUZZY_SOUND != 0 && !extra => (0..ids.len()).for_each(|j| put(j, self.tol().sound(ids[j], flags))),
            _ => {}
        }
        out
    }

    /// The one place the words of a span's tolerant readings are chosen, for the decoder (`CappedLexicon::sources`) and the candidate
    /// window (`tolerant_words`) alike. Returns the tolerant readings that are lexicon readings, as (reading index, syllable ids), and
    /// the words found through them: not words of the typed reading, each at its best score over the readings (an earlier reading wins
    /// a tie), best first, at most `per_reading` taken from each reading's entries (after the typed reading's words are left out) and
    /// `total` kept. A word is (text, score, entry position, index into the readings). `entry` gives an entry position's word and score
    /// (the decoder's capped ones, or the lexicon's own). Nothing is looked up when the flags and the span allow no tolerant reading.
    pub(crate) fn tolerant_pick<'a>(
        &self,
        ids: &[u32],
        syls: &[String],
        flags: u32,
        t3: &[tone3::Pos],
        per_reading: usize,
        total: usize,
        entry: impl Fn(usize) -> (&'a str, f64),
    ) -> (Vec<(usize, Vec<u32>)>, Vec<(&'a str, f64, usize, usize)>) {
        if flags & fuzzy::FUZZY_SOUND == 0 && !ids.contains(&u32::MAX) {
            return (Vec::new(), Vec::new());
        }
        self.pick(self.tolerant_readings(ids, syls, flags, t3, false), ids, per_reading, total, entry, &HashSet::new())
    }

    /// The second source of a span with an unknown syllable under both bit 4 and bit 5: the words of the one-symbol readings that the adjacent-key
    /// readings do not hold, without the words `taken` (those `tolerant_pick` found). Nothing under any other flags.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tolerant_pick_extra<'a>(
        &self,
        ids: &[u32],
        syls: &[String],
        flags: u32,
        t3: &[tone3::Pos],
        per_reading: usize,
        total: usize,
        entry: impl Fn(usize) -> (&'a str, f64),
        taken: &HashSet<&str>,
    ) -> (Vec<(usize, Vec<u32>)>, Vec<(&'a str, f64, usize, usize)>) {
        if !ids.contains(&u32::MAX) || flags & fuzzy::FUZZY_ONE_SYM == 0 || flags & fuzzy::FUZZY_ADJACENT == 0 {
            return (Vec::new(), Vec::new());
        }
        self.pick(self.tolerant_readings(ids, syls, flags, t3, true), ids, per_reading, total, entry, taken)
    }

    /// The sandhi source of a span (docs/spec/decoder.md §6.6): `tolerant_pick` over the readings `tone3::readings` gives for the span's slice `t3` of the
    /// position table, instead of the fuzzy ones. Nothing is looked up when the span has no replacement.
    pub(crate) fn tone3_pick<'a>(
        &self,
        ids: &[u32],
        t3: &[tone3::Pos],
        per_reading: usize,
        total: usize,
        entry: impl Fn(usize) -> (&'a str, f64),
    ) -> (Vec<(usize, Vec<u32>)>, Vec<(&'a str, f64, usize, usize)>) {
        if !t3.iter().any(|p| p.alt.is_some()) {
            return (Vec::new(), Vec::new());
        }
        self.pick(tone3::readings(ids, t3), ids, per_reading, total, entry, &HashSet::new())
    }

    /// K (docs/spec/decoder.md §6.6): the one-syllable words of a neutral syllable's alternatives (`tone3::singles`), without the words in `taken` (those
    /// `tone3_pick` found under Xˇ, which keep their source and penalty). Nothing for a span of two or more syllables.
    pub(crate) fn single_pick<'a>(
        &self,
        ids: &[u32],
        t3: &[tone3::Pos],
        per_reading: usize,
        total: usize,
        entry: impl Fn(usize) -> (&'a str, f64),
        taken: &HashSet<&str>,
    ) -> (Vec<(usize, Vec<u32>)>, Vec<(&'a str, f64, usize, usize)>) {
        let cands = tone3::singles(t3);
        if ids.len() != 1 || cands.is_empty() {
            return (Vec::new(), Vec::new());
        }
        self.pick(cands, ids, per_reading, total, entry, taken)
    }

    /// The neutral source (docs/spec/decoder.md §6.6): the multi-syllable words of `tone3::neutral_readings`, not words of the typed reading.
    pub(crate) fn neutral_pick<'a>(
        &self,
        ids: &[u32],
        t3: &[tone3::Pos],
        per_reading: usize,
        total: usize,
        entry: impl Fn(usize) -> (&'a str, f64),
    ) -> (Vec<(usize, Vec<u32>)>, Vec<(&'a str, f64, usize, usize)>) {
        let cands = tone3::neutral_readings(ids, t3);
        if cands.is_empty() {
            return (Vec::new(), Vec::new());
        }
        self.pick(cands, ids, per_reading, total, entry, &HashSet::new())
    }

    /// The pick of `tolerant_pick` over the candidate readings `cands` (syllable ids; those that are no lexicon reading are dropped).
    fn pick<'a>(
        &self,
        cands: Vec<Vec<u32>>,
        ids: &[u32],
        per_reading: usize,
        total: usize,
        entry: impl Fn(usize) -> (&'a str, f64),
        taken: &HashSet<&str>,
    ) -> (Vec<(usize, Vec<u32>)>, Vec<(&'a str, f64, usize, usize)>) {
        let readings: Vec<(usize, Vec<u32>)> = cands.into_iter().filter_map(|k| self.find(&k).map(|r| (r, k))).collect();
        let mut exact: HashSet<&str> = self.find(ids).into_iter().flat_map(|r| self.range(r)).map(|p| entry(p).0).collect();
        exact.extend(taken);
        let mut best: HashMap<&str, (f64, usize, usize)> = HashMap::new();
        let mut order: Vec<&str> = Vec::new();
        for (a, (r, _)) in readings.iter().enumerate() {
            for p in self.range(*r).filter(|&p| !exact.contains(entry(p).0)).take(per_reading) {
                let (w, sc) = entry(p);
                match best.get(w) {
                    Some(&(b, _, _)) if b >= sc => {}
                    Some(_) => {
                        best.insert(w, (sc, p, a));
                    }
                    None => {
                        best.insert(w, (sc, p, a));
                        order.push(w);
                    }
                }
            }
        }
        let mut words: Vec<(&str, f64, usize, usize)> = order.iter().map(|&w| (w, best[w].0, best[w].1, best[w].2)).collect();
        words.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        words.truncate(total);
        (readings, words)
    }

    /// Fuzzy input, candidate window: the words of the tolerant readings of `key` (see `tolerant_readings`) that are not words of
    /// the typed reading, each at its best score, best first, with the lexicon reading each was found under. The same choice as the
    /// decoder's (`tolerant_pick`), without the decoder's cap per reading: the window lists them all.
    /// The words of the sandhi source (`tone3_pick`, docs/spec/decoder.md §6.6) come after them, those not listed already: `t3` is the position table's slice
    /// for `key` (empty, or all empty positions, adds nothing).
    pub(crate) fn tolerant_words(&self, key: &[String], flags: u32, t3: &[tone3::Pos]) -> Vec<(&str, Vec<String>)> {
        let ids = self.ids(key);
        let entry = |p: usize| self.entry(p);
        let name = |r: &[u32]| r.iter().map(|&i| self.syl_names()[i as usize].clone()).collect::<Vec<String>>();
        let (readings, words) = self.tolerant_pick(&ids, key, flags, t3, usize::MAX, usize::MAX, entry);
        // Both bit 4 and bit 5: the adjacent-key words are listed first, then the one-symbol words they do not hold (docs/spec/decoder.md §6.4).
        let taken: HashSet<&str> = words.iter().map(|w| w.0).collect();
        let (extra_readings, extra_words) = self.tolerant_pick_extra(&ids, key, flags, t3, usize::MAX, usize::MAX, entry, &taken);
        let mut out: Vec<(&str, Vec<String>)> = words.into_iter().map(|(w, _, _, a)| (w, name(&readings[a].1))).collect();
        out.extend(extra_words.into_iter().map(|(w, _, _, a)| (w, name(&extra_readings[a].1))));
        let (readings, words) = self.tone3_pick(&ids, t3, usize::MAX, usize::MAX, entry);
        let taken: HashSet<&str> = words.iter().map(|w| w.0).collect();
        // Then K's one-syllable words and the neutral source's, the order the decoder reads them in.
        for (readings, words) in [(readings, words), self.single_pick(&ids, t3, usize::MAX, usize::MAX, entry, &taken), self.neutral_pick(&ids, t3, usize::MAX, usize::MAX, entry)] {
            for (w, _, _, a) in words {
                if !out.iter().any(|(x, _)| *x == w) {
                    out.push((w, name(&readings[a].1)));
                }
            }
        }
        out
    }

    /// The readings a decoded path used over the typed syllables `syls`: `words` are its (word, syllable count) in order. A word read through an
    /// adjacent-key alternative of an unknown syllable (`tolerant_words`) is given under the lexicon reading it was found under, every other word under
    /// the typed syllables. What `tinylm::manual_mask` matches the manual words against, so a manual word the n-gram's first choice holds through a
    /// tolerated reading is protected too (docs/spec/decoder.md §7). `syls` itself when the words do not cover it.
    ///
    /// `t3` is the position table of `syls` (`tone3::positions`, docs/spec/decoder.md §6.6): a word read through the sandhi source is given under the lexicon
    /// reading it was found under too. An empty `t3` (or all empty positions) is the table of the switch off.
    pub fn path_readings<'a>(&self, syls: &[String], words: impl IntoIterator<Item = (&'a str, usize)>, t3: &[tone3::Pos]) -> Vec<String> {
        self.path_readings_with_fuzzy(syls, words, t3, 0)
    }

    /// `path_readings` with the flags the path was decoded under (docs/spec/decoder.md §7): bit 5 reads an unknown syllable through the
    /// one-symbol table, bits 4 and 5 through both. The sound bits (0-3) are masked out, so they never reach the readings (and the manual-word mask).
    pub fn path_readings_with_fuzzy<'a>(&self, syls: &[String], words: impl IntoIterator<Item = (&'a str, usize)>, t3: &[tone3::Pos], flags: u32) -> Vec<String> {
        let flags = flags & (fuzzy::FUZZY_ADJACENT | fuzzy::FUZZY_ONE_SYM);
        let mut out: Vec<String> = Vec::with_capacity(syls.len());
        for (w, l) in words {
            let at = out.len();
            let Some(span) = syls.get(at..at + l) else { return syls.to_vec() };
            // `tolerant_words` with the table: the adjacent readings of an unknown syllable that is no unaccepted one, then the sandhi readings.
            let tolerated = self.tolerant_words(span, flags, t3.get(at..at + l).unwrap_or(&[])).into_iter().find(|(tw, _)| *tw == w);
            match tolerated {
                Some((_, reading)) => out.extend(reading),
                None => out.extend_from_slice(span),
            }
        }
        if out.len() == syls.len() { out } else { syls.to_vec() }
    }

    /// The lexicon reading `word` was found under through the sandhi source of `span` (`t3` its slice of the position table): `None` when the typed reading
    /// has the word, or no sandhi reading of the span has it. The first such reading in subset order.
    pub fn tone3_reading(&self, span: &[String], t3: &[tone3::Pos], word: &str) -> Option<Vec<String>> {
        if self.has(span, word) {
            return None;
        }
        let ids = self.ids(span);
        // The sandhi readings, then K's (a one-syllable span) and the neutral source's, as `tolerant_words` lists them.
        tone3::readings(&ids, t3)
            .into_iter()
            .chain(tone3::singles(t3).into_iter().filter(|_| ids.len() == 1))
            .chain(tone3::neutral_readings(&ids, t3))
            .find(|k| self.find(k).is_some_and(|r| self.range(r).any(|p| self.word(p) == word)))
            .map(|k| k.iter().map(|&i| self.syl_names()[i as usize].clone()).collect())
    }

    /// How many readings; `reading_syllables(r)` lists them, the core's first (sorted by syllable ids), then the readings only the layer has.
    /// Nothing may depend on that order (docs/spec/lexicon-and-packs.md §1.3).
    pub fn reading_count(&self) -> usize {
        self.n_readings()
    }
    /// The syllables of reading `r` (`0..reading_count()`), for the exhaustive clean-typing test of docs/spec/english-mixed.md §13.1.
    #[doc(hidden)]
    pub fn reading_syllables(&self, r: usize) -> Vec<&str> {
        self.key_of(r).iter().map(|i| self.syl_names()[i as usize].as_str()).collect()
    }
    /// Sorted (word, score) list of one reading; empty when the reading is unknown.
    pub fn entries(&self, key: &[String]) -> Vec<(&str, f64)> {
        self.find(&self.ids(key)).map(|r| self.reading_entries(r).collect()).unwrap_or_default()
    }
    /// Whether `word` is an entry of the reading `key`: the one lexicon-membership test of new-word B (the engine's
    /// rules and refresh, and the decoder's "the lexicon has it" filter), so the three cannot drift apart.
    pub fn has(&self, key: &[String], word: &str) -> bool {
        self.find(&self.ids(key)).is_some_and(|r| self.range(r).any(|p| self.word(p) == word))
    }
    /// Whether any reading has `word`.
    pub fn has_word(&self, word: &str) -> bool {
        self.winner(word).is_some()
    }
    /// by_word[word]: the winning reading and score.
    pub fn word_info(&self, word: &str) -> Option<(Syls, f64)> {
        let p = self.winner(word)?;
        Some((self.key_of(self.reading_of(p)).iter().map(|i| self.syl_names()[i as usize].clone()).collect(), self.ent(p).score))
    }

    /// Score of the row (`syl`, `word`) of the one-syllable reading `syl`: the largest over duplicate rows (a reading's entries are sorted
    /// best first), before any demotion or learning; `None` when the lexicon has no such row. The reading term's s(r, w) (`reading::ReadingDecode`).
    pub fn syllable_score(&self, syl: &str, word: &str) -> Option<f64> {
        let r = self.find(&[self.syl_id(syl)?])?;
        self.reading_entries(r).find(|&(w, _)| w == word).map(|(_, s)| s)
    }

    /// The highest score of `word` under any of its readings (the by_word winner's), `None` for a word the lexicon lacks. The reading
    /// term's max over r' of s(r', w).
    pub fn best_word_score(&self, word: &str) -> Option<f64> {
        self.winner(word).map(|p| self.ent(p).score)
    }

    /// Best word segmentation as (start, end) char spans; strict `>` keeps the first best.
    fn segment_spans(&self, chars: &[char]) -> Option<Vec<(usize, usize)>> {
        let n = chars.len();
        let mut best = vec![(f64::NEG_INFINITY, 0usize); n + 1];
        best[0] = (0.0, 0);
        for i in 1..=n {
            for l in 1..=self.max_len.min(i) {
                let w: String = chars[i - l..i].iter().collect();
                if let Some(p) = self.winner(&w) {
                    let ws = self.ent(p).score;
                    if best[i - l].0 > f64::NEG_INFINITY {
                        let s = best[i - l].0 + ws;
                        if s > best[i].0 {
                            best[i] = (s, i - l);
                        }
                    }
                }
            }
        }
        if best[n].0 == f64::NEG_INFINITY {
            return None;
        }
        let (mut out, mut i) = (Vec::new(), n);
        while i > 0 {
            let j = best[i].1;
            out.push((j, i));
            i = j;
        }
        out.reverse();
        Some(out)
    }

    pub fn to_syllables(&self, text: &str) -> Option<Syls> {
        let chars: Vec<char> = text.chars().collect();
        let spans = self.segment_spans(&chars)?;
        let mut out = Vec::new();
        for (j, i) in spans {
            let w: String = chars[j..i].iter().collect();
            out.extend(self.word_info(&w).unwrap().0);
        }
        Some(out)
    }

    /// Words of the answer sentence with their readings (eval.py segment_words).
    pub fn segment_words(&self, text: &str) -> Option<Vec<(String, Syls)>> {
        let syls = self.to_syllables(text)?;
        let chars: Vec<char> = text.chars().collect();
        let mut pos = 0;
        Some(
            self.segment_spans(&chars)?
                .into_iter()
                .map(|(j, i)| {
                    let w: String = chars[j..i].iter().collect();
                    let r = (w, syls[pos..pos + (i - j)].to_vec());
                    pos += i - j;
                    r
                })
                .collect(),
        )
    }

    fn best_score(&self, key: &[String]) -> f64 {
        let r = self.find(&self.ids(key)).expect("reading missing");
        self.ent(self.range(r).start).score
    }
    /// dict(by_reading[key])[word]: last duplicate wins.
    fn word_score(&self, key: &[String], word: &str) -> f64 {
        let r = self.find(&self.ids(key)).expect("reading missing");
        self.range(r)
            .rev()
            .find(|&p| self.word(p) == word)
            .map(|p| self.ent(p).score)
            .expect("learner word missing from reading")
    }
}

pub trait Learner {
    fn bonus(&mut self, _prev: &str, _key: &[String], _word: &str) -> f64 {
        0.0
    }
    fn observe(&mut self, _prev: &str, _syls: &[String], _right: &str) {}
}

pub struct NoLearning;
impl Learner for NoLearning {}

pub struct GlobalBoost<'a> {
    lex: &'a Lexicon,
    top: HashMap<Syls, String>,
}
impl<'a> GlobalBoost<'a> {
    pub fn new(lex: &'a Lexicon) -> Self {
        GlobalBoost { lex, top: HashMap::new() }
    }
}
impl Learner for GlobalBoost<'_> {
    fn bonus(&mut self, _prev: &str, key: &[String], word: &str) -> f64 {
        if self.top.get(key).map(String::as_str) != Some(word) {
            return 0.0;
        }
        self.lex.best_score(key) - self.lex.word_score(key, word) + 0.01
    }
    fn observe(&mut self, _prev: &str, syls: &[String], right: &str) {
        self.top.insert(syls.to_vec(), right.to_string());
    }
}

pub struct ContextKeyed<'a> {
    lex: &'a Lexicon,
    mem: HashMap<(String, Syls), String>,
}
impl<'a> ContextKeyed<'a> {
    pub fn new(lex: &'a Lexicon) -> Self {
        ContextKeyed { lex, mem: HashMap::new() }
    }
}
impl Learner for ContextKeyed<'_> {
    fn bonus(&mut self, prev: &str, key: &[String], word: &str) -> f64 {
        if self.mem.get(&(prev.to_string(), key.to_vec())).map(String::as_str) != Some(word) {
            return 0.0;
        }
        self.lex.best_score(key) - self.lex.word_score(key, word) + 0.01
    }
    fn observe(&mut self, prev: &str, syls: &[String], right: &str) {
        self.mem.insert((prev.to_string(), syls.to_vec()), right.to_string());
    }
}

pub struct Promotion<'a> {
    base: GlobalBoost<'a>,
    count: HashMap<(Syls, String), u32>,
}
impl<'a> Promotion<'a> {
    const TEMP_BONUS: f64 = 0.5;
    const PROMOTE_AT: u32 = 3;
    pub fn new(lex: &'a Lexicon) -> Self {
        Promotion { base: GlobalBoost::new(lex), count: HashMap::new() }
    }
}
impl Learner for Promotion<'_> {
    fn bonus(&mut self, prev: &str, key: &[String], word: &str) -> f64 {
        let c = self.count.get(&(key.to_vec(), word.to_string())).copied().unwrap_or(0);
        if c >= Self::PROMOTE_AT {
            // Side effect kept from the prototype: bonus() itself promotes.
            self.base.top.insert(key.to_vec(), word.to_string());
            return self.base.bonus(prev, key, word);
        }
        if c > 0 { Self::TEMP_BONUS } else { 0.0 }
    }
    fn observe(&mut self, _prev: &str, syls: &[String], right: &str) {
        *self.count.entry((syls.to_vec(), right.to_string())).or_insert(0) += 1;
    }
}

/// Beam N-best, best first. Each hypothesis is (score, words).
pub fn decode(
    lex: &Lexicon,
    syls: &[String],
    learner: &mut dyn Learner,
) -> Result<Vec<(f64, Vec<String>)>, Error> {
    decode_beam(lex, syls, learner, BEAM)
}

pub fn decode_beam(
    lex: &Lexicon,
    syls: &[String],
    learner: &mut dyn Learner,
    beam: usize,
) -> Result<Vec<(f64, Vec<String>)>, Error> {
    let n = syls.len();
    let ids = lex.ids(syls);
    // hyps[i]: (score, surface, words)
    let mut hyps: Vec<Vec<(f64, String, Vec<String>)>> = vec![Vec::new(); n + 1];
    hyps[0].push((0.0, String::new(), Vec::new()));
    for i in 1..=n {
        // Insertion-ordered map: index by surface, replacement keeps the slot (Python dict).
        let mut cand: Vec<(f64, String, Vec<String>)> = Vec::new();
        let mut idx: HashMap<String, usize> = HashMap::new();
        for l in 1..=lex.max_len.min(i) {
            let key = &syls[i - l..i];
            let Some(r) = lex.find(&ids[i - l..i]) else { continue };
            if hyps[i - l].is_empty() {
                continue;
            }
            for (word, lp) in lex.reading_entries(r).take(PER_KEY) {
                for (s, surf, ws) in &hyps[i - l] {
                    let prev = ws.last().map(String::as_str).unwrap_or("<s>");
                    let sc = (s + lp) + learner.bonus(prev, key, word);
                    let surface = format!("{surf}{word}");
                    match idx.get(&surface) {
                        Some(&p) if !(sc > cand[p].0) => {}
                        found => {
                            let mut nw = ws.clone();
                            nw.push(word.to_string());
                            match found {
                                Some(&p) => cand[p] = (sc, surface, nw),
                                None => {
                                    idx.insert(surface.clone(), cand.len());
                                    cand.push((sc, surface, nw));
                                }
                            }
                        }
                    }
                }
            }
        }
        // Stable descending sort == heapq.nlargest tie behavior.
        cand.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        cand.truncate(beam);
        hyps[i] = cand;
    }
    let out = std::mem::take(&mut hyps[n]);
    if out.is_empty() {
        return Err(Error::NoPath { len: n });
    }
    Ok(out.into_iter().map(|(s, _, w)| (s, w)).collect())
}

#[cfg(test)]
mod tests;
