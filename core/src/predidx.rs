//! The core's part of the prediction index precompiled (docs/spec/prediction-index-binary.md): `predidx-core.sjpi`, format `SJPI0001`,
//! little-endian. `encode` writes the three large tables of a built `IndexCore` (`ents`, `rd_to_lex`, the `by_prefix` table) into one image;
//! `load` is the loader's order on an image: the header's bounds, the content hash, the binding to this run's lexicon file, model and cap,
//! then every structural check, every time, and only then an `IndexCore` that reads the tables in place. The engine maps the file read-only
//! (`open`). A file that fails anything is an error: the caller never builds the tables instead. R2: errors carry a kind only.

use crate::lm::{CappedCore, Lm};
use crate::predict::{ent_order, Ent, Ents, IndexCore, Prefixes, SylTables, U32s, ENT_BYTES};
use crate::{le32, le64, Lexicon};
use std::cmp::Ordering;
use std::path::Path;
use std::sync::Arc;

pub const MAGIC: &[u8; 8] = b"SJPI0001";
pub const VERSION: u32 = 1;
/// The file's name in the lexicon's data folder, beside `lexicon-core.sjlx`.
pub const FILE: &str = "predidx-core.sjpi";
/// The builder's version string in the header (no date or host: two builds of one commit are the same bytes).
pub const TOOL: &str = concat!("shanjie predidx ", env!("CARGO_PKG_VERSION"));
/// The version of the derivation: of everything that decides the tables' content for given inputs. Add one when any of this changes: the
/// file format; `IndexCore::new` (which readings are listed, their numbering, the entries' fields, `ent_order`, the buckets); `parse_syl`;
/// `Lexicon::find_wix`'s numbering; and what `main_list` reads to score a reading's entries (`cap_part`, `capped_score`,
/// `UNSEEN_OVERLAY_PENALTY`, `CappedCore::with_word_masks`, `engine::capped_core_streamed`, the variant-order step and `VARIANT_GAP`). A file
/// of another version is refused. The test `the_fixed_input_builds_the_pinned_image` fails when the derivation changes and this does not.
pub const DERIVE_VERSION: u32 = 1;
/// The largest file accepted, 64 MiB: 3.3 times the shipped file (20,491,768 bytes when this format was made).
pub const MAX_FILE: u64 = 64 << 20;
// An entry position is a `u32` and `u32::MAX` is `LpzCore`'s "no entry": a file within the cap holds fewer entries than that.
const _: () = assert!(MAX_FILE / (ENT_BYTES as u64) < u32::MAX as u64);
/// The longest prefix key, in characters: a prefix of a syllable name, which the lexicon file holds to this many bytes.
pub const MAX_KEY_CHARS: usize = crate::lexbin::MAX_SYL_BYTES;
/// `LpzCore::build` numbers the prefixes in 15 bits.
pub const MAX_KEYS: usize = 0x7FFF;

const TOOL_AT: usize = 16;
const TOOL_MAX: usize = 64;
const DERIVE_AT: usize = 80;
const CEIL_AT: usize = 84;
const LEX_HASH_AT: usize = 88;
const LM_HASH_AT: usize = 120;
const CAP_HASH_AT: usize = 152;
const SEGS_AT: usize = 184;
pub(crate) const HASH_AT: usize = 264;
pub(crate) const HEADER_LEN: usize = 296;

/// The sections, in their fixed order, with the size of one element.
pub(crate) const SEG_ENTS: usize = 0;
pub(crate) const SEG_RD_TO_LEX: usize = 1;
pub(crate) const SEG_KEY_CHARS: usize = 2;
pub(crate) const SEG_KEY_TAB: usize = 3;
pub(crate) const SEG_BUCKETS: usize = 4;
pub(crate) const NSEG: usize = 5;
pub(crate) const ELEM: [usize; NSEG] = [ENT_BYTES, 4, 4, 16, 4];

