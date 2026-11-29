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
pub mod lm;
pub mod mixed;
mod mmap;
pub mod predict;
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
        }
    }
}
impl std::error::Error for Error {}

pub type Syls = Vec<String>;

/// Compact lexicon, layout in docs/spec/lexicon-and-packs.md §1.3. Syllables are interned ids; readings are sorted
/// id sequences with contiguous entry ranges; words live in one string pool.
pub struct Lexicon {
    pub max_len: usize,
    syl_ids: HashMap<String, u32>,
    syl_names: Vec<String>,
    key_pool: Vec<u32>,
    readings: Vec<Reading>,
    ents: Vec<Ent>,
    words: String,
    /// Entry positions of each distinct word's by_word winner, sorted by word bytes.
    by_word: Vec<u32>,
    /// The overlay rows tagged `manual` and the rerank-protect rows (`with_protected`; docs/spec/decoder.md §7), shared with every rerank
    /// job of an engine built on this lexicon.
    manual: Arc<ManualSet>,
    /// The variant-order rows (docs/spec/decoder.md §2.3) the lexicon was built with, sorted by reading index; empty without a table.
    variants: Vec<(usize, VariantRow)>,
    /// Fuzzy input tables (docs/spec/decoder.md §6.2), built once, at the first lookup that needs them (`tol`): a
    /// lexicon that is only ever read without fuzzy input never builds them.
    tol: OnceLock<fuzzy::Tolerance>,
    /// The colloquial rows (overlay rows tagged `tone3::COLLOQ_TAG`; docs/spec/decoder.md §8.7), kept apart from everything above: their readings sorted like
    /// `readings` (keys in `key_pool`, entries in `ents[main_ents..]`), and the syllables only they use, numbered after `syl_names`. Nothing but
    /// `colloq_range` finds them, so a lexicon read without it is the lexicon without these rows (the switch off, `Engine::set_tone3`).
    colloq: Vec<Reading>,
    colloq_syls: HashMap<String, u32>,
    main_ents: usize,
    /// Bit `wi` is set when the `wi`-th word of `by_word` came in through overlay-add.tsv or an enabled pack and mcbpmf-data.txt lacks it
    /// (`is_overlay_only`; the colloquial term's k, docs/spec/semantic-rerank.md §4). Sandhi, names and `--extra-overlay` rows do not set it.
    overlay_bits: Vec<u64>,
    /// The words of that kind that sit in no `by_word` entry: colloquial-tagged rows the lexicon dropped (their word does not have one
    /// character per syllable). Sorted; empty for the shipped data.
    overlay_extra: Box<[Box<str>]>,
    /// The words of the enabled packs, as `Engine::install_lm` needs them for the capping (`CappedLexicon::with_word_masks`); empty without a pack.
    pack: PackWordBits,
}

/// Which packs' rows a word is in, one bit per distinct word of `Lexicon::by_word` (the word's rank), set while the lexicon is built
/// (`Builder::finish`), so the engine does not keep the pack text. Each vector is empty (0 B) when no row has that property.
/// `all`: any row of an enabled pack. `oov`: a row of an enabled `PACK_OOV` pack (`OverlayLayer::PackOov`). `forced`: such a row tagged
/// `lm::PACK_OOV_TAG`. `extra`: the words of colloquial-tagged pack rows that sit in no `by_word` entry (the row was dropped, or only that row has
/// the word), each with its `PW_*` flags; sorted, one entry per word. Empty for the shipped data.
#[derive(Default)]
pub(crate) struct PackWordBits {
    all: Vec<u64>,
    oov: Vec<u64>,
    forced: Vec<u64>,
    extra: Box<[(Box<str>, u8)]>,
}

/// The flags of a pack row (the bits of `PackWordBits::all`, `oov`, `forced`), kept in `Builder::src` above `SRC_OVL_PACK` (`SRC_PW_SHIFT`).
pub(crate) const PW_ALL: u8 = 1;
pub(crate) const PW_OOV: u8 = 2;
pub(crate) const PW_FORCED: u8 = 4;
const SRC_PW_SHIFT: u32 = 2;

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

#[derive(Clone, Copy)]
struct Reading {
    key_off: u32,
    key_len: u32,
    start: u32,
}

#[derive(Clone, Copy)]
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

