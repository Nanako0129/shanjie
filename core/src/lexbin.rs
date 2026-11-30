//! The always-on lexicon precompiled (docs/spec/lexicon-binary.md): `lexicon-core.sjlx`, format `SJLX0001`, little-endian. `encode` writes a
//! core's tables (`CoreParts`) into one image; `decode` reads a core from an image (the header, the fixed layout, the heap tables); `parse` is the
//! loader's order: the header's bounds, the content hash, then `Core::validate`, every time. The engine maps the file read-only (`open`) and
//! reads the large tables in place. R2: errors carry a kind (and the name of a data file) only.

use crate::{le32, le64, Core, CoreBytes, CoreParts, ManualSet, Reading, Tab, VariantRow};
use std::collections::HashMap;
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"SJLX0001";
pub const VERSION: u32 = 1;
/// The builder's version string in the header (no date or host: two builds of one commit are the same bytes).
pub const TOOL: &str = concat!("shanjie lexbin ", env!("CARGO_PKG_VERSION"));
/// Invariant 1: the largest file accepted, 64 MiB: 2.6 times the shipped file (25,345,848 bytes when this format was made; docs/spec/lexicon-binary.md §4).
pub const MAX_FILE: u64 = 64 << 20;
/// The five source files whose size and SHA-256 the header records, in this order.
pub const SOURCES: [&str; 5] = ["mcbpmf-data.txt", "overlay-add.tsv", "sandhi-add.tsv", "names-add.tsv", "variant-order.tsv"];
/// Invariants 25-27: the most `overlay_extra` words, variant rows and manual rows accepted (the shipped data had 0, 35 and 38 when this format was made).
pub const MAX_OVERLAY_EXTRA: usize = 4096;
pub const MAX_VARIANTS: usize = 4096;
pub const MAX_MANUAL: usize = 4096;
/// Invariants 5, 9: the longest syllable name (bytes) and reading key (syllables).
pub const MAX_SYL_BYTES: usize = 32;
pub const MAX_KEY_LEN: usize = 64;

pub(crate) const HEADER_LEN: usize = 544;
const TOOL_AT: usize = 16;
const TOOL_MAX: usize = 64;
const SOURCES_AT: usize = 80;
const NAMES_AT: usize = 280;
const DELTA_AT: usize = 288;
const BASE_POOL_AT: usize = 296;
const SEGS_AT: usize = 304;
pub(crate) const HASH_AT: usize = 512;

/// The sections, in their fixed order, with the size of one element (1 for a byte string or a list of length-prefixed strings).
pub(crate) const SEG_SYL_NAMES: usize = 0;
pub(crate) const SEG_COLLOQ_NAMES: usize = 1;
pub(crate) const SEG_KEY_POOL: usize = 2;
pub(crate) const SEG_READINGS: usize = 3;
pub(crate) const SEG_ENTS: usize = 4;
pub(crate) const SEG_WORDS: usize = 5;
pub(crate) const SEG_BY_WORD: usize = 6;
pub(crate) const SEG_MANUAL: usize = 7;
pub(crate) const SEG_VARIANTS: usize = 8;
pub(crate) const SEG_COLLOQ: usize = 9;
pub(crate) const SEG_MAIN_ENTS: usize = 10;
pub(crate) const SEG_OVERLAY_BITS: usize = 11;
pub(crate) const SEG_OVERLAY_EXTRA: usize = 12;
pub(crate) const NSEG: usize = 13;
pub(crate) const ELEM: [usize; NSEG] = [1, 1, 4, 12, 16, 1, 4, 1, 1, 12, 8, 8, 1];

/// The header fields that are not tables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Meta {
    pub(crate) tool: String,
    /// (size in bytes, SHA-256) of each of `SOURCES`; zeros for an image built in memory from text.
    pub(crate) sources: [(u64, [u8; 32]); 5],
    /// Whether `names-add.tsv` is in the core.
    pub(crate) names: bool,
    /// The bits of the third-tone colloquial rows' neutral delta (`tone3::neutral_delta`) the core was built with.
    pub(crate) neutral_delta_bits: u64,
}