/// Why an image or its file was refused: one kind per check of docs/spec/prediction-index-binary.md §4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PredidxError {
    /// The file cannot be opened (a dangling link too), is not a regular file, or the mapping failed.
    Io,
    /// Shorter than the header or longer than `MAX_FILE`.
    Size,
    Magic,
    Version,
    /// The tool string or the unseen-ceiling field has a value no builder writes.
    Header,
    /// A section not where the fixed layout puts it, a length that is no whole number of elements, a nonzero padding byte, bytes after the
    /// last section.
    Layout,
    /// The content hash.
    Hash,
    /// Built by another version of the derivation.
    DeriveVersion,
    /// The header says the file was built with an unseen ceiling, or this run has one.
    UnseenCeil,
    /// The header's lexicon hash is all zeros.
    ZeroLexHash,
    /// This run's always-on lexicon was built from the text, not mapped from a `lexicon-core.sjlx`: nothing to hold the file against.
    LexiconNotMapped,
    /// Built from another `lexicon-core.sjlx`.
    LexHash,
    /// Built with another n-gram model.
    LmHash,
    /// Built with other capping bits (overlay-add.tsv, names-add.tsv or evaluation-only rows differ).
    CapBits,
    /// `rd_to_lex`: an index that is no main reading.
    RdRange,
    /// `rd_to_lex`: a reading with a syllable that has no zhuyin character.
    RdSyllable,
    /// `rd_to_lex`: not strictly ascending in the readings' text order.
    RdOrder,
    /// `rd_to_lex`: not every reading the index lists.
    RdCount,
    /// An entry's reading number is not in `rd_to_lex`.
    EntReading,
    /// An entry's word number is not a word of the lexicon.
    EntWord,
    /// An entry's score is not finite.
    EntScore,
    /// An entry's word length is 0 or not its reading's syllable count.
    EntWordLen,
    /// The entries are not in index order.
    EntOrder,
    /// An entry's model id is not the model's id of its word.
    EntModelId,
    /// A reading's entries are not the words the lexicon lists under it, each as often.
    EntWords,
    /// `MAX_KEYS` prefixes or more.
    PrefixCount,
    /// The keys' characters or the buckets do not tile their pools in order.
    PrefixLayout,
    /// A key that is empty or longer than `MAX_KEY_CHARS`.
    PrefixKeyLen,
    /// A key character that is no Unicode scalar value.
    PrefixKeyChar,
    /// The keys are not strictly ascending.
    PrefixOrder,
    BucketEmpty,
    /// A bucket position past the entries.
    BucketRange,
    /// A bucket's positions are not strictly ascending.
    BucketOrder,
    /// A bucket holds an entry whose first syllable does not start with the key.
    BucketMember,
    /// The buckets together do not hold every entry once per prefix of its first syllable.
    BucketTotal,
}

impl std::fmt::Display for PredidxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bad {FILE} ({self:?})")
    }
}
impl std::error::Error for PredidxError {}

type R<T> = Result<T, PredidxError>;

/// The bytes a mapped index reads: a file mapped read-only, or an image in memory (the builder's own check, the tests). Unmapped with the
/// last table that holds it.
pub(crate) enum Image {
    Owned(Box<[u8]>),
    Mapped(crate::mmap::Mapped),
}

impl std::ops::Deref for Image {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            Image::Owned(b) => b,
            Image::Mapped(m) => m,
        }
    }
}

/// What a file is bound to (docs/spec/prediction-index-binary.md §2), taken from what this run loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bind {
    /// The content hash in the header of the mapped `lexicon-core.sjlx`; `None` for a lexicon built from the text.
    pub(crate) lex_hash: Option<[u8; 32]>,
    /// SHA-256 of the n-gram model file.
    pub(crate) lm_hash: [u8; 32],
    /// `CappedCore::cap_bits_sha256`.
    pub(crate) cap_hash: [u8; 32],
    /// Whether the capped core has an unseen ceiling.
    pub(crate) unseen_ceil: bool,
}