/// Where an overlay row comes from (`Builder::feed_overlay`): only `Overlay`, `PackOov` and `PackOther` rows count for `Lexicon::is_overlay_only`.
/// `PackOov` is a row of an enabled `PACK_OOV` pack (the text `engine::read_packs_split` reads first), `PackOther` one of any other pack;
/// both are pack rows for `Lexicon::pack_all_bits`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OverlayLayer {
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
    /// `SRC_*` flags of each row of `raw` (the `PW_*` flags of a pack row above them, `SRC_PW_SHIFT`).
    src: Vec<u8>,
    base_n: usize,
    /// The base score error, reported first (`parse` returned it before reading any overlay row).
    bad_base: Option<Error>,
    /// A bad overlay row stops reading the overlay (later layers too) but is reported only if no earlier row is a duplicate.
    bad_row: Option<Error>,
    manual: ManualSet,
    /// The colloquial rows (reading, word, score, counts for `is_overlay_only`, `PW_*` flags of a pack row) in file order, put in after everything else (`finish`).
    colloq: Vec<(String, String, f64, bool, u8)>,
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
        let Ok(score) = score.parse::<f64>() else {
            self.bad_base = Some(Error::BadScore { token_len: score.chars().count() });
            return;
        };
        self.push(reading, word, score, SRC_BASE);
    }

    pub(crate) fn finish_base(&mut self) {
        self.base_n = self.raw.len();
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
        let pack_flags = |tag: &str| match layer {
            OverlayLayer::PackOov => PW_ALL | PW_OOV | if tag == lm::PACK_OOV_TAG { PW_FORCED } else { 0 },
            OverlayLayer::PackOther => PW_ALL,
            _ => 0,
        };
        // The rows carry `tone3::DELTA_NEUTRAL`; the evaluation CLI's `--neutral-delta` moves them with the constant (0.0 otherwise).
        let shift = tone3::DELTA_NEUTRAL - tone3::neutral_delta();
        match overlay_row(line) {
            Some((r, w, s, tag)) if tag == tone3::COLLOQ_TAG => self.colloq.push((r.to_string(), w.to_string(), s + shift, counts, pack_flags(tag))),
            Some((r, w, s, tag)) => {
                self.push(r, w, s, (if counts { SRC_OVL_PACK } else { 0 }) | pack_flags(tag) << SRC_PW_SHIFT);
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
    Some((r, w, s.parse().ok()?, tag))
}

/// The tag of the rows `ManualSet` collects (tools/build_overlay.py puts overlay-manual.tsv in with it).
const MANUAL_TAG: &str = "manual";

impl Lexicon {
    pub fn parse(text: &str) -> Result<Lexicon, Error> {
        Self::parse_with(text, None)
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

/// Sets the bits of the `PW_*` flags `pw` for the word of `by_word` index `wi` (a vector no row needs is empty and never reached).
fn set_pack_bits(pack: &mut PackWordBits, wi: usize, pw: u8) {
    for (flag, bits) in [(PW_ALL, &mut pack.all), (PW_OOV, &mut pack.oov), (PW_FORCED, &mut pack.forced)] {
        if pw & flag != 0 {
            bits[wi >> 6] |= 1 << (wi & 63);
        }
    }
}

impl Builder {
    pub(crate) fn finish(self, variants: Option<&VariantOrder>, apply: ApplyVariants) -> Result<Lexicon, Error> {
        let Builder { syl_ids, syl_names, key_pool, mut raw, words, src, base_n, bad_base, bad_row, manual, colloq: colloq_rows } = self;
        if let Some(e) = bad_base {
            return Err(e);
        }
        let n = raw.len();
        // What the colloquial rows will add (the rows whose word has one character per syllable, the readings they sit under), so `ents`,
        // `words`, `fkeys` and `colloq` are allocated once at their final size instead of growing past it.
        let (colloq_ents, colloq_word_bytes, colloq_fkeys, colloq_readings) = {
            let (mut cnt, mut wbytes, mut fklen, mut rc) = (0usize, 0usize, 0usize, 0usize);
            let mut seen: HashSet<&str> = HashSet::new();
            for (r, w, _, _, _) in &colloq_rows {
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
        // The pack bits (`PackWordBits`), each allocated only when some row has the flag.
        let seen_pw = (src.iter().fold(0u8, |a, &f| a | f) >> SRC_PW_SHIFT) | colloq_rows.iter().fold(0u8, |a, r| a | r.4);
        let words_of = |flag: u8| if seen_pw & flag != 0 { vec![0u64; nw / 64 + 1] } else { Vec::new() };
        let mut pack = PackWordBits { all: words_of(PW_ALL), oov: words_of(PW_OOV), forced: words_of(PW_FORCED), extra: Box::default() };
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
            set_pack_bits(&mut pack, wi, flags >> SRC_PW_SHIFT);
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
            let mut pack_extra: Vec<(Box<str>, u8)> = Vec::new();
            for (_, w, _, _, pw) in colloq_rows.iter().filter(|r| r.3) {
                match by_word.binary_search_by(|&p| at(p).cmp(w.as_str())) {
                    Ok(wi) => {
                        if base_bits[wi >> 6] >> (wi & 63) & 1 == 0 {
                            overlay_bits[wi >> 6] |= 1 << (wi & 63);
                        }
                        set_pack_bits(&mut pack, wi, *pw);
                    }
                    Err(_) => {
                        overlay_extra.push(w.as_str().into());
                        if *pw != 0 {
                            pack_extra.push((w.as_str().into(), *pw));
                        }
                    }
                }
            }
            pack_extra.sort();
            pack_extra.dedup_by(|b, a| a.0 == b.0 && {
                a.1 |= b.1;
                true
            });
            pack.extra = pack_extra.into_boxed_slice();
        }
        drop(base_bits);
        overlay_extra.sort();
        overlay_extra.dedup();
        let (mut fkeys, mut words) = (fkeys, words);
        words.reserve_exact(colloq_word_bytes);
        // The colloquial rows: their own syllable numbers after the lexicon's, their readings sorted by key (file order kept under one), best score first.
        let mut colloq_syls: HashMap<String, u32> = HashMap::new();
        let mut rows: Vec<(Vec<u32>, Ent)> = Vec::with_capacity(colloq_ents);
        for (reading, word, score, _) in colloq_rows.iter().map(|(r, w, s, c, _)| (r.as_str(), w.as_str(), *s, *c)) {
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
        let mut lex = Lexicon { max_len, syl_ids, syl_names, key_pool: fkeys, readings, ents, words, by_word, manual: Arc::new(manual), variants: Vec::new(), tol: OnceLock::new(), colloq, colloq_syls, main_ents, overlay_bits, overlay_extra: overlay_extra.into_boxed_slice(), pack };
        let found: Vec<(usize, VariantRow)> = variants.map_or(&[][..], |v| &v.rows[..]).iter().filter_map(|(_, v)| Some((lex.find(&lex.ids(&v.reading))?, v.clone()))).collect();
        lex.variants = found;
        lex.words.shrink_to_fit();
        Ok(lex)
    }
}

impl Lexicon {
    /// The variant-order rows this lexicon was built with (empty without a table).
    pub fn variant_rows(&self) -> impl Iterator<Item = &VariantRow> {
        self.variants.iter().map(|(_, v)| v)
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

    fn word(&self, p: usize) -> &str {
        let e = &self.ents[p];
        &self.words[e.off as usize..(e.off + e.len) as usize]
    }
    fn key_of(&self, r: &Reading) -> &[u32] {
        &self.key_pool[r.key_off as usize..(r.key_off + r.key_len) as usize]
    }
    /// Syllable ids; unknown syllables map to u32::MAX, which no reading contains.
    fn ids(&self, syls: &[String]) -> Vec<u32> {
        syls.iter().map(|s| self.syl_ids.get(s).copied().unwrap_or(u32::MAX)).collect()
    }
    fn find(&self, ids: &[u32]) -> Option<usize> {
        self.readings.binary_search_by(|r| self.key_of(r).cmp(ids)).ok()
    }
    fn range(&self, r: usize) -> std::ops::Range<usize> {
        let end = self.readings.get(r + 1).map_or(self.main_ents, |n| n.start as usize);
        self.readings[r].start as usize..end
    }
    /// The entry positions of the colloquial rows under the typed reading `syls` (docs/spec/decoder.md §8.7); `None` when it has none. The one way to them:
    /// the caller is who knows the switch (`Engine::set_tone3`, `--no-tone3`).
    pub(crate) fn colloq_range(&self, syls: &[String]) -> Option<std::ops::Range<usize>> {
        if self.colloq.is_empty() {
            return None;
        }
        let ids: Vec<u32> = syls.iter().map(|s| self.syl_ids.get(s).or_else(|| self.colloq_syls.get(s)).copied().unwrap_or(u32::MAX)).collect();
        let i = self.colloq.binary_search_by(|r| self.key_of(r).cmp(&ids)).ok()?;
        Some(self.colloq[i].start as usize..self.colloq.get(i + 1).map_or(self.ents.len(), |n| n.start as usize))
    }
    /// Whether `w` came in through overlay-add.tsv or an enabled pack and mcbpmf-data.txt lacks it: the words the colloquial term's k counts
    /// (`colloquial::Colloquial::k`). Sandhi, names and `--extra-overlay` rows do not count.
    pub fn is_overlay_only(&self, w: &str) -> bool {
        match self.by_word.binary_search_by(|&p| self.word(p as usize).cmp(w)) {
            Ok(wi) => self.overlay_bits[wi >> 6] >> (wi & 63) & 1 == 1,
            Err(_) => self.overlay_extra.binary_search_by(|x| (**x).cmp(w)).is_ok(),
        }
    }
    /// The entry ranges of all colloquial readings (for `CappedLexicon`, which caps their words like any other).
    pub(crate) fn colloq_ranges(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        (0..self.colloq.len()).map(|i| self.colloq[i].start as usize..self.colloq.get(i + 1).map_or(self.ents.len(), |n| n.start as usize))
    }
    /// `entries` with the colloquial rows of `key` too when `colloq` (the switch on), in one list, best first (a tie keeps the plain entry first).
    pub fn entries_with(&self, key: &[String], colloq: bool) -> Vec<(&str, f64)> {
        let mut out = self.entries(key);
        if let Some(r) = self.colloq_range(key).filter(|_| colloq) {
            out.extend(r.map(|p| (self.word(p), self.ents[p].score)));
            out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        }
        out
    }
    /// `has` with the colloquial rows of `key` too when `colloq`.
    pub fn has_with(&self, key: &[String], word: &str, colloq: bool) -> bool {
        self.has(key, word) || (colloq && self.colloq_range(key).is_some_and(|r| r.into_iter().any(|p| self.word(p) == word)))
    }
    fn reading_entries(&self, r: usize) -> impl Iterator<Item = (&str, f64)> {
        self.range(r).map(|p| (self.word(p), self.ents[p].score))
    }
    /// Entry position of the by_word winner.
    fn winner(&self, w: &str) -> Option<usize> {
        let i = self.by_word.binary_search_by(|&p| self.word(p as usize).cmp(w)).ok()?;
        Some(self.by_word[i] as usize)
    }
    /// Read-only accessors of the prediction index (`predict::Index`), which shares this lexicon's words and readings.
    /// The `by_word` index of `w`, which is also its rank among the distinct words by bytes.
    pub(crate) fn find_wix(&self, w: &str) -> Option<u32> {
        self.by_word.binary_search_by(|&p| self.word(p as usize).cmp(w)).ok().map(|i| i as u32)
    }
    pub(crate) fn word_by_wix(&self, wix: u32) -> &str {
        self.word(self.by_word[wix as usize] as usize)
    }
    pub(crate) fn reading_syl_ids(&self, r: usize) -> &[u32] {
        self.key_of(&self.readings[r])
    }
    /// The pack words (`PackWordBits`) by `find_wix` index: any enabled pack, an enabled `PACK_OOV` pack, and a forced row of one; empty with no such row.
    pub(crate) fn pack_all_bits(&self) -> &[u64] {
        &self.pack.all
    }
    pub(crate) fn pack_oov_bits(&self) -> &[u64] {
        &self.pack.oov
    }
    pub(crate) fn pack_forced_bits(&self) -> &[u64] {
        &self.pack.forced
    }
    /// The `PW_*` flags of a pack word that has no `find_wix` index (a colloquial-tagged pack row), 0 for any other word.
    pub(crate) fn pack_extra_flags(&self, w: &str) -> u8 {
        self.pack.extra.binary_search_by(|(x, _)| (**x).cmp(w)).map_or(0, |i| self.pack.extra[i].1)
    }
    /// Those words with their flags.
    pub(crate) fn pack_extra(&self) -> &[(Box<str>, u8)] {
        &self.pack.extra
    }
    /// The number of distinct words (the length of the `find_wix` index space).
    pub(crate) fn word_count(&self) -> usize {
        self.by_word.len()
    }
    pub(crate) fn main_ents(&self) -> usize {
        self.main_ents
    }
    fn reading_of(&self, p: usize) -> usize {
        self.readings.partition_point(|r| r.start as usize <= p) - 1
    }

    /// The tolerance tables, built on first use. An adjacent-key alternative must have a one-syllable entry (the interned syllables
    /// include the packs', and a pack word may be the only place a syllable stands): the decoder reads an unknown syllable alone through
    /// its alternatives' one-syllable entries, so an alternative without one could leave a composition no path covers.
    fn tol(&self) -> &fuzzy::Tolerance {
        self.tol.get_or_init(|| {
            let single: HashSet<u32> = self.readings.iter().filter(|r| r.key_len == 1).map(|r| self.key_pool[r.key_off as usize]).collect();
            fuzzy::Tolerance::build(&self.syl_names, &single)
        })
    }

    /// Whether `syl` is a syllable of some reading (an interned one; `ids` maps any other to `u32::MAX`).
    pub fn has_syllable(&self, syl: &str) -> bool {
        self.syl_ids.contains_key(syl)
    }

    /// The interned id of `syl`, `None` for a syllable of no reading.
    pub fn syl_id(&self, syl: &str) -> Option<u32> {
        self.syl_ids.get(syl).copied()
    }

    /// Whether the lexicon has a one-syllable entry under `syl`: what `finish_syllable` calls "the lexicon has this syllable".
    pub fn has_single(&self, syl: &str) -> bool {
        self.syl_ids.get(syl).is_some_and(|&id| self.find(&[id]).is_some())
    }

    /// Every interned syllable (any reading of any entry).
    pub fn syllables(&self) -> &[String] {
        &self.syl_names
    }

    /// Fuzzy sound (bits 0-3 of `flags`): the other lexicon syllables that read as `syl` once the enabled pairs are merged,
    /// sorted by name. Empty for a syllable the lexicon does not have.
    pub fn sound_alts(&self, syl: &str, flags: u32) -> Vec<&str> {
        let Some(&id) = self.syl_ids.get(syl) else { return Vec::new() };
        self.tol().sound(id, flags).iter().map(|&i| self.syl_names[i as usize].as_str()).collect()
    }

    /// Adjacent key: the lexicon syllables that show as `shown` when one key of them is typed as a left/right neighbour in the
    /// same keyboard row (standard layout, composer columns applied), sorted by name.
    pub fn adjacent_alts(&self, shown: &str) -> Vec<&str> {
        self.tol().adjacent(shown).iter().map(|&i| self.syl_names[i as usize].as_str()).collect()
    }

    /// One symbol (bit 5): the lexicon syllables that show as the unknown `shown` when one symbol of them is replaced by another of its column
    /// (docs/spec/decoder.md §6.2), sorted by name. Empty for a syllable the lexicon has.
    pub fn one_sym_alts(&self, shown: &str) -> Vec<&str> {
        self.tol().one_sym(shown).iter().map(|&i| self.syl_names[i as usize].as_str()).collect()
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
        let entry = |p: usize| (self.word(p), self.ents[p].score);
        let name = |r: &[u32]| r.iter().map(|&i| self.syl_names[i as usize].clone()).collect::<Vec<String>>();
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
            .map(|k| k.iter().map(|&i| self.syl_names[i as usize].clone()).collect())
    }

    pub fn reading_count(&self) -> usize {
        self.readings.len()
    }
    /// The syllables of reading `r` (`0..reading_count()`), for the exhaustive clean-typing test of docs/spec/english-mixed.md §13.1.
    #[doc(hidden)]
    pub fn reading_syllables(&self, r: usize) -> Vec<&str> {
        self.key_of(&self.readings[r]).iter().map(|&i| self.syl_names[i as usize].as_str()).collect()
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
    /// by_word[word]: the winning reading and score.
    pub fn word_info(&self, word: &str) -> Option<(Syls, f64)> {
        let p = self.winner(word)?;
        let r = &self.readings[self.reading_of(p)];
        Some((self.key_of(r).iter().map(|&i| self.syl_names[i as usize].clone()).collect(), self.ents[p].score))
    }

    /// Score of the row (`syl`, `word`) of the one-syllable reading `syl`: the largest over duplicate rows (a reading's entries are sorted
    /// best first), before any demotion or learning; `None` when the lexicon has no such row. The reading term's s(r, w) (`reading::ReadingDecode`).
    pub fn syllable_score(&self, syl: &str, word: &str) -> Option<f64> {
        let r = self.find(&[*self.syl_ids.get(syl)?])?;
        self.reading_entries(r).find(|&(w, _)| w == word).map(|(_, s)| s)
    }

    /// The highest score of `word` under any of its readings (the by_word winner's), `None` for a word the lexicon lacks. The reading
    /// term's max over r' of s(r', w).
    pub fn best_word_score(&self, word: &str) -> Option<f64> {
        self.winner(word).map(|p| self.ents[p].score)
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
                    let ws = self.ents[p].score;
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
        self.ents[self.range(r).start].score
    }
    /// dict(by_reading[key])[word]: last duplicate wins.
    fn word_score(&self, key: &[String], word: &str) -> f64 {
        let r = self.find(&self.ids(key)).expect("reading missing");
        self.range(r)
            .rev()
            .find(|&p| self.word(p) == word)
            .map(|p| self.ents[p].score)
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