impl Default for Meta {
    fn default() -> Meta {
        Meta { tool: TOOL.to_string(), sources: [(0, [0; 32]); 5], names: true, neutral_delta_bits: crate::tone3::DELTA_NEUTRAL.to_bits() }
    }
}

/// Why an image or its file was refused: one kind per check of docs/spec/lexicon-binary.md §4 (the invariant numbers in the comments).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LexbinError {
    /// The file cannot be opened, is not a regular file, or the mapping failed.
    Io,
    /// 1: shorter than the header or longer than `MAX_FILE`.
    Size,
    /// 1
    Magic,
    /// 1
    Version,
    /// 2: the tool string, the names flag, the neutral delta, or a reserved byte.
    Header,
    /// 3: a section not where the fixed layout puts it, a length that is no whole number of elements, a nonzero padding byte, bytes after the last section.
    Layout,
    /// 4
    Hash,
    /// 5
    SylNames,
    /// 6
    ColloqSyls,
    /// 7
    SylCount,
    /// 8
    KeyIds,
    /// 9
    KeyLen,
    /// 10
    KeyPool,
    /// 11
    KeyOrder,
    /// 13 (and the `main_ents` section: one value)
    Readings,
    /// 14
    Colloq,
    /// 15
    PoolUtf8,
    /// 16
    Entry,
    /// 17
    ScoreOrder,
    /// 18
    WordLen,
    /// 19
    BasePool,
    /// 20
    ByWordRange,
    /// 21
    ByWordOrder,
    /// 22
    ByWordMissing,
    /// 23
    ByWordWinner,
    /// 24
    OverlayBits,
    /// 25
    OverlayExtra,
    /// 26
    Variants,
    /// 27
    Manual,
    /// Loading: the size of this data file differs from the header's (the file is stale).
    Stale(&'static str),
    /// `--lexicon-bin`: the SHA-256 of this data file differs from the header's.
    SourceHash(&'static str),
    /// Loading: the header's build settings (names, neutral delta) differ from this run's.
    Settings,
}

impl std::fmt::Display for LexbinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LexbinError::Stale(file) => write!(f, "lexicon-core.sjlx is stale: the size of {file} differs from the one it was built from"),
            LexbinError::SourceHash(file) => write!(f, "lexicon-core.sjlx was not built from this {file} (SHA-256 differs)"),
            LexbinError::Settings => write!(f, "lexicon-core.sjlx was built with other settings (names layer or neutral delta)"),
            e => write!(f, "bad lexicon-core.sjlx ({e:?})"),
        }
    }
}
impl std::error::Error for LexbinError {}

type R<T> = Result<T, LexbinError>;