impl Bind {
    pub(crate) fn of(base: &Lexicon, lm: &Lm, capped: &CappedCore) -> Bind {
        let mut lm_hash = [0u8; 32];
        // `Lm::sha256` is 64 hex digits, taken when the model was parsed; anything else leaves zeros, which no file's field equals by accident
        // of this code (the builder writes the same value).
        for (i, pair) in lm.sha256().as_bytes().chunks_exact(2).take(32).enumerate() {
            lm_hash[i] = std::str::from_utf8(pair).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
        }
        Bind { lex_hash: base.core_image_hash(), lm_hash, cap_hash: capped.cap_bits_sha256(), unseen_ceil: capped.unseen_ceil().is_some() }
    }
}

fn align8(x: u64) -> Option<u64> {
    x.checked_add(7).map(|v| v & !7)
}

/// The content hash: SHA-256 of the whole image with its hash field read as zeros.
pub(crate) fn content_hash(b: &[u8]) -> [u8; 32] {
    crate::eval::sha256_zeroed(b, HASH_AT..HASH_AT + 32)
}

/// The image of the three large tables of `idx` with the binding `bind` and the tool string `tool`, its content hash filled in. The same
/// tables, binding and tool give the same bytes.
pub(crate) fn encode(idx: &IndexCore, bind: &Bind, tool: &str) -> Vec<u8> {
    let (ents, rd_to_lex, prefixes) = idx.tables();
    encode_tables(ents, rd_to_lex, prefixes, bind, tool)
}

/// `encode` of the three tables given.
pub(crate) fn encode_tables(ents: &Ents, rd_to_lex: &U32s, prefixes: &Prefixes, bind: &Bind, tool: &str) -> Vec<u8> {
    let lens: [usize; NSEG] = [ents.len() * ENT_BYTES, rd_to_lex.len() * 4, prefixes.chars.len() * 4, prefixes.tab.len() * 4, prefixes.pos.len() * 4];
    let total = lens.iter().fold(HEADER_LEN, |at, len| at.next_multiple_of(8) + len);
    let mut out = Vec::with_capacity(total);
    out.resize(HEADER_LEN, 0);
    out[..8].copy_from_slice(MAGIC);
    out[8..12].copy_from_slice(&VERSION.to_le_bytes());
    let tool = &tool.as_bytes()[..tool.len().min(TOOL_MAX)];
    out[12..16].copy_from_slice(&(tool.len() as u32).to_le_bytes());
    out[TOOL_AT..TOOL_AT + tool.len()].copy_from_slice(tool);
    out[DERIVE_AT..DERIVE_AT + 4].copy_from_slice(&DERIVE_VERSION.to_le_bytes());
    out[CEIL_AT..CEIL_AT + 4].copy_from_slice(&(bind.unseen_ceil as u32).to_le_bytes());
    out[LEX_HASH_AT..LEX_HASH_AT + 32].copy_from_slice(&bind.lex_hash.unwrap_or([0; 32]));
    out[LM_HASH_AT..LM_HASH_AT + 32].copy_from_slice(&bind.lm_hash);
    out[CAP_HASH_AT..CAP_HASH_AT + 32].copy_from_slice(&bind.cap_hash);
    let begin = |out: &mut Vec<u8>, i: usize| {
        let off = out.len().next_multiple_of(8);
        out.resize(off, 0);
        out[SEGS_AT + i * 16..SEGS_AT + i * 16 + 8].copy_from_slice(&(off as u64).to_le_bytes());
        out[SEGS_AT + i * 16 + 8..SEGS_AT + i * 16 + 16].copy_from_slice(&(lens[i] as u64).to_le_bytes());
    };
    begin(&mut out, SEG_ENTS);
    ents.iter().for_each(|e| out.extend_from_slice(&e.to_le()));
    for (i, t) in [(SEG_RD_TO_LEX, rd_to_lex), (SEG_KEY_CHARS, &prefixes.chars), (SEG_KEY_TAB, &prefixes.tab), (SEG_BUCKETS, &prefixes.pos)] {
        begin(&mut out, i);
        t.all().iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    }
    debug_assert_eq!(out.len(), total, "the image is exactly the length computed up front");
    let hash = content_hash(&out);
    out[HASH_AT..HASH_AT + 32].copy_from_slice(&hash);
    out
}