fn align8(x: u64) -> Option<u64> {
    x.checked_add(7).map(|v| v & !7)
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// The image of `parts` with the header `meta`, its content hash filled in (a file's image). The same parts and meta give the same bytes.
pub(crate) fn encode(parts: &CoreParts, meta: &Meta) -> Vec<u8> {
    let mut out = encode_unhashed(parts, meta);
    let hash = content_hash(&out);
    out[HASH_AT..HASH_AT + 32].copy_from_slice(&hash);
    out
}

/// `encode` with the hash field left zero: the image a core built from the text keeps in memory (`Core::from_parts`). Nothing reads it from a
/// file, so there is no damage for a hash to catch, and the text route does not pay for hashing it.
pub(crate) fn encode_unhashed(parts: &CoreParts, meta: &Meta) -> Vec<u8> {
    let mut segs: [Vec<u8>; NSEG] = Default::default();
    for n in &parts.syl_names {
        put_str(&mut segs[SEG_SYL_NAMES], n);
    }
    let mut colloq_names: Vec<(&String, &u32)> = parts.colloq_syls.iter().collect();
    colloq_names.sort_by_key(|&(_, &i)| i);
    for (n, _) in colloq_names {
        put_str(&mut segs[SEG_COLLOQ_NAMES], n);
    }
    segs[SEG_KEY_POOL] = parts.key_pool.iter().flat_map(|k| k.to_le_bytes()).collect();
    let reading = |r: &Reading| [r.key_off, r.key_len, r.start].into_iter().flat_map(u32::to_le_bytes);
    segs[SEG_READINGS] = parts.readings.iter().flat_map(reading).collect();
    segs[SEG_ENTS] = parts.ents.iter().flat_map(|e| e.off.to_le_bytes().into_iter().chain(e.len.to_le_bytes()).chain(e.score.to_bits().to_le_bytes())).collect();
    segs[SEG_WORDS] = parts.words.as_bytes().to_vec();
    segs[SEG_BY_WORD] = parts.by_word.iter().flat_map(|k| k.to_le_bytes()).collect();
    for (w, r) in parts.manual.iter() {
        put_str(&mut segs[SEG_MANUAL], &w.iter().collect::<String>());
        put_str(&mut segs[SEG_MANUAL], &r.join("-"));
    }
    for (ri, v) in &parts.variants {
        segs[SEG_VARIANTS].extend_from_slice(&(*ri as u32).to_le_bytes());
        put_str(&mut segs[SEG_VARIANTS], &v.reading.join("-"));
        put_str(&mut segs[SEG_VARIANTS], &v.less);
        put_str(&mut segs[SEG_VARIANTS], &v.more);
    }
    segs[SEG_COLLOQ] = parts.colloq.iter().flat_map(reading).collect();
    segs[SEG_MAIN_ENTS] = (parts.main_ents as u64).to_le_bytes().to_vec();
    segs[SEG_OVERLAY_BITS] = parts.overlay_bits.iter().flat_map(|k| k.to_le_bytes()).collect();
    for w in parts.overlay_extra.iter() {
        put_str(&mut segs[SEG_OVERLAY_EXTRA], w);
    }

    let mut out = vec![0u8; HEADER_LEN];
    out[..8].copy_from_slice(MAGIC);
    out[8..12].copy_from_slice(&VERSION.to_le_bytes());
    let tool = &meta.tool.as_bytes()[..meta.tool.len().min(TOOL_MAX)];
    out[12..16].copy_from_slice(&(tool.len() as u32).to_le_bytes());
    out[TOOL_AT..TOOL_AT + tool.len()].copy_from_slice(tool);
    for (i, (size, sha)) in meta.sources.iter().enumerate() {
        let at = SOURCES_AT + i * 40;
        out[at..at + 8].copy_from_slice(&size.to_le_bytes());
        out[at + 8..at + 40].copy_from_slice(sha);
    }
    out[NAMES_AT..NAMES_AT + 4].copy_from_slice(&(meta.names as u32).to_le_bytes());
    out[DELTA_AT..DELTA_AT + 8].copy_from_slice(&meta.neutral_delta_bits.to_le_bytes());
    out[BASE_POOL_AT..BASE_POOL_AT + 4].copy_from_slice(&parts.base_pool.to_le_bytes());
    for (i, seg) in segs.iter().enumerate() {
        let off = out.len().next_multiple_of(8);
        out.resize(off, 0);
        out[SEGS_AT + i * 16..SEGS_AT + i * 16 + 8].copy_from_slice(&(off as u64).to_le_bytes());
        out[SEGS_AT + i * 16 + 8..SEGS_AT + i * 16 + 16].copy_from_slice(&(seg.len() as u64).to_le_bytes());
        out.extend_from_slice(seg);
    }
    out
}

/// The content hash: SHA-256 of the whole image with its hash field read as zeros.
pub(crate) fn content_hash(b: &[u8]) -> [u8; 32] {
    crate::eval::sha256_zeroed(b, HASH_AT..HASH_AT + 32)
}

/// Invariants 1-3 on an image: the length, the magic and version, the header fields, and the fixed layout. The sections as (offset, length).
pub(crate) fn container(b: &[u8]) -> R<[(usize, usize); NSEG]> {
    if b.len() < HEADER_LEN || b.len() as u64 > MAX_FILE {
        return Err(LexbinError::Size);
    }
    if &b[..8] != MAGIC {
        return Err(LexbinError::Magic);
    }
    if le32(b, 8) != VERSION {
        return Err(LexbinError::Version);
    }
    let tool_len = le32(b, 12) as usize;
    let delta = f64::from_bits(le64(b, DELTA_AT));
    let header_ok = tool_len <= TOOL_MAX
        && b[TOOL_AT..TOOL_AT + tool_len].iter().all(|c| c.is_ascii_graphic() || *c == b' ')
        && b[TOOL_AT + tool_len..TOOL_AT + TOOL_MAX].iter().all(|&c| c == 0)
        && le32(b, NAMES_AT) <= 1
        && le32(b, NAMES_AT + 4) == 0
        && delta.is_finite()
        && delta >= 0.0
        && le32(b, BASE_POOL_AT + 4) == 0;
    if !header_ok {
        return Err(LexbinError::Header);
    }
    let bad = LexbinError::Layout;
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
    if expect != b.len() as u64 || segs[SEG_MAIN_ENTS].1 != 8 {
        return Err(bad);
    }
    Ok(segs)
}

/// The length-prefixed strings of a section; anything that is not a whole number of them, not UTF-8, or more than `max` of them is `err`
/// (the caps of invariants 25-27 hold before anything is allocated for the strings past them).
fn strings(b: &[u8], err: LexbinError, max: usize) -> R<Vec<String>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < b.len() {
        if out.len() >= max {
            return Err(err);
        }
        let len = b.get(at..at + 4).map(|_| le32(b, at) as usize).ok_or(err)?;
        let s = b.get(at + 4..).and_then(|r| r.get(..len)).ok_or(err)?;
        out.push(std::str::from_utf8(s).map_err(|_| err)?.to_string());
        at += 4 + len;
    }
    Ok(out)
}