/// The header's bounds on an image: the length, the magic and version, the header fields, and the fixed layout (each section starts where the
/// one before ends, rounded up to 8, the padding is zeros, the last section ends the file). The sections as (offset, length). Every offset and
/// length is added in 64 bits with overflow checked before it becomes a `usize`.
pub(crate) fn container(b: &[u8]) -> R<[(usize, usize); NSEG]> {
    use PredidxError as E;
    if b.len() < HEADER_LEN || b.len() as u64 > MAX_FILE {
        return Err(E::Size);
    }
    if &b[..8] != MAGIC {
        return Err(E::Magic);
    }
    if le32(b, 8) != VERSION {
        return Err(E::Version);
    }
    let tool_len = le32(b, 12) as usize;
    if tool_len > TOOL_MAX || !b[TOOL_AT..TOOL_AT + tool_len].iter().all(|c| c.is_ascii_graphic() || *c == b' ') || b[TOOL_AT + tool_len..TOOL_AT + TOOL_MAX].iter().any(|&c| c != 0) || le32(b, CEIL_AT) > 1 {
        return Err(E::Header);
    }
    let bad = E::Layout;
    let mut segs = [(0usize, 0usize); NSEG];
    let mut expect = align8(HEADER_LEN as u64).ok_or(bad)?;
    for (i, seg) in segs.iter_mut().enumerate() {
        let (off, len) = (le64(b, SEGS_AT + i * 16), le64(b, SEGS_AT + i * 16 + 8));
        if off != expect || len % ELEM[i] as u64 != 0 {
            return Err(bad);
        }
        let end = off.checked_add(len).ok_or(bad)?;
        let next = if i + 1 == NSEG { end } else { align8(end).ok_or(bad)? };
        if next > b.len() as u64 {
            return Err(bad);
        }
        let (off, len, end, next) = (usize::try_from(off).map_err(|_| bad)?, usize::try_from(len).map_err(|_| bad)?, usize::try_from(end).map_err(|_| bad)?, usize::try_from(next).map_err(|_| bad)?);
        if b[end..next].iter().any(|&c| c != 0) {
            return Err(bad);
        }
        *seg = (off, len);
        expect = next as u64;
    }
    if expect != b.len() as u64 {
        return Err(bad);
    }
    Ok(segs)
}

/// The header's binding fields against this run's (`bind`), one kind per field.
fn check_bind(b: &[u8], bind: &Bind) -> R<()> {
    use PredidxError as E;
    let field = |at: usize| &b[at..at + 32];
    if le32(b, DERIVE_AT) != DERIVE_VERSION {
        return Err(E::DeriveVersion);
    }
    if le32(b, CEIL_AT) != 0 || bind.unseen_ceil {
        return Err(E::UnseenCeil);
    }
    if field(LEX_HASH_AT).iter().all(|&c| c == 0) {
        return Err(E::ZeroLexHash);
    }
    let Some(lex_hash) = bind.lex_hash else { return Err(E::LexiconNotMapped) };
    if field(LEX_HASH_AT) != lex_hash {
        return Err(E::LexHash);
    }
    if field(LM_HASH_AT) != bind.lm_hash {
        return Err(E::LmHash);
    }
    if field(CAP_HASH_AT) != bind.cap_hash {
        return Err(E::CapBits);
    }
    Ok(())
}

/// `rd_to_lex` is exactly the main readings the index lists, in the order the build numbers them (`SylTables::reading_cmp`, the one comparison
/// the build sorts with): every index a main reading, every syllable of it with a zhuyin character, strictly ascending (so none twice), and
/// as many as the lexicon has of that kind. O(the keys' total length); nothing allocated.
fn check_rd_to_lex(rd: &U32s, base: &Lexicon, t: &SylTables) -> R<()> {
    use PredidxError as E;
    let n_readings = base.reading_count();
    let mut prev = None;
    for r in rd.all().iter() {
        if r as usize >= n_readings {
            return Err(E::RdRange);
        }
        if !t.listed(base, r) {
            return Err(E::RdSyllable);
        }
        if prev.is_some_and(|p| t.reading_cmp(base, p, r) != Ordering::Less) {
            return Err(E::RdOrder);
        }
        prev = Some(r);
    }
    if rd.len() != (0..n_readings as u32).filter(|&r| t.listed(base, r)).count() {
        return Err(E::RdCount);
    }
    Ok(())
}

/// The entries against the lexicon and the model (`rd_to_lex` checked before): the fields' ranges, the index order (not strict: two rows of one
/// word under one reading may tie), each model id the model's own for the word, and per reading the words the lexicon lists under it, each as
/// often (so a word has exactly the entries the build gives it, which bounds the chains `LpzCore::build` walks). The sum of the first
/// syllables' character counts over the entries is returned for the buckets' check. O(N + W + V) but for the readings with several entries,
/// whose words are sorted; the allocations are sized by the sections' lengths and the lexicon's word count.
fn check_ents(ents: &Ents, rd: &U32s, base: &Lexicon, lm: &Lm, t: &SylTables) -> R<u64> {
    use PredidxError as E;
    let (n_rd, n_words) = (rd.len(), base.core_word_count());
    // The model's id of every word of the lexicon, by word number: one walk of the two sorted vocabularies (`Lm::word_ids`) instead of a
    // search of the model's per entry. The same function of the word as `Lm::word_id`.
    let wids = lm.word_ids((0..n_words as u32).map(|w| base.word_by_wix(w)));
    let mut ends = vec![0u32; n_rd];
    let (mut first_total, mut prev) = (0u64, None::<Ent>);
    for e in ents.iter() {
        if e.rd as usize >= n_rd {
            return Err(E::EntReading);
        }
        if e.wix as usize >= n_words {
            return Err(E::EntWord);
        }
        if !e.lp.is_finite() {
            return Err(E::EntScore);
        }
        let r = rd.get(e.rd as usize);
        if e.wlen == 0 || e.wlen as usize != base.reading_syl_ids(r as usize).len() {
            return Err(E::EntWordLen);
        }
        if prev.is_some_and(|p| ent_order(&p, &e) == Ordering::Greater) {
            return Err(E::EntOrder);
        }
        if e.wid != wids[e.wix as usize] {
            return Err(E::EntModelId);
        }
        ends[e.rd as usize] += 1;
        first_total += t.first_chars(base, r).ok_or(E::RdSyllable)?.len() as u64;
        prev = Some(e);
    }
    drop(wids);
    // A counting sort of the words by reading: `ends[rd]` becomes where the group of `rd` starts, then (as it is filled) where it ends.
    let mut at = 0u32;
    for c in ends.iter_mut() {
        (*c, at) = (at, at + *c);
    }
    let mut wixs = vec![0u32; ents.len()];
    for e in ents.iter() {
        wixs[ends[e.rd as usize] as usize] = e.wix;
        ends[e.rd as usize] += 1;
    }
    // Per reading, the entries' words against the lexicon's rows of it, as multisets of the words themselves: a word number is its word
    // (`word_by_wix`, read in place) and `find_wix` is the inverse of that, so this is the multiset of `find_wix` of the rows without a search
    // per row. A row whose word has no number equals no entry's word.
    let (mut start, mut got, mut want) = (0usize, Vec::<&str>::new(), Vec::<&str>::new());
    for (k, &end) in ends.iter().enumerate() {
        let (group, rows) = (&wixs[start..end as usize], base.range(rd.get(k) as usize));
        start = end as usize;
        if group.len() != rows.len() {
            return Err(E::EntWords);
        }
        if let [one] = group {
            if base.word_by_wix(*one) != base.entry(rows.start).0 {
                return Err(E::EntWords);
            }
            continue;
        }
        (got.clear(), want.clear());
        got.extend(group.iter().map(|&w| base.word_by_wix(w)));
        want.extend(rows.map(|p| base.entry(p).0));
        (got.sort_unstable(), want.sort_unstable());
        if got != want {
            return Err(E::EntWords);
        }
    }
    Ok(first_total)
}