/// The core of an image: the header and the layout checked (`container`), the heap tables decoded, the large tables located. Neither the hash nor
/// `Core::validate` is run here (`parse` runs both); nothing here panics on any bytes.
pub(crate) fn decode(bytes: CoreBytes) -> R<Core> {
    let segs = {
        let b = match &bytes {
            CoreBytes::Owned(b) => &b[..],
            CoreBytes::Mapped(m) => &m[..],
        };
        container(b)?
    };
    let b = match &bytes {
        CoreBytes::Owned(b) => &b[..],
        CoreBytes::Mapped(m) => &m[..],
    };
    let sec = |i: usize| &b[segs[i].0..segs[i].0 + segs[i].1];
    let tab = |i: usize| Tab { off: segs[i].0, n: segs[i].1 / ELEM[i] };
    let syl_names = strings(sec(SEG_SYL_NAMES), LexbinError::SylNames, usize::MAX)?;
    let colloq_names = strings(sec(SEG_COLLOQ_NAMES), LexbinError::ColloqSyls, usize::MAX)?;
    let syl_ids: HashMap<String, u32> = syl_names.iter().enumerate().map(|(i, n)| (n.clone(), i as u32)).collect();
    let colloq_syls: HashMap<String, u32> = colloq_names.iter().enumerate().map(|(i, n)| (n.clone(), (syl_names.len() + i) as u32)).collect();
    // A repeated name leaves the map shorter than the list: `Core::validate` refuses it (invariants 5, 6).
    let key_pool: Box<[u32]> = sec(SEG_KEY_POOL).chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let readings = tab(SEG_READINGS);
    let max_len = (0..readings.n).map(|i| le32(b, readings.off + i * 12 + 4) as usize).max().unwrap_or(0);
    let manual_strs = strings(sec(SEG_MANUAL), LexbinError::Manual, 2 * MAX_MANUAL)?;
    if manual_strs.len() % 2 != 0 {
        return Err(LexbinError::Manual);
    }
    let manual = ManualSet { words: manual_strs.chunks_exact(2).map(|p| (p[0].chars().collect(), p[1].split('-').map(String::from).collect())).collect() };
    let mut variants = Vec::new();
    let vb = sec(SEG_VARIANTS);
    let mut at = 0;
    while at < vb.len() {
        let bad = LexbinError::Variants;
        if variants.len() >= MAX_VARIANTS {
            return Err(bad);
        }
        let ri = vb.get(at..at + 4).map(|_| le32(vb, at) as usize).ok_or(bad)?;
        at += 4;
        let mut three = Vec::with_capacity(3);
        for _ in 0..3 {
            let len = vb.get(at..at + 4).map(|_| le32(vb, at) as usize).ok_or(bad)?;
            let s = vb.get(at + 4..).and_then(|r| r.get(..len)).ok_or(bad)?;
            three.push(std::str::from_utf8(s).map_err(|_| bad)?.to_string());
            at += 4 + len;
        }
        let more = three.pop().unwrap_or_default();
        let less = three.pop().unwrap_or_default();
        let reading = three.pop().unwrap_or_default();
        variants.push((ri, VariantRow { reading: reading.split('-').map(String::from).collect(), less, more }));
    }
    let main_ents = usize::try_from(le64(sec(SEG_MAIN_ENTS), 0)).map_err(|_| LexbinError::Readings)?;
    let overlay_extra: Box<[Box<str>]> = strings(sec(SEG_OVERLAY_EXTRA), LexbinError::OverlayExtra, MAX_OVERLAY_EXTRA)?.into_iter().map(String::into_boxed_str).collect();
    let meta = Meta {
        tool: std::str::from_utf8(&b[TOOL_AT..TOOL_AT + le32(b, 12) as usize]).map_err(|_| LexbinError::Header)?.to_string(),
        sources: std::array::from_fn(|i| {
            let at = SOURCES_AT + i * 40;
            (le64(b, at), b[at + 8..at + 40].try_into().unwrap_or([0; 32]))
        }),
        names: le32(b, NAMES_AT) == 1,
        neutral_delta_bits: le64(b, DELTA_AT),
    };
    let base_pool = le32(b, BASE_POOL_AT);
    let (ents, words, by_word, colloq, overlay_bits) = (tab(SEG_ENTS), tab(SEG_WORDS), tab(SEG_BY_WORD), tab(SEG_COLLOQ), tab(SEG_OVERLAY_BITS));
    Ok(Core { bytes, max_len, syl_ids, syl_names, key_pool, readings, ents, words, by_word, manual, variants, colloq, colloq_syls, main_ents, overlay_bits, overlay_extra, base_pool, meta })
}

/// The loader's order on an image (docs/spec/lexicon-binary.md §4): the header's bounds, the content hash, then every structural check. The
/// hash only guards against damage: the structural checks run whatever it says.
pub(crate) fn parse(bytes: CoreBytes) -> R<Core> {
    {
        let b = match &bytes {
            CoreBytes::Owned(b) => &b[..],
            CoreBytes::Mapped(m) => &m[..],
        };
        container(b)?;
        if b[HASH_AT..HASH_AT + 32] != content_hash(b) {
            return Err(LexbinError::Hash);
        }
    }
    crate::lap!("lexbin_hash");
    let core = decode(bytes)?;
    crate::lap!("lexbin_decode");
    core.validate()?;
    crate::lap!("lexbin_validate");
    Ok(core)
}

/// Whether `syls` are all known syllable names: the names of `CoreParts`/`Core::syl_ids`.
fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= MAX_SYL_BYTES && !n.contains('-') && !n.chars().any(char::is_control)
}

impl Core {
    /// Every check of docs/spec/lexicon-binary.md §4 but the content hash (invariant 4, which `parse` checks before decoding: an image built in
    /// memory from the text has none): invariants 1-3 and 5-27, in that order. Runs on a mapped core after decoding, on an image before
    /// `write_atomic` writes it, and in the tests on the core built from the text. At most O(N log N); no allocation from a count read in the image.
    pub(crate) fn validate(&self) -> R<()> {
        use LexbinError as E;
        let b = self.b();
        container(b)?;
        // B: syllables.
        let s = self.syl_names.len();
        if s == 0 || !self.syl_names.iter().all(|n| name_ok(n)) || self.syl_ids.len() != s {
            return Err(E::SylNames);
        }
        // A repeated colloquial name makes the map shorter than the section, and the last name's number (S + its index) is then S + c or
        // more: the range check below refuses it.
        let c = self.colloq_syls.len();
        if !self.colloq_syls.keys().all(|n| name_ok(n) && !self.syl_ids.contains_key(n)) || !self.colloq_syls.values().all(|&i| (i as usize) >= s && (i as usize) < s + c) {
            return Err(E::ColloqSyls);
        }
        if (s as u64) + (c as u64) >= u32::MAX as u64 {
            return Err(E::SylCount);
        }
        // C: keys and readings (main readings, then colloquial ones: they tile the key pool in that order).
        let mut key_at: u64 = 0;
        let mut walk = |n: usize, at: &dyn Fn(usize) -> Reading, max_id: usize| -> R<()> {
            let mut prev: Option<Reading> = None;
            for i in 0..n {
                let r = at(i);
                if r.key_len == 0 || r.key_len as usize > MAX_KEY_LEN {
                    return Err(E::KeyLen);
                }
                if r.key_off as u64 != key_at || key_at + r.key_len as u64 > self.key_pool.len() as u64 {
                    return Err(E::KeyPool);
                }
                key_at += r.key_len as u64;
                let key = self.key_of(&r);
                if key.iter().any(|&k| k as usize >= max_id) {
                    return Err(E::KeyIds);
                }
                if prev.is_some_and(|p| self.key_of(&p) >= key) {
                    return Err(E::KeyOrder);
                }
                prev = Some(r);
            }
            Ok(())
        };
        walk(self.readings.n, &|i| self.reading(i), s)?;
        walk(self.colloq.n, &|i| self.colloq_reading(i), s + c)?;
        if key_at != self.key_pool.len() as u64 {
            return Err(E::KeyPool);
        }
        let n = self.ents.n;
        let starts_ok = |cnt: usize, at: &dyn Fn(usize) -> Reading, first: usize, end: usize| {
            cnt > 0 && at(0).start as usize == first && (1..cnt).all(|i| at(i).start > at(i - 1).start) && (at(cnt - 1).start as usize) < end
        };
        if self.main_ents > n || !starts_ok(self.readings.n, &|i| self.reading(i), 0, self.main_ents) {
            return Err(E::Readings);
        }
        if if self.colloq.n == 0 { self.main_ents != n } else { !starts_ok(self.colloq.n, &|i| self.colloq_reading(i), self.main_ents, n) } {
            return Err(E::Colloq);
        }
        // D: entries and strings.
        let pool = self.b().get(self.words.off..self.words.off + self.words.n).unwrap_or(&[]);
        let Ok(pool) = std::str::from_utf8(pool) else { return Err(E::PoolUtf8) };
        for p in 0..n {
            let e = self.ent(p);
            let end = e.off as u64 + e.len as u64;
            if e.len == 0 || end > pool.len() as u64 || !pool.is_char_boundary(e.off as usize) || !pool.is_char_boundary(end as usize) || !e.score.is_finite() {
                return Err(E::Entry);
            }
        }
        // Invariant 18: one character per syllable, the colloquial rows and (the shipped data's self-check holds for them too) the main entries.
        let ranges = (0..self.readings.n).map(|r| (self.range(r), self.reading(r).key_len)).chain((0..self.colloq.n).map(|i| (self.colloq_range_of(i), self.colloq_reading(i).key_len)));
        for (range, klen) in ranges {
            if range.clone().skip(1).any(|p| self.ent(p).score > self.ent(p - 1).score) {
                return Err(E::ScoreOrder);
            }
            if range.into_iter().any(|p| self.word(p).chars().count() != klen as usize) {
                return Err(E::WordLen);
            }
        }
        if self.base_pool as usize > pool.len() {
            return Err(E::BasePool);
        }
        // E: by_word.
        let w = self.by_word.n;
        if (0..w).any(|i| self.by_word_at(i) as usize >= self.main_ents) {
            return Err(E::ByWordRange);
        }
        if (1..w).any(|i| self.word_bytes(self.by_word_at(i - 1) as usize) >= self.word_bytes(self.by_word_at(i) as usize)) {
            return Err(E::ByWordOrder);
        }
        for p in 0..self.main_ents {
            let Ok(i) = self.word_index(self.word(p)) else { return Err(E::ByWordMissing) };
            // The winner: the highest score of the word, a tie going to the row first in the file (the smallest pool offset).
            let (q, e, x) = (self.by_word_at(i) as usize, self.ent(p), self.ent(self.by_word_at(i) as usize));
            if q != p && (e.score > x.score || (e.score == x.score && e.off < x.off)) {
                return Err(E::ByWordWinner);
            }
        }
        // F: bits, extra words, variant rows, manual rows.
        if self.overlay_bits.n != w / 64 + 1 || le64(b, self.overlay_bits.off + w / 64 * 8) >> (w % 64) != 0 {
            return Err(E::OverlayBits);
        }
        let x = &self.overlay_extra;
        if x.len() > MAX_OVERLAY_EXTRA || x.iter().any(|s| s.is_empty() || self.word_index(s).is_ok()) || x.windows(2).any(|p| p[0] >= p[1]) {
            return Err(E::OverlayExtra);
        }
        self.validate_variants()?;
        let m = &self.manual.words;
        if m.len() > MAX_MANUAL {
            return Err(E::Manual);
        }
        let mut wanted = Vec::with_capacity(m.len());
        for (wd, r) in m {
            let ri = self.find(&self.ids(r)).filter(|_| wd.len() == r.len() && r.iter().all(|s| self.syl_ids.contains_key(s))).ok_or(E::Manual)?;
            wanted.push((ri, wd.iter().collect::<String>()));
        }
        if !self.all_entries(wanted) {
            return Err(E::Manual);
        }
        Ok(())
    }