/// The prefix table (the entries and `rd_to_lex` checked before): the keys and the buckets tile their pools in order; fewer than `MAX_KEYS`
/// keys, each 1 to `MAX_KEY_CHARS` Unicode scalar values, strictly ascending; every bucket non-empty, its positions strictly ascending and
/// entries, each with a first syllable that starts with the key; and the buckets' lengths sum to `first_total`. A bucket that passes holds only
/// entries of its key, each once, so the sum being that of the whole says every prefix of every entry's first syllable has its key and every
/// bucket is complete: what loading and every key rely on (`LpzCore::build`'s `parent`, `LayerLpz::build`). O(the buckets' total length);
/// one key's characters are the only allocation.
fn check_prefixes(p: &Prefixes, ents: &Ents, rd: &U32s, base: &Lexicon, t: &SylTables, first_total: u64) -> R<()> {
    use PredidxError as E;
    let k = p.len();
    if k >= MAX_KEYS {
        return Err(E::PrefixCount);
    }
    let (mut c_at, mut b_at) = (0u64, 0u64);
    for i in 0..k {
        let row = p.tab.view(i * 4, 4);
        if row.at(0) as u64 != c_at || row.at(2) as u64 != b_at {
            return Err(E::PrefixLayout);
        }
        (c_at, b_at) = (c_at + row.at(1) as u64, b_at + row.at(3) as u64);
        if c_at > p.chars.len() as u64 || b_at > p.pos.len() as u64 {
            return Err(E::PrefixLayout);
        }
    }
    if c_at != p.chars.len() as u64 || b_at != p.pos.len() as u64 {
        return Err(E::PrefixLayout);
    }
    let mut key: Vec<char> = Vec::with_capacity(MAX_KEY_CHARS);
    for i in 0..k {
        let kv = p.key(i);
        if kv.len() == 0 || kv.len() > MAX_KEY_CHARS {
            return Err(E::PrefixKeyLen);
        }
        key.clear();
        for c in kv.iter() {
            key.push(char::from_u32(c).ok_or(E::PrefixKeyChar)?);
        }
        // Numbers against numbers, as the lookup compares them.
        if i > 0 && p.key(i - 1).iter().cmp(kv.iter()) != Ordering::Less {
            return Err(E::PrefixOrder);
        }
        let bucket = p.bucket(i);
        if bucket.len() == 0 {
            return Err(E::BucketEmpty);
        }
        let mut last = None;
        for pos in bucket.iter() {
            if pos as usize >= ents.len() {
                return Err(E::BucketRange);
            }
            if last.is_some_and(|l| l >= pos) {
                return Err(E::BucketOrder);
            }
            let e = ents.get(pos as usize);
            if !t.first_chars(base, rd.get(e.rd as usize)).is_some_and(|c| c.starts_with(&key)) {
                return Err(E::BucketMember);
            }
            last = Some(pos);
        }
    }
    if b_at != first_total {
        return Err(E::BucketTotal);
    }
    Ok(())
}

/// The core's part of the prediction index over `image` (docs/spec/prediction-index-binary.md §4), for the lexicon core `base` (a lexicon
/// without a layer), the model `lm` and the capped core `capped` that this run loaded: the header's bounds, the content hash, the binding,
/// then every structural check, in this order and every time (a matching hash skips nothing); then the small tables and the `lp_z` tables are
/// built from the checked tables. Nothing here panics or loops on any bytes.
pub(crate) fn load(image: Arc<Image>, base: Arc<Lexicon>, lm: &Lm, capped: &CappedCore) -> R<IndexCore> {
    let segs = container(&image)?;
    if image[HASH_AT..HASH_AT + 32] != content_hash(&image) {
        return Err(PredidxError::Hash);
    }
    crate::lap!("predidx_hash");
    check_bind(&image, &Bind::of(&base, lm, capped))?;
    let table = |i: usize| U32s::Mapped { image: image.clone(), off: segs[i].0, n: segs[i].1 / 4 };
    let ents = Ents::Mapped { image: image.clone(), off: segs[SEG_ENTS].0, n: segs[SEG_ENTS].1 / ENT_BYTES };
    let rd_to_lex = table(SEG_RD_TO_LEX);
    let prefixes = Prefixes { chars: table(SEG_KEY_CHARS), tab: table(SEG_KEY_TAB), pos: table(SEG_BUCKETS) };
    let t = SylTables::new(&base);
    check_rd_to_lex(&rd_to_lex, &base, &t)?;
    crate::lap!("predidx_rd");
    let first_total = check_ents(&ents, &rd_to_lex, &base, lm, &t)?;
    crate::lap!("predidx_ents");
    check_prefixes(&prefixes, &ents, &rd_to_lex, &base, &t, first_total)?;
    crate::lap!("predidx_validate");
    Ok(IndexCore::assemble(base, ents, t.syls, rd_to_lex, prefixes, lm))
}