    /// Whether every (reading index, word) of `wanted` is an entry of that main reading: each reading's entries are read once however many pairs
    /// name it, so the cost is the entries of the readings named plus the pairs, not their product.
    fn all_entries(&self, mut wanted: Vec<(usize, String)>) -> bool {
        wanted.sort_unstable();
        wanted.chunk_by(|a, b| a.0 == b.0).all(|run| {
            let words: std::collections::HashSet<&str> = self.range(run[0].0).map(|p| self.word(p)).collect();
            run.iter().all(|(_, w)| words.contains(w.as_str()))
        })
    }

    /// Invariant 26: each row's reading index names a main reading whose key is the row's syllables, `less` != `more` and both are entries of it,
    /// (reading, less) once, no chain; the rows stay in the table's order (checked on sorted copies).
    fn validate_variants(&self) -> R<()> {
        let bad = Err(LexbinError::Variants);
        let v = &self.variants;
        if v.len() > MAX_VARIANTS {
            return bad;
        }
        for (ri, row) in v {
            if *ri >= self.readings.n || row.less == row.more || self.key_of(&self.reading(*ri)) != self.ids(&row.reading).as_slice() {
                return bad;
            }
        }
        if !self.all_entries(v.iter().flat_map(|(ri, r)| [(*ri, r.less.clone()), (*ri, r.more.clone())]).collect()) {
            return bad;
        }
        let mut keys: Vec<(usize, &str)> = v.iter().map(|(ri, r)| (*ri, r.less.as_str())).collect();
        keys.sort_unstable();
        if keys.windows(2).any(|p| p[0] == p[1]) {
            return bad;
        }
        let mut less: Vec<&str> = v.iter().map(|(_, r)| r.less.as_str()).collect();
        less.sort_unstable();
        if v.iter().any(|(_, r)| less.binary_search(&r.more.as_str()).is_ok()) {
            return bad;
        }
        Ok(())
    }

    /// The tables of this core, decoded to the heap (`encode` of them and this core's `meta` is its image again).
    pub(crate) fn to_parts(&self) -> CoreParts {
        let words = String::from_utf8_lossy(self.b().get(self.words.off..self.words.off + self.words.n).unwrap_or(&[])).into_owned();
        CoreParts {
            max_len: self.max_len,
            syl_ids: self.syl_ids.clone(),
            syl_names: self.syl_names.clone(),
            key_pool: self.key_pool.to_vec(),
            readings: (0..self.readings.n).map(|i| self.reading(i)).collect(),
            ents: (0..self.ents.n).map(|p| self.ent(p)).collect(),
            words,
            by_word: (0..self.by_word.n).map(|i| self.by_word_at(i)).collect(),
            manual: self.manual.clone(),
            variants: self.variants.clone(),
            colloq: (0..self.colloq.n).map(|i| self.colloq_reading(i)).collect(),
            colloq_syls: self.colloq_syls.clone(),
            main_ents: self.main_ents,
            overlay_bits: (0..self.overlay_bits.n).map(|i| le64(self.b(), self.overlay_bits.off + i * 8)).collect(),
            overlay_extra: self.overlay_extra.clone(),
            base_pool: self.base_pool,
        }
    }

    /// This core's image (`encode` of `to_parts` and `meta`).
    #[cfg(test)]
    pub(crate) fn image(&self) -> &[u8] {
        self.b()
    }
}