/// `load` of the file at `path`, mapped read-only.
pub(crate) fn open(path: &Path, base: Arc<Lexicon>, lm: &Lm, capped: &CappedCore) -> R<IndexCore> {
    // SAFETY: as for `lexbin::open`: the file must not be rewritten in place or truncated while it is mapped. The App's copy is replaced with
    // the whole bundle, by rename, and `lexbin::write_atomic` (the only writer here) renames a new file over it; a file given to
    // `--predidx-bin` is the operator's promise. Breaking it is a SIGBUS, or bytes that change after `load` checked them: every read of the
    // tables is bounds-checked, so that is a panic, never a read outside the mapping. The mapping is checked in full before anything reads it.
    let m = unsafe { crate::mmap::Mapped::open_bounded(path, Some(MAX_FILE)) }.map_err(|e| match e {
        crate::mmap::MapError::Io => PredidxError::Io,
        crate::mmap::MapError::Empty | crate::mmap::MapError::TooLarge => PredidxError::Size,
    })?;
    crate::lap!("predidx_map");
    load(Arc::new(Image::Mapped(m)), base, lm, capped)
}

/// The image of the core's part of the prediction index of `data_dir` and the model at `lm_path`, built by the engine's own code: the
/// always-on lexicon mapped from `data_dir`'s `lexicon-core.sjlx` as the engine maps it (no such file is an error: the image is bound to that
/// file's hash), capped as `Engine::load_lm` caps it (`capped_core_streamed`: overlay-add.tsv and names-add.tsv, no pack), `IndexCore::new`;
/// checked by `load` (the same checks as loading) before it is returned.
pub fn build_image(data_dir: &Path, lm_path: &Path) -> Result<Vec<u8>, String> {
    let lm = Lm::load(lm_path).map_err(|e| format!("cannot load the model {}: {e}", lm_path.display()))?;
    build_image_with(data_dir, &lm, TOOL)
}

/// `build_image` with the model loaded and the header's tool string given (a test pins the bytes of a fixed input, whatever the crate's version).
pub(crate) fn build_image_with(data_dir: &Path, lm: &Lm, tool: &str) -> Result<Vec<u8>, String> {
    let lex_path = data_dir.join(crate::engine::LEXICON_BIN_FILE);
    if matches!(std::fs::symlink_metadata(&lex_path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return Err(format!("no {} in {}: build it first (shanjie-eval lexbin build)", crate::engine::LEXICON_BIN_FILE, data_dir.display()));
    }
    let core = crate::lexbin::open(&lex_path, data_dir, true, crate::tone3::neutral_delta(), false).map_err(|e| format!("{}: {e}", lex_path.display()))?;
    let base = Arc::new(Lexicon::over(Arc::new(core)));
    let demote = std::fs::read_to_string(data_dir.join("demote.tsv")).map_err(|e| format!("cannot read {} ({:?})", data_dir.join("demote.tsv").display(), e.kind()))?;
    let demote = crate::lm::Demote::parse(&demote).ok_or("cannot parse demote.tsv")?;
    let capped = crate::engine::capped_core_streamed(&base, data_dir, lm, Some(&demote)).map_err(|_| "cannot read overlay-add.tsv or names-add.tsv")?;
    let image = encode(&capped.index_core(base.clone(), lm), &Bind::of(&base, lm, &capped), tool);
    load(Arc::new(Image::Owned(image.clone().into_boxed_slice())), base, lm, &capped).map_err(|e| format!("the built image fails its own checks: {e}"))?;
    Ok(image)
}

#[cfg(test)]
mod tests;