/// The core mapped from `path` (docs/spec/lexicon-binary.md §5): mapped read-only, `parse`d, then held against this run: the build settings
/// (`names`, `neutral_delta`), the five source files' sizes in `data_dir` (`stat`) and, with `verify_hashes` (the evaluation CLI's
/// `--lexicon-bin`), their SHA-256. Any difference is an error: never the text route instead.
pub(crate) fn open(path: &Path, data_dir: &Path, names: bool, neutral_delta: f64, verify_hashes: bool) -> R<Core> {
    // SAFETY: the file is not rewritten in place or truncated while it is mapped: the App's copy is replaced with the whole bundle, by
    // rename, and `write_atomic` (the only writer here) renames a new file over it (docs/spec/lexicon-binary.md §6). The mapping is checked
    // in full (`parse`) before anything reads it, and is unmapped with the last core that holds it.
    let m = unsafe { crate::mmap::Mapped::open_bounded(path, Some(MAX_FILE)) }.map_err(|e| match e {
        crate::mmap::MapError::Io => LexbinError::Io,
        crate::mmap::MapError::Empty | crate::mmap::MapError::TooLarge => LexbinError::Size,
    })?;
    crate::lap!("lexbin_map");
    let core = parse(CoreBytes::Mapped(m))?;
    if core.meta.names != names || core.meta.neutral_delta_bits != neutral_delta.to_bits() {
        return Err(LexbinError::Settings);
    }
    for (i, file) in SOURCES.iter().enumerate() {
        let size = std::fs::metadata(data_dir.join(file)).map(|m| m.len()).map_err(|_| LexbinError::Stale(file))?;
        if size != core.meta.sources[i].0 {
            return Err(LexbinError::Stale(file));
        }
    }
    if verify_hashes {
        for (i, file) in SOURCES.iter().enumerate() {
            let text = std::fs::read(data_dir.join(file)).map_err(|_| LexbinError::Stale(file))?;
            if crate::eval::sha256(&text) != core.meta.sources[i].1 {
                return Err(LexbinError::SourceHash(file));
            }
        }
    }
    crate::lap!("lexbin_sources");
    Ok(core)
}

/// The image of the always-on lexicon of `data_dir` built from its text (the engine's text route, names on, the current neutral delta), with
/// the sources' sizes and hashes in its header; checked by `parse` (the same checks as loading) before it is returned.
pub fn build_image(data_dir: &Path) -> Result<Vec<u8>, String> {
    let lex = crate::engine::load_lexicon_core_text(data_dir, true).map_err(|e| e.to_string())?;
    let mut meta = Meta { neutral_delta_bits: crate::tone3::neutral_delta().to_bits(), ..Meta::default() };
    for (i, file) in SOURCES.iter().enumerate() {
        let text = std::fs::read(data_dir.join(file)).map_err(|e| format!("cannot read {} ({:?})", data_dir.join(file).display(), e.kind()))?;
        meta.sources[i] = (text.len() as u64, crate::eval::sha256(&text));
    }
    let image = encode(&lex.core.to_parts(), &meta);
    parse(CoreBytes::Owned(image.clone().into_boxed_slice())).map_err(|e| format!("the built image fails its own checks: {e}"))?;
    Ok(image)
}

/// Writes `image` to `out` by writing a new file in the same folder and renaming it over `out`: `out` itself is never opened for writing
/// (another process may have it mapped). The new file is removed when anything fails.
pub fn write_atomic(out: &Path, image: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let dir = out.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = out.file_name().ok_or("the output path has no file name")?.to_string_lossy().into_owned();
    let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(image)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, out)
    })();
    res.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write {} ({:?})", out.display(), e.kind())
    })
}

/// `parse` of `bytes` (a copy): `Ok` when a loader would accept the image (the build settings and source files aside).
pub fn check_image(bytes: &[u8]) -> Result<(), LexbinError> {
    parse(CoreBytes::Owned(bytes.into())).map(|_| ())
}

#[cfg(test)]
mod tests;
