//! S2c: port of reference/proto/lm.py (SJLM0001 reader, bigram scoring, cap_overlay, LM beam decode).
//! The Python code is ground truth; float operation order is kept on purpose (no fusing or reordering).
//! R2: errors carry no content; nothing here formats input text.

use crate::learn::{context_key, fine_key, mid_key, is_single, newword_score, record_key, Learner, Level, NEWWORD_MAX, NEWWORD_MIN, NEXT_PREFIX};
use crate::trigram::{MapError, Mapped, MappedBytes, Tri, TriCtx, TriMemo};
use crate::{Error, Lexicon, PER_KEY};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, OnceLock};

pub const LAMBDA_CHAT: f64 = 0.5;
pub const LAMBDA_FORMAL: f64 = 0.7;
/// Words the corpus never saw are pushed down by this much (lm.py UNSEEN_OVERLAY_PENALTY).
const UNSEEN_OVERLAY_PENALTY: f64 = 1.0;

/// The formal profile's Kneser-Ney beta (docs/spec/models.md §6.2): not the side file's, which
/// is the chat beta. Chat takes the beta the side file records.
pub const FORMAL_KN_BETA: f64 = 0.75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Chat,
    Formal,
}

impl Profile {
    pub fn lambda(self) -> f64 {
        match self {
            Profile::Chat => LAMBDA_CHAT,
            Profile::Formal => LAMBDA_FORMAL,
        }
    }
    /// ABI code: 0 chat, 1 formal.
    pub fn from_code(code: u32) -> Option<Profile> {
        match code {
            0 => Some(Profile::Chat),
            1 => Some(Profile::Formal),
            _ => None,
        }
    }
}

/// What the decoder and `Engine::total_score` score a word with (docs/spec/decoder.md §3.4, §3.6): lambda and the profile,
/// which picks the trigram table (the profile's, when one is loaded: `Lm::uses_tri`) and the Kneser-Ney beta (`FORMAL_KN_BETA` for
/// formal, the side file's for chat). The Kneser-Ney side file is applied whenever one is loaded. `Lm::scoring` derives it from the
/// profile; a bare lambda (`From<f64>`) has no profile: the bigram with the side file as loaded, which is what every caller scored with
/// before the trigram level existed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scoring {
    pub lam: f64,
    pub profile: Option<Profile>,
}

impl From<f64> for Scoring {
    fn from(lam: f64) -> Scoring {
        Scoring { lam, profile: None }
    }
}

/// The trigram table file beside the model for `profile`.
fn tri_file(profile: Profile) -> &'static str {
    match profile {
        Profile::Chat => "trigram-chat.sjt3",
        Profile::Formal => "trigram.sjt3",
    }
}

/// `dir/name` beside the model: `None` when the path does not exist; a path that exists (a dangling symlink included) is `Some`,
/// and one that cannot even be examined is an error.
fn beside(model: &Path, name: &str) -> Result<Option<std::path::PathBuf>, ()> {
    let side = model.with_file_name(name);
    match std::fs::symlink_metadata(&side) {
        Ok(_) => Ok(Some(side)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

/// The Kneser-Ney beta a scoring with `profile` applies: formal `FORMAL_KN_BETA`; chat and a bare lambda the side file's own.
fn kn_beta(kn: &Kn, profile: Option<Profile>) -> f64 {
    if profile == Some(Profile::Formal) {
        FORMAL_KN_BETA
    } else {
        kn.beta
    }
}

/// Maps `path` read-only, turning a 0-byte regular file into an empty `Mem` buffer so `parse_bytes*` reports `Format`
/// (matching `std::fs::read`), while missing, non-regular, unreadable, or past-`isize::MAX` paths remain `LmError::Io`.
fn map_or_empty(path: &Path) -> Result<MappedBytes, LmError> {
    // SAFETY: callers follow the read-only mmap contract (no in-place rewrite or truncation while mapped;
    // build_lm.py, build_classes.py, kn_cont.py, build_trigram.py and install paths replace files by rename).
    match unsafe { Mapped::open(path) } {
        Ok(m) => Ok(MappedBytes::Map(m)),
        Err(MapError::Empty) => Ok(MappedBytes::Mem(Vec::new())),
        Err(MapError::Io | MapError::TooLarge) => Err(LmError::Io),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LmError {
    Io,
    Format,
    /// The Kneser-Ney side file (`kn.sjkn`) exists but cannot be read, or does not match the model (docs/spec/decoder.md §3.3).
    KnSide,
    /// The trigram table (`trigram.sjt3`) exists but cannot be read, or does not match the model (docs/spec/decoder.md §3.4).
    TriTable,
}

impl fmt::Display for LmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LmError::Io => "cannot read language model file",
            LmError::Format => "bad language model file",
            LmError::KnSide => "unreadable or mismatching Kneser-Ney side file (kn.sjkn)",
            LmError::TriTable => "unreadable or mismatching trigram table (trigram.sjt3)",
        })
    }
}
impl std::error::Error for LmError {}

#[inline]
fn le_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
#[inline]
fn le_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
#[inline]
fn le_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
#[inline]
fn le_f64(b: &[u8], at: usize) -> f64 {
    f64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// Read-only view over little-endian `u32` values in unaligned file bytes.
#[derive(Clone, Copy)]
pub struct LeU32Slice<'a>(&'a [u8]);

impl<'a> LeU32Slice<'a> {
    #[inline]
    pub fn len(&self) -> usize {
        self.0.len() / 4
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn get(&self, i: usize) -> Option<u32> {
        self.0.as_chunks::<4>().0.get(i).copied().map(u32::from_le_bytes)
    }

    #[inline]
    pub fn binary_search(&self, key: &u32) -> Result<usize, usize> {
        // Delegate to std's branchless binary search over 4-byte chunks (unaligned LE load per probe).
        self.0.as_chunks::<4>().0.binary_search_by_key(key, |&b| u32::from_le_bytes(b))
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes)
    }
}

/// Bigram model. Context `i` owns `nxt/cnt[off[i]..off[i+1]]`, ascending by next id.
/// The file bytes are kept as a read-only mapping (`load_opts`) or `Vec<u8>` (`parse`), and multi-byte arrays are read in place.
pub struct Lm {
    raw: MappedBytes,
    n: u64,
    d: f64,
    p_eos: f64,
    v: usize,
    c: usize,
    e: usize,
    voff: Vec<u32>,
    uni_off: usize,
    ctx_id_off: usize,
    ctx_tot_off: usize,
    off_off: usize,
    nxt_off: usize,
    cnt_off: usize,
    ctx_back: Vec<f64>,
    /// S2k word-class term (classes.sjc); `None` only for the explicit class-less constructors.
    classes: Option<Classes>,
    /// SHA-256 (hex) of the model bytes, taken once in `parse`: classes.sjc and kn.sjkn are bound to it.
    sha: String,
    /// Kneser-Ney side file (`kn.sjkn` beside the model, docs/spec/decoder.md §3.3); `None` is off.
    kn: Option<Kn>,
    /// Trigram tables beside the model (docs/spec/decoder.md §3.4, §3.6): `trigram.sjt3` is the formal profile's,
    /// `trigram-chat.sjt3` the chat profile's. Each profile scores with its own (`Lm::scoring`); `None` is off.
    tri_formal: Option<Tri>,
    tri_chat: Option<Tri>,
}

/// kn.sjkn (SJKN0002, written by tools/kn_cont.py), indexed by model word id. `total` (sum of N') is computed
/// upstream in Python (lm.kn_total over the variant classes) and only read here.
struct Kn {
    beta: f64,
    theta: u32,
    total: u64,
    /// The whole file (a read-only memory map when loaded, or bytes in tests); N is read in place (little-endian u32 at `KN_N + 4 * id`), so nothing is copied.
    raw: MappedBytes,
    /// SHA-256 of `raw` and `<its sha8>`, computed on first use.
    hashed: OnceLock<([u8; 32], String)>,
}

const KN_N: usize = 64;

impl Kn {
    fn hashed(&self) -> &([u8; 32], String) {
        self.hashed.get_or_init(|| {
            let sha = crate::eval::sha256(&self.raw);
            let sha8: String = sha[..4].iter().map(|b| format!("{b:02x}")).collect();
            (sha, sha8)
        })
    }

    /// N' = N + 1 of word `id`.
    #[inline]
    fn np1(&self, id: usize) -> u64 {
        le_u32(&self.raw, KN_N + 4 * id) as u64 + 1
    }
}

/// classes.sjc (format in tools/build_classes.py), indexed by model word id and read in place from `raw`.
struct Classes {
    raw: MappedBytes,
    k3: usize,
    mu: f64,
    cls_off: usize,
    emit_off: usize,
    pc_off: usize,
}

impl Classes {
    #[inline]
    fn cls(&self, id: usize) -> u16 {
        le_u16(&self.raw, self.cls_off + 2 * id)
    }
    #[inline]
    fn emit(&self, id: usize) -> f64 {
        le_f64(&self.raw, self.emit_off + 8 * id)
    }
    #[inline]
    fn pc(&self, cv: usize, cw: usize) -> f64 {
        le_f64(&self.raw, self.pc_off + 8 * (cv * self.k3 + cw))
    }
}

const CLASS_MAGIC: &[u8; 8] = b"SJCL0001";
const KN_MAGIC: &[u8; 8] = b"SJKN0002";
const NO_CLASS: u16 = 0xFFFF;

/// classes.sjc bytes for `model` (tests only; the real file is written by tools/build_classes.py).
#[cfg(test)]
pub(crate) fn test_classes(model: &[u8], k: u32, mu: f64, cls: &[u16], emit: &[f64], pc: &[f64]) -> Vec<u8> {
    let sha = crate::eval::sha256_hex(model);
    let mut b = CLASS_MAGIC.to_vec();
    b.extend((0..32).map(|i| u8::from_str_radix(&sha[2 * i..2 * i + 2], 16).unwrap()));
    b.extend(k.to_le_bytes());
    b.extend(mu.to_le_bytes());
    b.extend((cls.len() as u32).to_le_bytes());
    b.extend(cls.iter().flat_map(|c| c.to_le_bytes()));
    b.extend(emit.iter().flat_map(|c| c.to_le_bytes()));
    b.extend(pc.iter().flat_map(|c| c.to_le_bytes()));
    b
}

/// SJT30001 bytes for `model` (tests only; V 4): contexts `((u, v), total before pruning, [(next id, count)])` sorted by (u, v).
#[cfg(test)]
pub(crate) fn test_tri(model: &[u8], d: f64, ctxs: &[((u32, u32), u64, &[(u32, u32)])]) -> Vec<u8> {
    let mut b = b"SJT30001".to_vec();
    b.extend(4u32.to_le_bytes());
    b.extend(d.to_le_bytes());
    b.extend(crate::eval::sha256(model));
    b.extend((ctxs.len() as u32).to_le_bytes());
    b.extend((ctxs.iter().map(|c| c.2.len()).sum::<usize>() as u32).to_le_bytes());
    ctxs.iter().for_each(|c| b.extend((c.0 .0 as u64 * 4 + c.0 .1 as u64).to_le_bytes()));
    ctxs.iter().for_each(|c| b.extend(c.1.to_le_bytes()));
    let mut at = 0u32;
    b.extend(0u32.to_le_bytes());
    for c in ctxs {
        at += c.2.len() as u32;
        b.extend(at.to_le_bytes());
    }
    ctxs.iter().flat_map(|c| c.2).for_each(|e| b.extend(e.0.to_le_bytes()));
    ctxs.iter().flat_map(|c| c.2).for_each(|e| b.extend(e.1.to_le_bytes()));
    b
}

/// A previous word as the probability function needs it: its vocabulary id (for the class term) and its
/// bigram context row, if it has one.
#[derive(Clone, Copy)]
pub struct Ctx {
    id: Option<u32>,
    idx: Option<usize>,
}

/// `Lm::plain_ctx`: a context row of the model, split the way `prob_c_kn` reads it with no Kneser-Ney term (`prob_back`):
/// P(w) = (k - d) / tot + back * pb for a successor with count k != 0, else back * B(w), B(w) = `base`.
pub(crate) struct PlainCtx<'a> {
    lm: &'a Lm,
    idx: Option<usize>,
    /// The context's back-off weight (1 for a context without a row).
    pub back: f64,
    /// The row's total count (0 for a context without a row).
    pub tot: f64,
    /// The class of the context word when the model has classes and the word has one.
    pub cv: Option<usize>,
}

impl PlainCtx<'_> {
    /// The successors with a non-zero count, `(model id, count)`, ascending by id.
    pub fn seen(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let lm = self.lm;
        let (lo, hi) = self.idx.map_or((0, 0), |i| (le_u32(&lm.raw, lm.off_off + 4 * i) as usize, le_u32(&lm.raw, lm.off_off + 4 * (i + 1)) as usize));
        (lo..hi).map(|j| (lm.nxt(j), lm.cnt(j))).filter(|&(_, k)| k != 0)
    }

    /// The kept-bigram part (k - d) / tot of a successor with count `k`.
    pub fn kept(&self, k: u32) -> f64 {
        (k as f64 - self.lm.d) / self.tot
    }

    /// B(w): the back-off distribution for the word `w` with single-word term `pb` and no class mixing when either word has no class.
    pub fn base(&self, w: Option<u32>, pb: f64) -> f64 {
        if let (Some(c), Some(cv), Some(w)) = (&self.lm.classes, self.cv, w) {
            let cw = c.cls(w as usize);
            if cw != NO_CLASS {
                return (1.0 - c.mu) * pb + c.mu * c.pc(cv, cw as usize) * c.emit(w as usize);
            }
        }
        pb
    }

    /// `(1 - mu, mu)` of the class mixing.
    pub fn mix(&self) -> (f64, f64) {
        self.lm.classes.as_ref().map_or((1.0, 0.0), |c| (1.0 - c.mu, c.mu))
    }

    /// Pc[cv][cw] of the context's class against the class `cw`, `None` when the context has no class.
    pub fn pc(&self, cw: usize) -> Option<f64> {
        Some(self.lm.classes.as_ref()?.pc(self.cv?, cw))
    }
}

struct Rd<'a>(&'a [u8]);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], LmError> {
        if n > self.0.len() {
            return Err(LmError::Format);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn arr<const K: usize>(&mut self) -> Result<[u8; K], LmError> {
        self.take(K)?.try_into().map_err(|_| LmError::Format)
    }
    fn u16(&mut self) -> Result<u16, LmError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    fn u32(&mut self) -> Result<u32, LmError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    fn u64(&mut self) -> Result<u64, LmError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    fn f64(&mut self) -> Result<f64, LmError> {
        Ok(f64::from_le_bytes(self.arr()?))
    }
}

impl Lm {
    /// SHA-256 (hex) of the model file this `Lm` was parsed from.
    pub fn sha256(&self) -> &str {
        &self.sha
    }

    /// Cheap fingerprint of the loaded model (sizes of its tables), to tell two models apart.
    pub fn identity(&self) -> (u64, usize, usize) {
        (self.n, self.voff.len(), self.e)
    }

    #[cfg(test)]
    pub(crate) fn is_mapped(&self) -> bool {
        self.raw.is_mapped()
    }

    #[cfg(test)]
    pub(crate) fn classes_is_mapped(&self) -> Option<bool> {
        self.classes.as_ref().map(|c| c.raw.is_mapped())
    }

    #[cfg(test)]
    pub(crate) fn kn_is_mapped(&self) -> Option<bool> {
        self.kn.as_ref().map(|k| k.raw.is_mapped())
    }

    /// The model at `path` and the `classes.sjc` beside it (docs/spec/models.md §2.2). A missing or mismatching class
    /// file is an error, never a silent fallback. A `kn.sjkn` beside the model switches the Kneser-Ney term on
    /// (docs/spec/decoder.md §3.3); one that does not match the model is an error too.
    pub fn load(path: &Path) -> Result<Lm, LmError> {
        Lm::load_with(path, true, true)
    }

    /// The model without the class term (`--no-classes`); a `kn.sjkn` beside it is still read.
    pub fn load_without_classes(path: &Path) -> Result<Lm, LmError> {
        Lm::load_with(path, false, true)
    }

    /// `load` with the class file (`classes`) and the Kneser-Ney side file (`kn`) each optional (`--no-classes`, `--no-kn`).
    /// With `kn` on, no `kn.sjkn` path is simply off; one that exists (a dangling symlink included) but cannot be
    /// read or does not match is `KnSide`, never ignored. The trigram tables beside the model (`trigram.sjt3`, `trigram-chat.sjt3`) are read the same way.
    pub fn load_with(path: &Path, classes: bool, kn: bool) -> Result<Lm, LmError> {
        Lm::load_opts(path, classes, kn, &[Profile::Chat, Profile::Formal])
    }

    /// `load_with` with the trigram tables optional too: only the tables of the profiles in `tri` are read (`&[]` for `--no-tri`, one
    /// profile for the CLI, `&[Profile::Chat, Profile::Formal]` for the engine). For such a profile, a table file (`trigram.sjt3`
    /// formal, `trigram-chat.sjt3` chat) that exists (a dangling symlink included) but cannot be read or does not match the model is
    /// `TriTable`; no such path is off.
    pub fn load_opts(path: &Path, classes: bool, kn: bool, tri: &[Profile]) -> Result<Lm, LmError> {
        let model = map_or_empty(path)?;
        let mut lm = if classes {
            let c = map_or_empty(&path.with_file_name("classes.sjc"))?;
            Lm::parse_bytes_with_classes(model, c)?
        } else {
            Lm::parse_bytes(model)?
        };
        if kn {
            if let Some(side) = beside(path, "kn.sjkn").map_err(|_| LmError::KnSide)? {
                // SAFETY: same read-only mmap contract as the model and trigram tables; tools/kn_cont.py and install paths replace by rename.
                let map = unsafe { Mapped::open(&side) }.map_err(|_| LmError::KnSide)?;
                lm.add_kn_bytes(MappedBytes::Map(map))?;
            }
        }
        for &profile in tri {
            // Mapped, not read: the formal table is 133.3 MB (docs/spec/decoder.md §3.5). The same "exists" test as `beside`.
            if let Some(side) = beside(path, tri_file(profile)).map_err(|_| LmError::TriTable)? {
                // SAFETY: nothing rewrites this file in place while an `Lm` has it mapped. The App's Resources and a user's data/lm are
                // replaced only by rename (scripts/install-ime.sh, the installer, the Homebrew cask), and tools/build_trigram.py writes a
                // temp file and renames it onto the target.
                let map = unsafe { Mapped::open(&side) }.map_err(|_| LmError::TriTable)?;
                lm.add_tri_bytes(profile, MappedBytes::Map(map))?;
            }
        }
        Ok(lm)
    }

    /// SJKN0002 bytes (docs/spec/decoder.md §3.3): magic, V, the model's SHA-256, θ, β, sum of N', N[V]. Checked
    /// (all `KnSide`): magic, V, the hash of the model this `Lm` was parsed from, exact length, β in [0, 1], and the
    /// header sum of N' between the largest N' and the sum of all N' over ids >= 2 (a correct file always is: the sum counts
    /// each variant class once). Turns the Kneser-Ney term on.
    pub fn add_kn(&mut self, side: &[u8]) -> Result<(), LmError> {
        self.add_kn_bytes(MappedBytes::Mem(side.to_vec()))
    }

    fn add_kn_bytes(&mut self, side: MappedBytes) -> Result<(), LmError> {
        let bad = |_| LmError::KnSide;
        let mut r = Rd(&side);
        if r.take(8).map_err(bad)? != KN_MAGIC {
            return Err(LmError::KnSide);
        }
        let v = r.u32().map_err(bad)? as usize;
        let want: String = r.take(32).map_err(bad)?.iter().map(|b| format!("{b:02x}")).collect();
        let (theta, beta, total) = (r.u32().map_err(bad)?, r.f64().map_err(bad)?, r.u64().map_err(bad)?);
        let want_len = v.checked_mul(4).and_then(|n| KN_N.checked_add(n)).ok_or(LmError::KnSide)?;
        if v != self.v || want != self.sha || !(0.0..=1.0).contains(&beta) || side.len() != want_len {
            return Err(LmError::KnSide);
        }
        drop(r);
        let kn = Kn { beta, theta, total, raw: side, hashed: OnceLock::new() };
        let (mut max, mut sum) = (0u64, 0u128);
        for id in 2..v {
            let n = kn.np1(id);
            max = max.max(n);
            sum += n as u128;
        }
        if total == 0 || total < max || total as u128 > sum {
            return Err(LmError::KnSide);
        }
        self.kn = Some(kn);
        Ok(())
    }

    /// The summary-line suffix `+kn:<side file sha8>:θ<θ>:β<β>` (same text as reference/proto/lm_eval.py) with the β `profile` scores
    /// with (`kn_beta`); `None` when the Kneser-Ney term is off. The side file is hashed on the first call.
    pub fn kn_tag(&self, profile: Profile) -> Option<String> {
        let k = self.kn.as_ref()?;
        Some(format!("+kn:{}:θ{}:β{}", k.hashed().1, k.theta, fmt_g(kn_beta(k, Some(profile)))))
    }

    /// SHA-256 of the whole side file, from the bytes `add_kn` checked (never read again); `None` when no `kn.sjkn` is
    /// loaded. A version 4 `.sjtl` records this value (docs/spec/models.md §3.5, §8.1; export_sjtl.py `--kn-side` writes
    /// Python's `hashlib.sha256` of the same file), and `TinyLm::load_paired` compares all 32 bytes.
    pub fn kn_sha256(&self) -> Option<[u8; 32]> {
        self.kn.as_ref().map(|k| k.hashed().0)
    }

    /// SJT30001 bytes (docs/spec/decoder.md §3.4; layout in core/src/trigram.rs), taken over without a copy (`load_opts` maps the file instead). Checked (all `TriTable`): magic,
    /// V, the hash of the model this `Lm` was parsed from, D, exact length, and the order and range of every key, offset and next id.
    /// Turns the trigram level on for `profile` (the formal table is `trigram.sjt3`, the chat one `trigram-chat.sjt3`).
    pub fn add_tri_for(&mut self, profile: Profile, table: Vec<u8>) -> Result<(), LmError> {
        self.add_tri_bytes(profile, MappedBytes::Mem(table))
    }

    fn add_tri_bytes(&mut self, profile: Profile, table: MappedBytes) -> Result<(), LmError> {
        let t = Some(Tri::parse(table, self.v, &self.sha)?);
        match profile {
            Profile::Chat => self.tri_chat = t,
            Profile::Formal => self.tri_formal = t,
        }
        Ok(())
    }

    /// The table `profile` scores with; `None` when none is loaded.
    fn tri_of_profile(&self, profile: Profile) -> Option<&Tri> {
        match profile {
            Profile::Chat => self.tri_chat.as_ref(),
            Profile::Formal => self.tri_formal.as_ref(),
        }
    }

    /// The table `cfg` scores with: its profile's, when one is loaded (a bare lambda has no profile and no table).
    fn tri_table(&self, cfg: Scoring) -> Option<&Tri> {
        self.tri_of_profile(cfg.profile?)
    }

    /// Whether `cfg` scores with a trigram table.
    pub fn uses_tri(&self, cfg: Scoring) -> bool {
        self.tri_table(cfg).is_some()
    }

    /// Whether the loaded trigram table of `profile` is a file mapping (`None`: no table). For the tests of `load_opts`.
    #[cfg(test)]
    pub(crate) fn tri_is_mapped(&self, profile: Profile) -> Option<bool> {
        self.tri_of_profile(profile).map(Tri::is_mapped)
    }

    /// The summary-line suffix `+tri:<table sha8>` of `profile`'s table (same text as reference/proto/lm_eval.py); `None` without a
    /// table. The file is hashed on the first call. Whether a profile scores with the table is `uses_tri(scoring(profile))`.
    pub fn tri_tag(&self, profile: Profile) -> Option<&str> {
        self.tri_of_profile(profile).map(Tri::tag)
    }

    /// How `profile` scores a decoded word (docs/spec/decoder.md §3.4, §3.6): the bigram with the side file (β by
    /// `kn_beta`: chat the file's, formal `FORMAL_KN_BETA`), and the trigram level on when the table of that profile is loaded. Only
    /// decoding, `Engine::total_score`, the prediction row (`word_by_id`) and the digit scores (`unigram_back`) take this; the last two use
    /// its lambda and beta, never the table.
    pub fn scoring(&self, profile: Profile) -> Scoring {
        Scoring { lam: profile.lambda(), profile: Some(profile) }
    }

    /// The Kneser-Ney beta `cfg` applies; `None` without a side file.
    fn kn_beta_of(&self, cfg: Scoring) -> Option<f64> {
        self.kn.as_ref().map(|k| kn_beta(k, cfg.profile))
    }

    /// Model bytes plus classes.sjc bytes: magic, the model's SHA-256, the vocabulary size and the exact length must match.
    pub fn parse_with_classes(model: &[u8], classes: &[u8]) -> Result<Lm, LmError> {
        Lm::parse_bytes_with_classes(MappedBytes::Mem(model.to_vec()), MappedBytes::Mem(classes.to_vec()))
    }

    fn parse_bytes_with_classes(model: MappedBytes, classes: MappedBytes) -> Result<Lm, LmError> {
        let mut lm = Lm::parse_bytes(model)?;
        let total_len = classes.len();
        let mut r = Rd(&classes);
        if r.take(8)? != CLASS_MAGIC {
            return Err(LmError::Format);
        }
        let want: String = r.take(32)?.iter().map(|b| format!("{b:02x}")).collect();
        let (k, mu, v) = (r.u32()? as usize, r.f64()?, r.u32()? as usize);
        if want != lm.sha || v != lm.v || !(0.0..=1.0).contains(&mu) {
            return Err(LmError::Format);
        }
        let k3 = k.checked_add(3).ok_or(LmError::Format)?;
        let cls_off = total_len - r.0.len();
        let emit_off = cls_off.checked_add(v.checked_mul(2).ok_or(LmError::Format)?).ok_or(LmError::Format)?;
        let pc_off = emit_off.checked_add(v.checked_mul(8).ok_or(LmError::Format)?).ok_or(LmError::Format)?;
        let pc_len = k3.checked_mul(k3).ok_or(LmError::Format)?;
        let want_len = pc_off.checked_add(pc_len.checked_mul(8).ok_or(LmError::Format)?).ok_or(LmError::Format)?;
        if total_len != want_len {
            return Err(LmError::Format);
        }
        drop(r);
        let c = Classes { raw: classes, k3, mu, cls_off, emit_off, pc_off };
        // The model hash binds the file to the model, not its numbers: a probability outside [0, 1] or a
        // class id out of range is a malformed file, never a silently wrong ranking.
        let prob_ok = |x: f64| (0.0..=1.0).contains(&x);
        for id in 0..v {
            let cid = c.cls(id);
            if (cid != NO_CLASS && cid as usize >= k3) || !prob_ok(c.emit(id)) {
                return Err(LmError::Format);
            }
        }
        for j in 0..pc_len {
            if !prob_ok(le_f64(&c.raw, c.pc_off + 8 * j)) {
                return Err(LmError::Format);
            }
        }
        lm.classes = Some(c);
        Ok(lm)
    }

    /// Format in tools/build_lm.py. Beyond magic, sizes and trailing bytes, the invariants the lookups
    /// rely on (sorted vocab and entries, offsets in range, ids below V) are checked so no index can panic.
    pub fn parse(bytes: &[u8]) -> Result<Lm, LmError> {
        Lm::parse_bytes(MappedBytes::Mem(bytes.to_vec()))
    }

    fn parse_bytes(raw: MappedBytes) -> Result<Lm, LmError> {
        let total_len = raw.len();
        let (v, n, eos_total, d, voff, uni_off, ctx_id_off, ctx_tot_off, off_off, c, nxt_off, cnt_off, e) = {
            let mut r = Rd(&raw);
            if r.take(8)? != b"SJLM0001" {
                return Err(LmError::Format);
            }
            let v = r.u32()? as usize;
            let (n, eos_total, d) = (r.u64()?, r.u64()?, r.f64()?);
            if v < 2 || n == 0 || !d.is_finite() {
                return Err(LmError::Format);
            }
            let v1 = v.checked_add(1).ok_or(LmError::Format)?;
            if v.checked_mul(10).is_none_or(|min| min > r.0.len()) {
                return Err(LmError::Format);
            }
            let mut voff = Vec::with_capacity(v1);
            for _ in 0..v {
                let pos = total_len - r.0.len();
                voff.push(u32::try_from(pos).map_err(|_| LmError::Format)?);
                let len = r.u16()? as usize;
                let w = r.take(len)?;
                std::str::from_utf8(w).map_err(|_| LmError::Format)?;
            }
            let uni_off = total_len - r.0.len();
            voff.push(u32::try_from(uni_off).map_err(|_| LmError::Format)?);
            let word = |i: usize| &raw[voff[i] as usize + 2..voff[i + 1] as usize];
            if word(0) != b"<s>" || word(1) != b"</s>" || (3..v).any(|i| word(i - 1) >= word(i)) {
                return Err(LmError::Format);
            }
            r.take(v.checked_mul(8).ok_or(LmError::Format)?)?;
            let c = r.u32()? as usize;
            let ctx_id_off = total_len - r.0.len();
            r.take(c.checked_mul(4).ok_or(LmError::Format)?)?;
            let ctx_tot_off = total_len - r.0.len();
            r.take(c.checked_mul(8).ok_or(LmError::Format)?)?;
            let off_off = total_len - r.0.len();
            let c1 = c.checked_add(1).ok_or(LmError::Format)?;
            r.take(c1.checked_mul(4).ok_or(LmError::Format)?)?;
            let e = r.u32()? as usize;
            let nxt_off = total_len - r.0.len();
            r.take(e.checked_mul(4).ok_or(LmError::Format)?)?;
            let cnt_off = total_len - r.0.len();
            r.take(e.checked_mul(4).ok_or(LmError::Format)?)?;
            if !r.0.is_empty() {
                return Err(LmError::Format);
            }
            (v, n, eos_total, d, voff, uni_off, ctx_id_off, ctx_tot_off, off_off, c, nxt_off, cnt_off, e)
        };
        let mut lm = Lm {
            raw,
            n,
            d,
            p_eos: eos_total as f64 / n as f64,
            v,
            c,
            e,
            voff,
            uni_off,
            ctx_id_off,
            ctx_tot_off,
            off_off,
            nxt_off,
            cnt_off,
            ctx_back: Vec::new(),
            classes: None,
            sha: String::new(),
            kn: None,
            tri_formal: None,
            tri_chat: None,
        };
        let vmax = v as u32;
        if lm.off(0) != 0 || lm.off(c) as usize != e {
            return Err(LmError::Format);
        }
        let mut ctx_back = Vec::with_capacity(c);
        for i in 0..c {
            let cid = lm.ctx_id(i);
            let tot = lm.ctx_tot(i);
            let lo = lm.off(i) as usize;
            let hi = lm.off(i + 1) as usize;
            if cid >= vmax || (i > 0 && lm.ctx_id(i - 1) >= cid) || tot == 0 || lo > hi || hi > e {
                return Err(LmError::Format);
            }
            // back(v): sum (count - D) in file order, then divide once.
            let mut kept_sum = 0.0f64;
            for j in lo..hi {
                let w = lm.nxt(j);
                if w >= vmax || (j > lo && lm.nxt(j - 1) >= w) {
                    return Err(LmError::Format);
                }
                kept_sum += lm.cnt(j) as f64 - d;
            }
            ctx_back.push(1.0 - kept_sum / (tot as f64));
        }
        lm.ctx_back = ctx_back;
        lm.sha = crate::eval::sha256_hex(&lm.raw);
        Ok(lm)
    }

    #[inline]
    fn uni(&self, i: usize) -> u64 {
        le_u64(&self.raw, self.uni_off + 8 * i)
    }
    #[inline]
    fn ctx_id(&self, i: usize) -> u32 {
        le_u32(&self.raw, self.ctx_id_off + 4 * i)
    }
    #[inline]
    fn ctx_tot(&self, i: usize) -> u64 {
        le_u64(&self.raw, self.ctx_tot_off + 8 * i)
    }
    #[inline]
    fn off(&self, i: usize) -> u32 {
        le_u32(&self.raw, self.off_off + 4 * i)
    }
    #[inline]
    fn nxt(&self, j: usize) -> u32 {
        le_u32(&self.raw, self.nxt_off + 4 * j)
    }
    #[inline]
    fn cnt(&self, j: usize) -> u32 {
        le_u32(&self.raw, self.cnt_off + 4 * j)
    }

    /// Vocabulary id; ids 0 and 1 are the sentence markers, the rest are sorted by UTF-8 bytes.
    pub fn word_id(&self, w: &str) -> Option<u32> {
        match w {
            "<s>" => return Some(0),
            "</s>" => return Some(1),
            _ => {}
        }
        let raw: &[u8] = &self.raw;
        let wb = w.as_bytes();
        let (mut lo, mut hi) = (2usize, self.v);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let word = &raw[self.voff[mid] as usize + 2..self.voff[mid + 1] as usize];
            match word.cmp(wb) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid as u32),
            }
        }
        None
    }

    /// `word_id` of each of `words` (`u32::MAX`: not in the model), in their order. Words that come ascending by their bytes (a lexicon's
    /// words by number) cost one walk of the vocabulary together: the ids from 2 on are strictly ascending by bytes (`parse` checks it), so a
    /// word at or above every word before it has its id at or after where the walk stands. A word below an earlier one, or a sentence
    /// marker, is looked up by `word_id` itself.
    pub(crate) fn word_ids<'a>(&self, words: impl Iterator<Item = &'a str>) -> Vec<u32> {
        let raw: &[u8] = &self.raw;
        let word = |j: usize| &raw[self.voff[j] as usize + 2..self.voff[j + 1] as usize];
        let (mut j, mut top) = (2usize, &b""[..]);
        words
            .map(|w| {
                let wb = w.as_bytes();
                if wb < top || w == "<s>" || w == "</s>" {
                    return self.word_id(w).unwrap_or(u32::MAX);
                }
                top = wb;
                while j < self.v && word(j) < wb {
                    j += 1;
                }
                if j < self.v && word(j) == wb { j as u32 } else { u32::MAX }
            })
            .collect()
    }

    fn ctx_of(&self, id: Option<u32>) -> Ctx {
        let idx = id.and_then(|id| {
            LeU32Slice(&self.raw[self.ctx_id_off..self.ctx_id_off + 4 * self.c]).binary_search(&id).ok()
        });
        Ctx { id, idx }
    }

    /// Whether the table keeps the bigram (v, w) with a non-zero count: the branch of `prob_c_kn` that does not back off
    /// (SR-TW-M: the colloquial lc tells a word seen at the sentence start from an unseen one).
    pub fn has_bigram(&self, v: &str, w: &str) -> bool {
        let (Some(i), Some(w)) = (self.ctx_of(self.word_id(v)).idx, self.word_id(w)) else { return false };
        let lo = self.off(i) as usize;
        let hi = self.off(i + 1) as usize;
        LeU32Slice(&self.raw[self.nxt_off + 4 * lo..self.nxt_off + 4 * hi]).binary_search(&w).is_ok_and(|j| self.cnt(lo + j) != 0)
    }

    /// P(w | context) with the backoff distribution value `pb` (lm.py `prob`): the one probability function every
    /// caller goes through. A kept bigram is unchanged; every other pair (also a context without entries,
    /// `back` = 1) gets `back * ((1 - mu) * pb + mu * Pc[c(v), c(w)] * emit(w))` when both words have a class
    /// (docs/spec/decoder.md §3.2; the operation order is the Python one), else `back * pb`.
    ///
    /// Unlike lm.py's `prob`, this includes the Kneser-Ney term below (lm.py applies it in `word()`); decode results are the
    /// same because every word term here goes through this one formula.
    ///
    /// Kneser-Ney (kn.sjkn, docs/spec/decoder.md §3.3): for a vocabulary word (id >= 2) `pb` first becomes
    /// `beta * N' / sum(N') + (1 - beta) * pb`, so all three branches see it. Sentence end (id 1) and words outside
    /// the vocabulary keep `pb`. Done here once because every word term (decode paths, `word`, `eos`) comes through this function.
    /// The one exception (docs/spec/decoder.md §3.3 (the learned-boost exception)): a lexicon entry the learner boosted is scored by `prob_learned`, which skips
    /// this substitution so the boosted `pb` is not thrown away.
    fn prob_c(&self, ctx: Ctx, w: Option<u32>, pb: f64) -> f64 {
        self.prob_c_kn(ctx, w, pb, self.kn.as_ref().map(|k| k.beta))
    }

    /// `prob_c` for a learned-boosted entry (docs/spec/decoder.md §3.3 (the learned-boost exception)): the same formula as with no side file loaded, `pb` the
    /// boosted value. Without a side file it equals `prob_c`.
    fn prob_learned(&self, ctx: Ctx, w: Option<u32>, pb: f64) -> f64 {
        self.prob_c_kn(ctx, w, pb, None)
    }

    /// `prob_c` with the Kneser-Ney substitution at `beta` (`None`: skipped).
    fn prob_c_kn(&self, ctx: Ctx, w: Option<u32>, pb: f64, beta: Option<f64>) -> f64 {
        let pb = match (&self.kn, beta, w) {
            (Some(kn), Some(beta), Some(w)) if w >= 2 => beta * kn.np1(w as usize) as f64 / kn.total as f64 + (1.0 - beta) * pb,
            _ => pb,
        };
        let back = match ctx.idx {
            None => 1.0,
            Some(i) => {
                let raw: &[u8] = &self.raw;
                let lo = le_u32(raw, self.off_off + 4 * i) as usize;
                let hi = le_u32(raw, self.off_off + 4 * (i + 1)) as usize;
                let found = w.and_then(|w| LeU32Slice(&raw[self.nxt_off + 4 * lo..self.nxt_off + 4 * hi]).binary_search(&w).ok());
                if let Some(k) = found.map(|j| le_u32(raw, self.cnt_off + 4 * (lo + j))).filter(|&k| k != 0) {
                    return (k as f64 - self.d) / (le_u64(raw, self.ctx_tot_off + 8 * i) as f64) + self.ctx_back[i] * pb;
                }
                self.ctx_back[i]
            }
        };
        if let (Some(c), Some(v), Some(w)) = (&self.classes, ctx.id, w) {
            let (cv, cw) = (c.cls(v as usize), c.cls(w as usize));
            if cv != NO_CLASS && cw != NO_CLASS {
                return back * ((1.0 - c.mu) * pb + c.mu * c.pc(cv as usize, cw as usize) * c.emit(w as usize));
            }
        }
        back * pb
    }

    /// `prob_c` by word strings. Includes the Kneser-Ney term when a side file is loaded; lm.py's `prob` does not (it applies
    /// the term in `word()`), so compare whole word terms (`word`, decode), not this value, across the two.
    pub fn prob(&self, v: &str, w: &str, pb: f64) -> f64 {
        self.prob_c(self.ctx_of(self.word_id(v)), self.word_id(w), pb)
    }

    /// lm.py `unigram_back`: the single-word back-off term of `word` for a word with model id `w` and score `lp`: 10^lp, blended with the
    /// Kneser-Ney side file's continuation probability when the model has one. For callers that need `pb` apart from `prob`
    /// (docs/spec/english-mixed.md §7.2, §7.8: the digit scores sum probabilities over many words, in an order Python fixes).
    /// `cfg` picks the Kneser-Ney beta (`kn_beta`: formal `FORMAL_KN_BETA`; chat and a bare lambda the side file's), as in decoding.
    pub fn unigram_back(&self, cfg: impl Into<Scoring>, w: Option<u32>, lp: f64) -> f64 {
        self.kn_blend(self.kn_beta_of(cfg.into()), w, pow10(lp))
    }

    /// The Kneser-Ney substitution of `unigram_back` and `prob_c_kn` at `beta`, for the single-word term `pb` (`None`: skipped).
    fn kn_blend(&self, beta: Option<f64>, w: Option<u32>, pb: f64) -> f64 {
        match (&self.kn, beta, w) {
            (Some(kn), Some(beta), Some(w)) if w >= 2 => beta * kn.np1(w as usize) as f64 / kn.total as f64 + (1.0 - beta) * pb,
            _ => pb,
        }
    }

    /// `unigram_back` for the two betas a profile can take, `[chat or no profile, formal]`, with one `pow` (each value is the bit pattern
    /// `unigram_back` gives for that scoring). What the per-prefix tables of `lp_z` are summed from (contract slowkey-1 §1.2).
    pub(crate) fn unigram_back_both(&self, w: Option<u32>, lp: f64) -> [f64; 2] {
        let pb = pow10(lp);
        [Profile::Chat, Profile::Formal].map(|p| self.kn_blend(self.kn_beta_of(Scoring { lam: p.lambda(), profile: Some(p) }), w, pb))
    }

    /// The class term of `prob_c_kn` for the word `w`: its class and `emit`, `None` without a class table, without a model id or without a class.
    pub(crate) fn class_emit(&self, w: Option<u32>) -> Option<(usize, f64)> {
        let (c, w) = (self.classes.as_ref()?, w? as usize);
        let cw = c.cls(w);
        (cw != NO_CLASS).then(|| (cw as usize, c.emit(w)))
    }

    /// The number of word classes the class table has (0 without one): `class_emit` gives classes below it.
    pub(crate) fn class_slots(&self) -> usize {
        self.classes.as_ref().map_or(0, |c| c.k3)
    }

    /// What `prob_back` reads of a context, for a caller that adds its value over a word set in pieces (contract slowkey-1 §1.1).
    pub(crate) fn plain_ctx(&self, ctx: Ctx) -> PlainCtx<'_> {
        let (back, tot) = match ctx.idx {
            None => (1.0, 0.0),
            Some(i) => (self.ctx_back[i], le_u64(&self.raw, self.ctx_tot_off + 8 * i) as f64),
        };
        let cv = match (&self.classes, ctx.id) {
            (Some(c), Some(v)) => Some(c.cls(v as usize)).filter(|&cv| cv != NO_CLASS).map(|cv| cv as usize),
            _ => None,
        };
        PlainCtx { lm: self, idx: ctx.idx, back, tot, cv }
    }

    /// lm.py `prob`: P(w | context) for a `pb` that is already `unigram_back`'s value (the side file is not applied again, unlike `prob`).
    pub fn prob_back(&self, ctx: Ctx, w: Option<u32>, pb: f64) -> f64 {
        self.prob_c_kn(ctx, w, pb, None)
    }

    /// lm.py `word`: lam * log10 P(w|v) + (1 - lam) * lp.
    pub fn word(&self, lam: f64, v: &str, w: &str, lp: f64) -> f64 {
        word_term(lam, self.prob(v, w, pow10(lp)), lp)
    }

    /// `word` for a word the learner boosted (docs/spec/decoder.md §3.3 (the learned-boost exception)): no Kneser-Ney substitution. `Engine::total_score` uses it
    /// for the path words `decode_segment_learned` scored that way, so the total still equals the top decode score.
    pub fn word_learned(&self, lam: f64, v: &str, w: &str, lp: f64) -> f64 {
        self.word_learned_by_id(lam, self.word_id(v), self.word_id(w), lp)
    }

    /// `word_learned` for ids the caller resolved (`CappedLexicon::model_id`: an optional-pack word is `None`).
    pub(crate) fn word_learned_by_id(&self, lam: f64, v: Option<u32>, w: Option<u32>, lp: f64) -> f64 {
        word_term(lam, self.prob_learned(self.ctx_of(v), w, pow10(lp)), lp)
    }

    /// The stored trigram context (u, v), if `cfg` scores with the table. `u` `None` is unknown (a left context supplies one word).
    /// `memo` keeps what was found in this call (a context's back-off weight sums all its entries; the same pair comes back at
    /// many positions), so the answer is the one `Tri::context` gives, computed once.
    fn tri_of(&self, cfg: Scoring, u: Option<u32>, v: Option<u32>, memo: &mut TriMemo) -> Option<TriCtx> {
        let t = self.tri_table(cfg)?;
        let key = (u?, v?);
        *memo.0.entry(key).or_insert_with(|| t.context(key.0, key.1))
    }

    /// P3(w | u, v) (reference/proto/trigram.py `prob`) with the P2 of this model at `cfg`'s Kneser-Ney beta; `tri` is the context `tri_of` found, `None`
    /// is P2 itself, bit for bit what `prob_c` returns with the side file on.
    fn prob_tri(&self, cfg: Scoring, tri: Option<TriCtx>, ctx: Ctx, w: Option<u32>, pb: f64) -> f64 {
        let p2 = self.prob_c_kn(ctx, w, pb, self.kn_beta_of(cfg));
        match (self.tri_table(cfg), tri) {
            (Some(t), Some(c)) => t.prob(c, w, p2),
            _ => p2,
        }
    }

    /// `word` under `cfg` with two history words (`u` first, `None` unknown): reference/proto/trigram.py `word`. With `cfg` from a plain lambda
    /// it is `word`.
    pub fn word3(&self, cfg: Scoring, u: Option<&str>, v: &str, w: &str, lp: f64) -> f64 {
        let id = |s: &str| self.word_id(s);
        self.word3_in(&mut TriMemo::default(), cfg, u.and_then(id), id(v), id(w), lp)
    }

    /// `eos` under `cfg` with two history words: reference/proto/trigram.py `eos`.
    pub fn eos3(&self, cfg: Scoring, u: Option<&str>, v: &str) -> f64 {
        let id = |s: &str| self.word_id(s);
        self.eos3_in(&mut TriMemo::default(), cfg, u.and_then(id), id(v))
    }

    /// `word3` sharing `memo` with the other terms of one pass (`Engine::total_score`). The words come as ids so the caller can
    /// pass `None` for a word the model must not know (`CappedLexicon::model_id`: an optional-pack word).
    pub(crate) fn word3_in(&self, memo: &mut TriMemo, cfg: Scoring, u: Option<u32>, vid: Option<u32>, wid: Option<u32>, lp: f64) -> f64 {
        let tri = self.tri_of(cfg, u, vid, memo);
        word_term(cfg.lam, self.prob_tri(cfg, tri, self.ctx_of(vid), wid, pow10(lp)), lp)
    }

    /// `eos3` sharing `memo`, with ids like `word3_in`.
    pub(crate) fn eos3_in(&self, memo: &mut TriMemo, cfg: Scoring, u: Option<u32>, vid: Option<u32>) -> f64 {
        let tri = self.tri_of(cfg, u, vid, memo);
        cfg.lam * self.prob_tri(cfg, tri, self.ctx_of(vid), Some(1), self.p_eos).log10()
    }

    /// lm.py `eos`: lam * log10 P(</s>|v).
    pub fn eos(&self, lam: f64, v: &str) -> f64 {
        lam * self.prob(v, "</s>", self.p_eos).log10()
    }

    /// Unigram count (0 for unknown words).
    pub fn count(&self, w: &str) -> u64 {
        self.word_id(w).map_or(0, |i| self.uni(i as usize))
    }

    /// Total unigram count N.
    pub fn total(&self) -> u64 {
        self.n
    }

    /// Ids of the words listed after `v` in the model, ascending; empty when `v` has no context entry.
    pub fn successor_ids(&self, v: &str) -> LeU32Slice<'_> {
        let range = self.ctx_of(self.word_id(v)).idx.map_or(0..0, |i| {
            let lo = self.nxt_off + 4 * self.off(i) as usize;
            let hi = self.nxt_off + 4 * self.off(i + 1) as usize;
            lo..hi
        });
        LeU32Slice(&self.raw[range])
    }

    /// `word` for a caller that looked the ids up once: `ctx` from `context_of(v)`, `w` from `word_id`. `cfg` as in `unigram_back`: the
    /// prediction row of a formal engine scores with `FORMAL_KN_BETA` like its decoding (research CLI `--kn-beta 0.75` and lm.profile_lm
    /// did the same); only `cfg.lam` and its beta count, never its trigram table.
    pub fn word_by_id(&self, cfg: impl Into<Scoring>, ctx: Ctx, w: Option<u32>, lp: f64) -> f64 {
        let cfg = cfg.into();
        word_term(cfg.lam, self.prob_c_kn(ctx, w, pow10(lp), self.kn_beta_of(cfg)), lp)
    }

    pub fn context_of(&self, v: &str) -> Ctx {
        self.ctx_of(self.word_id(v))
    }

    /// Tests: up to `per` vocabulary words of each kind of context `prob_back` meets (ids from 2 up, so the same words every time): a word with
    /// no row and no class, a word with no row and a class, a row and no class, a row and a class.
    #[cfg(test)]
    pub(crate) fn test_contexts_by_kind(&self, per: usize) -> [Vec<String>; 4] {
        let mut out: [Vec<String>; 4] = Default::default();
        for id in 2..self.v {
            let pc = self.plain_ctx(self.ctx_of(Some(id as u32)));
            let k = usize::from(pc.tot != 0.0) * 2 + usize::from(pc.cv.is_some());
            if out[k].len() < per {
                let raw: &[u8] = &self.raw;
                out[k].push(String::from_utf8_lossy(&raw[self.voff[id] as usize + 2..self.voff[id + 1] as usize]).into_owned());
            }
            if out.iter().all(|v| v.len() == per) {
                break;
            }
        }
        out
    }
}

/// Python `10 ** lp` is libm `pow`. With a constant base LLVM rewrites `powf` to `exp10`, which rounds
/// differently in the last bit (seen as 1-ulp score differences), so the base is hidden from the optimizer.
fn pow10(lp: f64) -> f64 {
    std::hint::black_box(10.0f64).powf(lp)
}

/// Python `f"{x:g}"` for a number in [0, 1] (6 significant digits, no trailing zeros): `1`, `0.5`, `0.123457`, `1e-05`.
fn fmt_g(x: f64) -> String {
    let e = format!("{x:.5e}");
    let (m, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if exp < -4 { format!("{}e-{:02}", trim(m), -exp) } else { trim(&format!("{:.*}", (5 - exp) as usize, x)) }
}

fn word_term(lam: f64, p: f64, lp: f64) -> f64 {
    lam * p.log10() + (1.0 - lam) * lp
}

/// Demotion table (docs/spec/decoder.md §2.4): `reading<TAB>word<TAB>delta<TAB>
/// category<TAB>source` rows. A word under a reading (syllables joined by `-`), or under `*` (every
/// reading), loses `delta` from its term score in decoding. A specific reading wins over `*`.
/// Only the format is checked here; `CappedLexicon::new` and `Demote::check` also require every row to
/// name an entry of the lexicon. The strict rules are mirrored by `load_demote` in reference/proto/lm.py.
#[derive(Clone, Default)]
pub struct Demote {
    /// (reading or "*", word, delta), in file order.
    rows: Vec<(String, String, f64)>,
}

/// Characters a field may not start or end with (the same set in lm.py): no stray whitespace.
pub(crate) const DEMOTE_EDGE: [char; 6] = [' ', '\t', '\r', '\x0b', '\x0c', '\u{a0}'];

/// `[0-9]+` or `[0-9]+.[0-9]+`, ASCII only (Python's `float` would also take `2_0`, other scripts' digits, ` 2`, `1e1`).
fn plain_decimal(s: &str) -> bool {
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    match s.split_once('.') {
        Some((a, b)) => digits(a) && digits(b),
        None => digits(s),
    }
}

impl Demote {
    /// `None` on a malformed row: not 5 non-empty fields, a field with surrounding whitespace, delta not
    /// a plain decimal that is finite and positive, a repeated (reading, word) key. Lines end at `\n`
    /// with an optional `\r` before it; empty lines and `#` lines are skipped.
    pub fn parse(text: &str) -> Option<Demote> {
        let mut rows: Vec<(String, String, f64)> = Vec::new();
        for line in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            let [reading, word, delta, category, source] = f[..] else { return None };
            let edge = |s: &str| s.is_empty() || s.starts_with(DEMOTE_EDGE) || s.ends_with(DEMOTE_EDGE);
            if [reading, word, delta, category, source].into_iter().any(edge) || !plain_decimal(delta) {
                return None;
            }
            let delta: f64 = delta.parse().ok().filter(|d: &f64| d.is_finite() && *d > 0.0)?;
            if rows.iter().any(|(r, w, _)| r == reading && w == word) {
                return None;
            }
            rows.push((reading.to_string(), word.to_string(), delta));
        }
        Some(Demote { rows })
    }

    /// The table's rows as entry positions: `(position, delta)` sorted by position, a specific reading overriding `*`, and per row whether it
    /// named an entry. Only one part of the lexicon is looked at: the positions `scan` (for `*` rows) and the readings whose entries are the
    /// layer's (`layer` true) or the core's (false). `word_at` gives the word at a position of that part.
    fn resolve<'w>(&self, base: &Lexicon, word_at: impl Fn(usize) -> &'w str, scan: std::ops::Range<usize>, layer: bool) -> (Vec<(usize, f64)>, Vec<bool>) {
        let mut at: std::collections::BTreeMap<usize, f64> = std::collections::BTreeMap::new();
        let mut found = vec![false; self.rows.len()];
        let stars: HashMap<&str, (usize, f64)> = self.rows.iter().enumerate().filter(|(_, (r, _, _))| r == "*").map(|(i, (_, w, d))| (w.as_str(), (i, *d))).collect();
        if !stars.is_empty() {
            for p in scan {
                if let Some(&(i, d)) = stars.get(word_at(p)) {
                    at.insert(p, d);
                    found[i] = true;
                }
            }
        }
        for (i, (reading, word, d)) in self.rows.iter().enumerate().filter(|(_, (r, _, _))| r != "*") {
            let syls: Vec<String> = reading.split('-').map(str::to_string).collect();
            let Some(r) = base.find(&base.ids(&syls)) else { continue };
            if base.in_layer(r) != layer {
                continue;
            }
            for p in base.range(r) {
                if word_at(p) == word {
                    at.insert(p, *d);
                    found[i] = true;
                }
            }
        }
        (at.into_iter().collect(), found)
    }

    /// Whether every row names an entry of `lex` (what `Engine::new` requires of demote.tsv).
    pub fn check(&self, lex: &Lexicon) -> bool {
        self.rows.iter().all(|(reading, word, _)| {
            if reading == "*" { lex.has_word(word) } else { lex.has(&reading.split('-').map(str::to_string).collect::<Vec<_>>(), word) }
        })
    }
}

/// The capped entries of a lexicon's core (cap_overlay in lm.py): the part of `CappedLexicon` that does not depend on the enabled packs when the
/// lexicon keeps them in a layer, so engines that differ only in their packs share one (`Arc`). It also holds the core's part of the prediction
/// index, built on first use.
pub struct CappedCore {
    /// The core's part of the V3 prediction index, with the identity of the model that built it.
    index: OnceLock<Arc<crate::predict::IndexCore>>,
    /// The core's part of the digits layer's legal tails (`CappedLexicon::legal`), built on first use.
    legal: OnceLock<Arc<crate::digits::Legal>>,
    ents: Vec<crate::Ent>,
    /// Demotion resolved once per entry: `(position in ents, delta)` sorted by position; empty without a table.
    deltas: Vec<(usize, f64)>,
    /// Per row of the demotion table: it names a core entry.
    found: Vec<bool>,
    /// One bit per core entry position whose word is in the capping overlay.
    overlay_bits: Vec<u64>,
    /// Only for a core that was parsed with pack rows in it (no layer): one bit per entry position whose score is not main's capped score (a
    /// forced pack word, or a pack word the model never saw), so `readings` can redo main's capping; empty otherwise.
    pack_bits: Vec<u64>,
    /// Only for such a core: its forced pack words, as `CappedLexicon::packs`.
    packs: Vec<(u32, u32)>,
    /// The unseen ceiling (`with_packs_ceil`; the layer's part uses this one): the count, and one bit per core entry position whose word is in a generated
    /// overlay row (kept beside `overlay_bits` so `main_list` redoes the same capping). `None` and empty without it: today's scores.
    unseen_ceil: Option<f64>,
    ceil_bits: Vec<u64>,
    built_for: (u64, usize, usize),
}

/// The bytes `CappedCore::cap_bits_sha256` hashes.
pub(crate) fn cap_bits_bytes(overlay: &[u64], pack: &[u64], ceil: &[u64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(27 + (overlay.len() + pack.len() + ceil.len()) * 8);
    for (tag, bits) in [(1u8, overlay), (2, pack), (3, ceil)] {
        out.push(tag);
        out.extend_from_slice(&(bits.len() as u64).to_le_bytes());
        bits.iter().for_each(|w| out.extend_from_slice(&w.to_le_bytes()));
    }
    out
}

/// The capped entries of the lexicon's layer, laid out like `Lexicon::layer_ents` (each reading re-sorted by the capped score).
#[derive(Default)]
struct CappedLayer {
    ents: Vec<crate::Ent>,
    /// `(entry position in the lexicon's numbering, delta)`, sorted.
    deltas: Vec<(usize, f64)>,
    /// One bit per layer entry (the index into `Lexicon::layer_ents`): its word is in the capping overlay / its score is not main's capped score.
    overlay_bits: Vec<u64>,
    pack_bits: Vec<u64>,
    /// One bit per layer entry: its word is in a generated overlay row (the unseen ceiling; empty without one).
    ceil_bits: Vec<u64>,
}

/// The lexicon as decoding sees it: same readings and string pool as the original (shared), with the
/// overlay cap applied to scores and every reading re-sorted (cap_overlay in lm.py). Decoding only;
/// syllable generation and candidate lists keep using the original lexicon.
pub struct CappedLexicon {
    /// V3 prediction index, built on first use, with the identity of the model that built it. It shares the capped core's part (`IndexCore`).
    index: OnceLock<(crate::predict::Index, (u64, usize, usize))>,
    base: Arc<Lexicon>,
    core: Arc<CappedCore>,
    layer: CappedLayer,
    /// The forced pack words (docs/spec/decoder.md §2.5: pack rows tagged `PACK_OOV_TAG`): `(off, len)` into
    /// the lexicon's string pool, one per distinct string, sorted by the string's bytes. Empty without a pack (the lexicon then behaves exactly as before).
    packs: Vec<(u32, u32)>,
    /// `Lm::identity` of the model the lexicon was capped with: `readings` must get the same one.
    built_for: (u64, usize, usize),
    /// The reading term (docs/spec/decoder.md §5, `with_reading`): while `reading_active` the decoder adds it to the path score of every
    /// single-character word that learning did not lift. `None` for a lexicon built without it (unit tests, `CappedLexicon::new`), whose arithmetic is then untouched.
    reading: Option<Arc<crate::reading::ReadingDecode>>,
    /// Evaluation switch (`set_reading_active`, `Engine::set_reading_decode`, the CLIs' `--no-reading-decode`): off, the decoder ignores `reading`.
    /// Atomic because the capped lexicon is shared (`Arc`) and the switch is flipped on a loaded model.
    reading_active: std::sync::atomic::AtomicBool,
    /// The word-boost table (docs/spec/decoder.md §4.8, `with_word_boost`): the entry positions (this lexicon's numbering, sorted) of its rows and
    /// the first 8 hex digits of the file's SHA-256. `None` for a lexicon built without the table, whose arithmetic is then untouched.
    boost: Option<(Vec<usize>, String)>,
    /// Evaluation switch (`set_word_boost`; the CLIs' `--no-word-boost`): off, the decoder ignores `boost`. Atomic like `reading_active`.
    boost_on: std::sync::atomic::AtomicBool,
    /// The bits of the value one use of a table row adds (`WORD_BOOST`, or the CLIs' evaluation-only `--word-boost V`).
    boost_value: std::sync::atomic::AtomicU64,
}

/// docs/spec/decoder.md §4.8: what one use of a row of `word-boost.tsv` adds to the word's term on a decoder path (log10, the n-gram score's
/// scale; one value for every row). Selected by the SCHOOL-1 contract §2.4 (revision 8): the value of the grid {0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0}
/// that puts the most of the school check set's B rows first in the shipping chat setting, measured with `shanjie-eval --word-boost V`
/// (22 rows: 4 without the table, 10 at 2.0; n-gram alone 17 at 2.0, the rest lost to the rerank and the colloquial term).
pub const WORD_BOOST: f64 = 2.0;

/// One row of `word-boost.tsv` as `WordBoost::parse_rows` reads it: its line in the file (from 1), the word, the reading's syllables and
/// whether the layer column says `school-list` (else `base`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordBoostRow {
    pub line: usize,
    pub word: String,
    pub syls: Vec<String>,
    pub school: bool,
}

/// The word-boost table (docs/spec/decoder.md §4.8; `data/lexicon/word-boost.tsv`), loaded and checked against the layers by
/// `engine::load_word_boost`: the (reading, word) pairs in effect and the SHA-256 of the file's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordBoost {
    rows: Vec<(Vec<String>, String)>,
    sha256: String,
}

impl WordBoost {
    /// The rows of the file's text, format only: `word<TAB>reading<TAB>layer<TAB>note`, the reading's syllables separated by one space,
    /// the layer `base` or `school-list`; `#` lines and blank lines are skipped. An error names the line: a row that is not four fields, a
    /// word that is not all Han characters, a reading with an empty syllable or not one syllable per character, a layer that is neither
    /// name, or a (reading, word) that an earlier row has.
    pub fn parse_rows(text: &str) -> Result<Vec<WordBoostRow>, String> {
        let mut rows: Vec<WordBoostRow> = Vec::new();
        let mut seen: HashSet<(Vec<String>, String)> = HashSet::new();
        for (i, l) in text.lines().enumerate() {
            if l.trim().is_empty() || l.starts_with('#') {
                continue;
            }
            let line = i + 1;
            let f: Vec<&str> = l.split('\t').collect();
            let [word, reading, layer, _] = f[..] else { return Err(format!("line {line}: expected word<TAB>reading<TAB>layer<TAB>note")) };
            if word.is_empty() || !word.chars().all(crate::learn::is_han) {
                return Err(format!("line {line}: the word is not all Han characters"));
            }
            let syls: Vec<String> = reading.split(' ').map(String::from).collect();
            if syls.iter().any(|s| s.is_empty() || s.contains(char::is_whitespace) || s.contains('-')) {
                return Err(format!("line {line}: the reading is not syllables separated by one space"));
            }
            if word.chars().count() != syls.len() {
                return Err(format!("line {line}: the word's length differs from its syllable count"));
            }
            let school = match layer {
                "base" => false,
                "school-list" => true,
                _ => return Err(format!("line {line}: the layer is neither base nor school-list")),
            };
            if !seen.insert((syls.clone(), word.to_string())) {
                return Err(format!("line {line}: this word under this reading is in an earlier row"));
            }
            rows.push(WordBoostRow { line, word: word.to_string(), syls, school });
        }
        Ok(rows)
    }

    /// The table of `rows` (those in effect) read from the file whose bytes are `text`.
    pub fn new(rows: impl IntoIterator<Item = WordBoostRow>, text: &str) -> WordBoost {
        WordBoost { rows: rows.into_iter().map(|r| (r.syls, r.word)).collect(), sha256: crate::eval::sha256_hex(text.as_bytes()) }
    }

    /// The SHA-256 (hex) of the file the table was read from.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// How many rows are in effect.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// What `CappedCore::capped` asks of a word (see there).
struct WordFlags {
    overlay: bool,
    pack: bool,
    forced: bool,
    generated: bool,
}

/// The overlay words of the capping as bits of the core's word index (`Lexicon::find_wix` of the lexicon's core view; `Engine::install_lm` builds it from
/// overlay-add.tsv and names-add.tsv by `feed_line`; the packs' words are the layer's, not in it): `bits` for the words of the main entries, `extra` for a
/// word that only a colloquial row has (no index; the shipped data has none), which is all `with_packs` could see of it.
pub(crate) struct CapMask {
    pub(crate) bits: Vec<u64>,
    pub(crate) extra: HashSet<String>,
}

impl CapMask {
    pub(crate) fn new(lex: &Lexicon) -> CapMask {
        CapMask { bits: vec![0; lex.core_word_count().div_ceil(64)], extra: HashSet::new() }
    }

    /// One row of an overlay file (line end removed): the word of its second column is an overlay word. `colloq` holds the words of the colloquial rows,
    /// the only entries a word with no index can name; any other word with no index names no entry and is not kept.
    pub(crate) fn feed_line(&mut self, lex: &Lexicon, colloq: &HashSet<&str>, line: &str) {
        let Some(w) = line.split('\t').nth(1) else { return };
        match lex.find_wix(w) {
            Some(i) => self.bits[i as usize >> 6] |= 1 << (i & 63),
            None if colloq.contains(w) => {
                self.extra.insert(w.to_string());
            }
            None => {}
        }
    }
}

/// Column 4 of a pack row that the pack builder marks as forced (docs/spec/decoder.md §2.5): the word is unknown to the
/// model when decoding and keeps the pack's score. Other pack rows are capped as in main.
pub const PACK_OOV_TAG: &str = "acg-oov";

/// An overlay word's score capped at its corpus frequency, or lowered by the unseen penalty when the model never saw it.
/// `ceil` (`with_packs_ceil`, evaluation only): for a never-seen word of a generated overlay source the count it may at most be scored as.
fn capped_score(lm: &Lm, score: f64, w: &str, ceil: Option<f64>) -> f64 {
    let c = lm.count(w);
    if c != 0 {
        score.min((c as f64 / lm.total() as f64).log10())
    } else {
        let s = score - UNSEEN_OVERLAY_PENALTY;
        ceil.map_or(s, |k| s.min((k / lm.total() as f64).log10()))
    }
}

/// Column 4 of the overlay rows built from title lists and dictionary headwords without any usage count (tools/build_overlay.py:
/// wiki titles and the dictionary supplement). Only their words take the unseen ceiling; hand-kept rows (manual, slang), the names layer
/// and the packs carry a deliberate bonus and keep today's rule.
pub const GENERATED_OVERLAY_TAGS: [&str; 3] = ["wikt", "zhwiki", "萌典補詞"];

/// Best first, the one order both the decoder's entries and `readings` sort by (stable, NaN as equal).
fn desc(a: f64, b: f64) -> std::cmp::Ordering {
    b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
}

/// The score the less-typed spelling of a variant-order row may not pass: the best score of `more` in `list`, minus `VARIANT_GAP`.
fn variant_limit<'a>(list: impl Iterator<Item = (&'a str, f64)>, more: &str) -> f64 {
    list.filter(|&(w, _)| w == more).map(|(_, s)| s).fold(f64::NEG_INFINITY, f64::max) - crate::VARIANT_GAP
}

fn bit(bits: &[u64], p: usize) -> bool {
    bits[p / 64] >> (p % 64) & 1 == 1
}

fn col(text: &str, k: usize) -> impl Iterator<Item = &str> {
    text.lines().filter_map(move |l| l.split('\t').nth(k))
}

/// The words of the rows tagged `PACK_OOV_TAG`.
fn forced_words(rows: &str) -> HashSet<&str> {
    rows.lines().filter(|l| l.split('\t').nth(3) == Some(PACK_OOV_TAG)).filter_map(|l| l.split('\t').nth(1)).collect()
}

/// The words of the rows whose column 4 is one of `GENERATED_OVERLAY_TAGS` (the unseen ceiling's words).
fn generated_words(overlay: &str) -> HashSet<&str> {
    overlay.lines().filter(|l| l.split('\t').nth(3).is_some_and(|t| GENERATED_OVERLAY_TAGS.contains(&t))).filter_map(|l| l.split('\t').nth(1)).collect()
}

/// What `cap_part` writes beside the capped entries of one part (the core's or the layer's): one bit per entry of the part. `overlay`: its word is an
/// overlay word. `pack` (empty unless a pack word can be exempt or forced): its score is not main's capped score (a forced pack word, or an exempt pack
/// word the model never saw), so `main_list` can redo main's capping. `ceil` (empty without the unseen ceiling): its word is in a generated overlay row.
#[derive(Default)]
struct PartBits {
    overlay: Vec<u64>,
    pack: Vec<u64>,
    ceil: Vec<u64>,
}

impl PartBits {
    fn new(entries: usize, pack: bool, ceil: bool) -> PartBits {
        let bits = entries.div_ceil(64);
        PartBits { overlay: vec![0; bits], pack: vec![0; if pack { bits } else { 0 }], ceil: vec![0; if ceil { bits } else { 0 }] }
    }
}

/// The cap, the re-sort and the variant-order step of the entries in `ranges` (entry position ranges of `base`, one per reading) on `ents` (their
/// file-score entries, laid out so that position `p` of the lexicon is `ents[p - shift]`). `class(i, word)` says of the entry at `ents[i]` which
/// `WordFlags` its word has: an overlay word, a word of the exempt packs (kept at the pack's score when the model never saw it), a forced word, a
/// generated one (the unseen ceiling). `owns(r)` says whether the variant-order rows of reading `r` are this part's. Sets `bits` and returns the
/// forced words found.
#[allow(clippy::too_many_arguments)]
fn cap_part(
    base: &Lexicon,
    ranges: impl Iterator<Item = std::ops::Range<usize>>,
    owns: impl Fn(usize) -> bool,
    ents: &mut [crate::Ent],
    shift: usize,
    class: impl Fn(usize, &str) -> WordFlags,
    unseen_ceil: Option<f64>,
    bits: &mut PartBits,
    lm: &Lm,
) -> Vec<(u32, u32)> {
    let mut packs = Vec::new();
    for range in ranges {
        let range = range.start - shift..range.end - shift;
        for i in range.clone() {
            let e = &mut ents[i];
            let w = base.str_at(e.off, e.len);
            let WordFlags { overlay: over, pack: in_pack, forced: in_forced, generated } = class(i, w);
            let unseen_pack = !in_forced && over && in_pack && lm.count(w) == 0;
            bits.overlay[i / 64] |= (over as u64) << (i % 64);
            if !bits.pack.is_empty() {
                bits.pack[i / 64] |= ((in_forced || unseen_pack) as u64) << (i % 64);
            }
            let ceil = unseen_ceil.filter(|_| generated);
            if ceil.is_some() && !bits.ceil.is_empty() {
                bits.ceil[i / 64] |= 1 << (i % 64);
            }
            if in_forced {
                packs.push((e.off, e.len));
            } else if over && !unseen_pack {
                e.score = capped_score(lm, e.score, w, ceil);
            }
        }
        ents[range].sort_by(|a, b| desc(a.score, b.score));
    }
    // Variant order again, on the capped scores (docs/spec/decoder.md §2.3): the cap may have put a common spelling that is an
    // overlay word under the one people type less.
    for (r, v) in base.variants().iter().filter(|(r, _)| owns(*r)) {
        let range = base.range(*r);
        let range = range.start - shift..range.end - shift;
        let word_of = |e: &crate::Ent| base.str_at(e.off, e.len);
        let limit = variant_limit(ents[range.clone()].iter().map(|e| (word_of(e), e.score)), &v.more);
        for e in &mut ents[range.clone()] {
            if word_of(e) == v.less {
                e.score = e.score.min(limit);
            }
        }
        ents[range].sort_by(|a, b| desc(a.score, b.score));
    }
    packs
}

fn sort_packs(base: &Lexicon, packs: &mut Vec<(u32, u32)>) {
    packs.sort_by(|a, b| base.str_at(a.0, a.1).cmp(base.str_at(b.0, b.1)));
    packs.dedup_by(|a, b| base.str_at(a.0, a.1) == base.str_at(b.0, b.1));
}

impl CappedCore {
    /// The core's part of the prediction index built from this capped core; `base` is the core view it was capped on.
    pub(crate) fn index_core(&self, base: Arc<Lexicon>, lm: &Lm) -> crate::predict::IndexCore {
        crate::predict::IndexCore::new(base, |lex, r| main_list(lex, self, None, r, lm), lm)
    }

    /// Puts a core part of the prediction index that was read from a mapped file where `predict_index` would build one (`Engine::install_lm`,
    /// before the first `predict_index`). False when there is one already (it is kept).
    pub(crate) fn set_index(&self, index: crate::predict::IndexCore) -> bool {
        self.index.set(Arc::new(index)).is_ok()
    }

    /// Where the core part of the prediction index came from: `mmap` (a mapped `predidx-core.sjpi`, `engine::attach_predidx`) or `text`
    /// (built, or not built yet).
    pub fn index_source(&self) -> &'static str {
        self.index().map_or("text", |i| i.source())
    }

    /// The core part of the prediction index, when it is there already.
    pub(crate) fn index(&self) -> Option<&Arc<crate::predict::IndexCore>> {
        self.index.get()
    }

    pub(crate) fn unseen_ceil(&self) -> Option<f64> {
        self.unseen_ceil
    }

    /// SHA-256 over the three capping bit vectors (`overlay_bits`, `pack_bits`, `ceil_bits`, in this order): for each, one tag byte (1, 2, 3),
    /// its length in words as a little-endian u64, then its words little-endian. What `predidx-core.sjpi` binds (docs/spec/prediction-index-binary.md
    /// §2): the bits say which entries the cap treated as overlay words, so any change to overlay-add.tsv, names-add.tsv, the pack rows of a
    /// one-text lexicon or the evaluation CLI's extra rows that moves a score changes this value.
    pub(crate) fn cap_bits_sha256(&self) -> [u8; 32] {
        crate::eval::sha256(&cap_bits_bytes(&self.overlay_bits, &self.pack_bits, &self.ceil_bits))
    }
    /// The core of `base` (which has no layer) capped: every word of `overlay`'s second column at its corpus frequency, the rows of `pack_text`
    /// (only when the core itself was parsed with pack rows) by their tag, as `CappedLexicon::with_packs_ceil` says. A row of the demotion table that
    /// names no entry is `found[i] == false`.
    pub fn build(base: &Lexicon, overlay: &str, pack_text: &str, lm: &Lm, demote: Option<&Demote>, unseen_ceil: Option<f64>) -> CappedCore {
        let generated: HashSet<&str> = if unseen_ceil.is_some() { generated_words(overlay) } else { HashSet::new() };
        let words: HashSet<&str> = col(overlay, 1).collect();
        let pack: HashSet<&str> = col(pack_text, 1).collect();
        let forced = forced_words(pack_text);
        let flags = |w: &str| WordFlags { overlay: words.contains(w), pack: pack.contains(w), forced: forced.contains(w), generated: generated.contains(w) };
        Self::capped(base, lm, demote, unseen_ceil, !pack.is_empty(), flags)
    }

    /// `build` for the engine (`Engine::install_lm`), with the overlay words as bits of the core's own word index instead of text, so neither the 21 MB
    /// overlay text nor the sets built from it exist: `cap` holds the words of overlay-add.tsv and names-add.tsv (`CapMask`). The core has no pack
    /// word: the packs' rows are the layer's (`CappedLexicon::layered`). The result equals `build` on the text of those files and no pack rows,
    /// field by field (the unseen ceiling is the evaluation CLI's alone, so it is off here).
    pub(crate) fn with_word_masks(base: &Lexicon, cap: &CapMask, lm: &Lm, demote: Option<&Demote>) -> CappedCore {
        let flags = |w: &str| {
            let overlay = match base.find_wix(w) {
                Some(i) => cap.bits[i as usize >> 6] >> (i & 63) & 1 == 1,
                // A word with no index is a colloquial-row word that only the files name.
                None => cap.extra.contains(w),
            };
            WordFlags { overlay, pack: false, forced: false, generated: false }
        };
        Self::capped(base, lm, demote, None, false, flags)
    }

    /// The one capping both constructors share: `flags` says, per word, whether it is an overlay word, a pack word of an enabled `PACK_OOV` pack,
    /// forced, or a generated one (the unseen ceiling); `has_pack` is whether there is any pack word (`pack` bits are kept only then).
    fn capped(base: &Lexicon, lm: &Lm, demote: Option<&Demote>, unseen_ceil: Option<f64>, has_pack: bool, flags: impl Fn(&str) -> WordFlags) -> CappedCore {
        assert!(!base.has_layer(), "the capped core is built on the lexicon's core view");
        let mut ents: Vec<crate::Ent> = (0..base.core_ents()).map(|p| base.core_ent(p)).collect();
        let mut bits = PartBits::new(ents.len(), has_pack, unseen_ceil.is_some());
        // The colloquial rows' words are capped like any other (their ranges follow the readings').
        let ranges = (0..base.n_readings()).map(|r| base.range(r)).chain(base.colloq_ranges());
        let mut packs = cap_part(base, ranges, |_| true, &mut ents, 0, |_, w| flags(w), unseen_ceil, &mut bits, lm);
        sort_packs(base, &mut packs);
        let (deltas, found) = match demote {
            Some(d) => d.resolve(base, |p| base.str_at(ents[p].off, ents[p].len), 0..ents.len(), false),
            None => (Vec::new(), Vec::new()),
        };
        CappedCore { index: OnceLock::new(), legal: OnceLock::new(), ents, deltas, found, overlay_bits: bits.overlay, pack_bits: bits.pack, packs, unseen_ceil, ceil_bits: bits.ceil, built_for: lm.identity() }
    }

    /// Whether every row of the demotion table named an entry of the core.
    fn all_found(&self) -> bool {
        self.found.iter().all(|&f| f)
    }
}

impl CappedLexicon {
    /// Gives the decoder the reading term (docs/spec/decoder.md §5): `rd` is built by `engine::load_reading_decode` from this lexicon's
    /// merged `Lexicon` and the data directory, the one function the engine, the evaluation CLI and the replay all call. It is active from here
    /// (`set_reading_active` switches it).
    /// `rd` is shared, not copied: an engine built from another's loaded parts reuses the same table (`Engine::new_shared`).
    pub fn with_reading(mut self, rd: impl Into<Arc<crate::reading::ReadingDecode>>) -> CappedLexicon {
        self.reading = Some(rd.into());
        self
    }

    /// The reading table this lexicon decodes with, for an engine that shares it.
    pub fn reading_table(&self) -> Option<&Arc<crate::reading::ReadingDecode>> {
        self.reading.as_ref()
    }

    /// The summary-line tag of the table the decoder adds (`ReadingDecode::tag`), `None` without one or while it is switched off.
    pub fn reading_tag(&self) -> Option<String> {
        self.reading.as_ref().filter(|_| self.reading_active.load(std::sync::atomic::Ordering::Relaxed)).map(|rd| rd.tag())
    }

    /// Whether the decoder adds the reading term from the next decode on (default on once `with_reading` gave one; nothing to switch without it).
    pub fn set_reading_active(&self, on: bool) {
        self.reading_active.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Gives the decoder the word-boost table (docs/spec/decoder.md §4.8): every entry of this lexicon whose (lexicon reading, word) is a row
    /// of `wb` gains the boost value on each decoder path that uses it. `wb` comes from `engine::load_word_boost`, the one function the engine
    /// and the evaluation CLI call. Active from here at `WORD_BOOST` (`set_word_boost` switches it and changes the value). A row whose
    /// (reading, word) this lexicon lacks marks nothing.
    pub fn with_word_boost(mut self, wb: &WordBoost) -> CappedLexicon {
        let base = &*self.base;
        let mut pos: Vec<usize> = Vec::new();
        for (syls, word) in &wb.rows {
            if let Some(r) = base.find(&base.ids(syls)) {
                pos.extend(base.range(r).filter(|&p| self.word_of(self.cent(p)) == word));
            }
        }
        pos.sort_unstable();
        pos.dedup();
        self.boost = Some((pos, wb.sha256[..8].to_string()));
        self
    }

    /// Evaluation switch and value (the CLIs' `--no-word-boost` and `--word-boost V`; the engine passes `true` and `WORD_BOOST`): whether the
    /// decoder adds the boost from the next decode on, and how much one use of a row adds. Nothing to switch without `with_word_boost`.
    pub fn set_word_boost(&self, on: bool, value: f64) {
        self.boost_on.store(on, std::sync::atomic::Ordering::Relaxed);
        self.boost_value.store(value.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    /// The summary-line tag of the table the decoder uses: `+wb:<first 8 hex of the file's SHA-256>`, then `:b<V>` when the value is not
    /// `WORD_BOOST`. `None` without a table or while it is switched off.
    pub fn word_boost_tag(&self) -> Option<String> {
        let (_, sha8) = self.boost.as_ref().filter(|_| self.boost_on.load(std::sync::atomic::Ordering::Relaxed))?;
        let v = f64::from_bits(self.boost_value.load(std::sync::atomic::Ordering::Relaxed));
        Some(if v == WORD_BOOST { format!("+wb:{sha8}") } else { format!("+wb:{sha8}:b{v}") })
    }

    /// The boosted entry positions and the value for one decode: `None` without a table, with it switched off, or at value 0 (the
    /// arithmetic is then exactly that of a lexicon without the table).
    fn boost_now(&self) -> Option<(&[usize], f64)> {
        let (pos, _) = self.boost.as_ref().filter(|_| self.boost_on.load(std::sync::atomic::Ordering::Relaxed))?;
        let v = f64::from_bits(self.boost_value.load(std::sync::atomic::Ordering::Relaxed));
        (v != 0.0 && !pos.is_empty()).then_some((pos.as_slice(), v))
    }

    /// Whether `word` is a forced pack word (a pack row tagged `PACK_OOV_TAG`, docs/spec/decoder.md §2.5).
    pub fn is_pack(&self, word: &str) -> bool {
        self.packs.binary_search_by(|&(off, len)| self.base.str_at(off, len).cmp(word)).is_ok()
    }

    /// The model id the decoder scores `word` with: `None` (unknown) for a forced pack word, whose score then comes from the
    /// pack alone; `Lm::word_id` for every other word, unforced pack words included. The decoder (`decode*`, the start word) and `total_score` resolve their word ids
    /// here; prediction, `history()`, the digits layer and 常談 still use the string, unchanged by design (docs/spec/decoder.md §2.5).
    pub fn model_id(&self, lm: &Lm, word: &str) -> Option<u32> {
        if self.is_pack(word) { None } else { lm.word_id(word) }
    }

    /// The prediction index (V3), built from this lexicon and `lm` the first time (hundreds of ms, tens of MB, for the core's part, which
    /// every capped lexicon on the same `CappedCore` shares; the layer's part is small). Later calls must pass the same model (checked in debug
    /// builds by `Lm::identity`); the index holds its word ids.
    pub fn predict_index(&self, lm: &Lm) -> &crate::predict::Index {
        let (idx, built_for) = self.index.get_or_init(|| {
            let core = self.core.index.get_or_init(|| Arc::new(self.index_core(lm))).clone();
            (crate::predict::Index::over(core, self, lm), lm.identity())
        });
        debug_assert!(*built_for == lm.identity() && self.core.built_for == lm.identity(), "the prediction index was built for another model");
        idx
    }

    /// The core's part of the prediction index, built from the capped core.
    pub(crate) fn index_core(&self, lm: &Lm) -> crate::predict::IndexCore {
        self.core.index_core(Arc::new(self.base.core_view()), lm)
    }

    /// The constructor without packs (`with_packs` is the one with them). `overlay` is the text of overlay-add.tsv; every word in its second
    /// column (whether the entry came from the base or the overlay) is capped at its corpus frequency.
    pub fn new(base: Arc<Lexicon>, overlay: &str, lm: &Lm, demote: Option<&Demote>) -> Option<CappedLexicon> {
        Self::with_packs(base, overlay, "", lm, demote)
    }

    /// `new` with the rows of the enabled optional packs (`pack_text`, the same rows `overlay` also holds, `--extra-overlay` rows
    /// not among them; docs/spec/decoder.md §2.5): the words of rows tagged `PACK_OOV_TAG` keep the pack's score (no cap,
    /// no unseen penalty) and score as unknown to the model (`model_id`); the other pack words are capped as in main, except that a word
    /// the model never saw keeps the pack's score instead of losing `UNSEEN_OVERLAY_PENALTY`. An empty `pack_text` is `new`.
    /// A lexicon with a layer gets its core capped here and the layer by `layered` (an engine that has a capped core already calls that).
    pub fn with_packs(base: Arc<Lexicon>, overlay: &str, pack_text: &str, lm: &Lm, demote: Option<&Demote>) -> Option<CappedLexicon> {
        Self::with_packs_ceil(base, overlay, pack_text, lm, demote, None)
    }

    /// `with_packs` with the unseen ceiling (evaluation only, `shanjie-eval --unseen-ceiling K`; the engine passes `None`): a word of a
    /// generated overlay row (`GENERATED_OVERLAY_TAGS`) that the model never saw is scored `min(score − UNSEEN_OVERLAY_PENALTY, log10(K / N))`,
    /// so with K < 1 it sits below every word the corpus saw once. The flat score of those rows minus the penalty is otherwise the score of
    /// a word seen about 4 (2 characters) to 15 (4 characters) times. `None` is `with_packs`, bit for bit. On a lexicon with a layer the ceiling
    /// is applied to the core's part and to the layer's part alike.
    pub fn with_packs_ceil(base: Arc<Lexicon>, overlay: &str, pack_text: &str, lm: &Lm, demote: Option<&Demote>, unseen_ceil: Option<f64>) -> Option<CappedLexicon> {
        if base.has_layer() {
            let core = Arc::new(CappedCore::build(&base.core_view(), overlay, "", lm, demote, unseen_ceil));
            return Self::layered_from_text(base, core, overlay, pack_text, lm, demote);
        }
        let core = CappedCore::build(&base, overlay, pack_text, lm, demote, unseen_ceil);
        if !core.all_found() {
            return None;
        }
        Some(CappedLexicon { index: OnceLock::new(), packs: core.packs.clone(), built_for: core.built_for, base, core: Arc::new(core), layer: CappedLayer::default(), reading: None, reading_active: std::sync::atomic::AtomicBool::new(true), boost: None, boost_on: std::sync::atomic::AtomicBool::new(true), boost_value: std::sync::atomic::AtomicU64::new(WORD_BOOST.to_bits()) })
    }

    /// The capped lexicon of `base` over a capped core that is already built (`core`: of the same lexicon core and the same model, capped with
    /// the always-on overlay): only the layer's readings are capped here, from what the layer itself knows of its rows (`Lexicon::with_layer_exempt`:
    /// every row's word is an overlay word; which words are the exempt packs' and which are forced). What the engine calls: it keeps no pack text.
    /// `None` when a row of the demotion table names no entry.
    pub fn layered(base: Arc<Lexicon>, core: Arc<CappedCore>, lm: &Lm, demote: Option<&Demote>) -> Option<CappedLexicon> {
        let src = base.layer_ents().1;
        let class = |i: usize, w: &str| {
            let (row_word, f) = base.layer_cap_class(i, w);
            WordFlags { overlay: row_word || (src[i] != u32::MAX && bit(&core.overlay_bits, src[i] as usize)), pack: f & crate::ROW_EXEMPT != 0, forced: f & crate::ROW_FORCED != 0, generated: false }
        };
        let (layer, packs) = Self::cap_layer(&base, &core, class, base.has_layer(), lm, demote)?;
        Some(Self::over(base, core, layer, packs, lm))
    }

    /// `layered` from texts, for `with_packs_ceil` (the evaluation CLI and the tests, which hand the texts over): `layer_text` holds the layer's rows
    /// (more rows do no harm: their second column is the set of overlay words the core's bits do not cover), `pack_rows` the rows of the packs
    /// treated by their tag.
    fn layered_from_text(base: Arc<Lexicon>, core: Arc<CappedCore>, layer_text: &str, pack_rows: &str, lm: &Lm, demote: Option<&Demote>) -> Option<CappedLexicon> {
        let src = base.layer_ents().1;
        let words: HashSet<&str> = col(layer_text, 1).collect();
        let pack: HashSet<&str> = col(pack_rows, 1).collect();
        let forced = forced_words(pack_rows);
        let generated: HashSet<&str> = if core.unseen_ceil.is_some() { generated_words(layer_text) } else { HashSet::new() };
        let class = |i: usize, w: &str| {
            let copy = src[i] != u32::MAX;
            WordFlags {
                overlay: (copy && bit(&core.overlay_bits, src[i] as usize)) || words.contains(w),
                pack: pack.contains(w),
                forced: forced.contains(w),
                generated: (copy && !core.ceil_bits.is_empty() && bit(&core.ceil_bits, src[i] as usize)) || generated.contains(w),
            }
        };
        let (layer, packs) = Self::cap_layer(&base, &core, class, !pack.is_empty(), lm, demote)?;
        Some(Self::over(base, core, layer, packs, lm))
    }

    fn over(base: Arc<Lexicon>, core: Arc<CappedCore>, layer: CappedLayer, packs: Vec<(u32, u32)>, lm: &Lm) -> CappedLexicon {
        CappedLexicon { index: OnceLock::new(), built_for: lm.identity(), base, core, layer, packs, reading: None, reading_active: std::sync::atomic::AtomicBool::new(true), boost: None, boost_on: std::sync::atomic::AtomicBool::new(true), boost_value: std::sync::atomic::AtomicU64::new(WORD_BOOST.to_bits()) }
    }

    /// The layer's readings capped (`class` as `cap_part` takes it; `has_pack`: whether any word can be exempt or forced), its demotions
    /// resolved, and the forced words. `None` when a row of the demotion table names no entry of the core or the layer.
    fn cap_layer(base: &Lexicon, core: &CappedCore, class: impl Fn(usize, &str) -> WordFlags, has_pack: bool, lm: &Lm, demote: Option<&Demote>) -> Option<(CappedLayer, Vec<(u32, u32)>)> {
        assert!(core.built_for == lm.identity() && core.pack_bits.is_empty(), "the capped core belongs to this model and holds no pack row");
        let n = base.core_ents();
        let mut ents = base.layer_ents().0.to_vec();
        let mut bits = PartBits::new(ents.len(), has_pack, core.unseen_ceil.is_some());
        let readings: Vec<usize> = base.layer_readings().collect();
        let mut packs = cap_part(base, readings.iter().map(|&r| base.range(r)), |r| base.in_layer(r), &mut ents, n, class, core.unseen_ceil, &mut bits, lm);
        sort_packs(base, &mut packs);
        let deltas = match demote {
            Some(d) => {
                let (deltas, found) = d.resolve(base, |p| base.str_at(ents[p - n].off, ents[p - n].len), n..n + ents.len(), true);
                if core.found.len() != found.len() || !core.found.iter().zip(&found).all(|(a, b)| *a || *b) {
                    return None;
                }
                deltas
            }
            None => Vec::new(),
        };
        Some((CappedLayer { ents, deltas, overlay_bits: bits.overlay, pack_bits: bits.pack, ceil_bits: bits.ceil }, packs))
    }

    /// The legal tails of the digits layer (docs/spec/english-mixed.md §7.1) over this lexicon's readings: the core's part is built once per capped
    /// core and shared, the layer's readings are added over it.
    pub fn legal(&self, lm: &Lm) -> crate::digits::Legal {
        let core = self.core.legal.get_or_init(|| {
            let cv = self.base.core_view();
            let strs = |r: usize| -> (Vec<&str>, Vec<(&str, f64)>) {
                (cv.key_of(r).iter().map(|i| cv.syl_names()[i as usize].as_str()).collect(), main_list(&cv, &self.core, None, r, lm).into_iter().map(|e| (cv.str_at(e.off, e.len), e.score)).collect())
            };
            Arc::new(crate::digits::Legal::new((0..cv.n_readings()).map(strs)))
        });
        crate::digits::Legal::over(core.clone(), self.layer_readings(lm))
    }

    /// The capped core, for an engine that shares it (`layered`).
    pub fn core(&self) -> &Arc<CappedCore> {
        &self.core
    }

    /// The capped entry at a position of the lexicon's numbering.
    fn cent(&self, p: usize) -> &crate::Ent {
        let n = self.core.ents.len();
        if p < n { &self.core.ents[p] } else { &self.layer.ents[p - n] }
    }

    /// Demotion deltas of the entries at positions `range` (usually none): `(position, delta)`.
    fn deltas_in(&self, range: &std::ops::Range<usize>) -> &[(usize, f64)] {
        let deltas = if range.start < self.core.ents.len() { &self.core.deltas } else { &self.layer.deltas };
        let lo = deltas.partition_point(|&(p, _)| p < range.start);
        let hi = deltas.partition_point(|&(p, _)| p < range.end);
        &deltas[lo..hi]
    }

    /// Highest capped score of `word` under the reading `key` together with that entry's demotion delta
    /// (0.0 when the table has none; callers apply the on/off flag).
    pub fn best_lp_delta(&self, key: &[String], word: &str) -> Option<(f64, f64)> {
        self.best_lp_delta_with(key, word, false)
    }

    /// `best_lp_delta` with the colloquial rows of `key` too when `colloq` (the switch on; docs/spec/decoder.md §8.7).
    pub fn best_lp_delta_with(&self, key: &[String], word: &str, colloq: bool) -> Option<(f64, f64)> {
        let main = self.base.find(&self.base.ids(key)).map(|r| self.base.range(r));
        let mut best: Option<(f64, f64)> = None;
        for range in main.into_iter().chain(self.base.colloq_range(key).filter(|_| colloq)) {
            let dl = self.deltas_in(&range);
            for p in range {
                let e = self.cent(p);
                if self.word_of(e) == word && best.is_none_or(|(b, _)| e.score > b) {
                    best = Some((e.score, dl.iter().find(|&&(q, _)| q == p).map_or(0.0, |x| x.1)));
                }
            }
        }
        best
    }

    pub fn base(&self) -> &Arc<Lexicon> {
        &self.base
    }

    fn word_of(&self, e: &crate::Ent) -> &str {
        self.base.str_at(e.off, e.len)
    }

    /// Capped (word, score) list of one reading, best first; empty when the reading is unknown.
    pub fn entries(&self, key: &[String]) -> Vec<(&str, f64)> {
        match self.base.find(&self.base.ids(key)) {
            Some(r) => self.base.range(r).map(|p| (self.word_of(self.cent(p)), self.cent(p).score)).collect(),
            None => Vec::new(),
        }
    }

    /// Every reading with its capped (word, score) list, best first (build-time use, allocates). Pack words are capped here like any
    /// overlay word: the digits layer reads this, and the prediction index reads the same lists through `main_list`; both are unchanged by the pack. A reading that holds a
    /// pack word is rebuilt here the way `new` without the exemption orders it (base order, pack words capped with `lm`, the model the
    /// lexicon was built with, then a stable sort), so the engine keeps no second copy of those lists. The core's readings come first (in
    /// their order), then the readings only the layer has.
    pub fn readings<'s, 'm>(&'s self, lm: &'m Lm) -> impl Iterator<Item = (Vec<&'s str>, Vec<(&'s str, f64)>)> + use<'s, 'm> {
        debug_assert!(self.built_for == lm.identity(), "readings() needs the model the lexicon was capped with");
        (0..self.base.n_readings()).map(move |r| self.reading_strs(r, lm))
    }

    /// The readings whose entries are the layer's, as `readings` gives them.
    pub fn layer_readings<'s, 'm>(&'s self, lm: &'m Lm) -> impl Iterator<Item = (Vec<&'s str>, Vec<(&'s str, f64)>)> + use<'s, 'm> {
        self.base.layer_readings().map(move |r| self.reading_strs(r, lm))
    }

    fn reading_strs(&self, r: usize, lm: &Lm) -> (Vec<&str>, Vec<(&str, f64)>) {
        let key = self.base.key_of(r).iter().map(|i| self.base.syl_names()[i as usize].as_str()).collect();
        (key, self.main_list(r, lm).into_iter().map(|e| (self.base.str_at(e.off, e.len), e.score)).collect())
    }

    /// Reading `r`'s entries as main caps them (`readings`).
    pub(crate) fn main_list(&self, r: usize, lm: &Lm) -> Vec<crate::Ent> {
        main_list(&self.base, &self.core, Some(&self.layer), r, lm)
    }

    /// Highest capped score of `word` under the reading `key` (duplicate entries: the maximum).
    pub fn best_lp(&self, key: &[String], word: &str) -> Option<f64> {
        self.best_lp_with(key, word, false)
    }

    /// `best_lp` with the colloquial rows of `key` too when `colloq` (the switch on).
    pub fn best_lp_with(&self, key: &[String], word: &str, colloq: bool) -> Option<f64> {
        self.best_lp_delta_with(key, word, colloq).map(|x| x.0)
    }
}

/// Reading `r` of `base` with main's cap (every overlay word capped, a pack word like any other), best first, the variant-order rows applied.
/// `layer` is the capped layer of `base` (`None`: `base` has none).
fn main_list(base: &Lexicon, core: &CappedCore, layer: Option<&CappedLayer>, r: usize, lm: &Lm) -> Vec<crate::Ent> {
    let (range, n) = (base.range(r), core.ents.len());
    // The part the reading's entries are in: its capped entries, its file-score entries, its bit vectors, and where its positions start.
    let in_layer = matches!(layer, Some(_) if range.start >= n);
    let (capped, overlay_bits, pack_bits, ceil_bits, shift) = match layer {
        Some(l) if in_layer => (&l.ents[..], &l.overlay_bits, &l.pack_bits, &l.ceil_bits, n),
        _ => (&core.ents[..], &core.overlay_bits, &core.pack_bits, &core.ceil_bits, 0),
    };
    // The file-score entry at a position of the part: the layer's own list, or the core's image, one entry at a time.
    let file = |p: usize| if in_layer { base.layer_ents().0[p] } else { base.core_ent(p) };
    let range = range.start - shift..range.end - shift;
    // The bits are set per position; the capped entries permute positions only within a reading, so `range` covers the same bits.
    let mut list: Vec<crate::Ent> = if !pack_bits.is_empty() && range.clone().any(|p| bit(pack_bits, p)) {
        let mut l: Vec<crate::Ent> = range
            .map(|p| {
                let b = file(p);
                crate::Ent { score: if bit(overlay_bits, p) { capped_score(lm, b.score, base.str_at(b.off, b.len), core.unseen_ceil.filter(|_| bit(ceil_bits, p))) } else { b.score }, ..b }
            })
            .collect();
        l.sort_by(|a, b| desc(a.score, b.score));
        l
    } else {
        capped[range].to_vec()
    };
    let word_of = |e: &crate::Ent| base.str_at(e.off, e.len);
    for (_, v) in base.variants().iter().filter(|(vr, _)| *vr == r) {
        let limit = variant_limit(list.iter().map(|e| (word_of(e), e.score)), &v.more);
        list.iter_mut().filter(|e| word_of(e) == v.less).for_each(|e| e.score = e.score.min(limit));
        list.sort_by(|a, b| desc(a.score, b.score));
    }
    list
}

/// How a decoded segment ends: the sentence end, or the transition into a fixed word on its right.
#[derive(Clone, Copy)]
pub enum End<'a> {
    Eos,
    /// `delta` is the fixed word's demotion (0.0 for none).
    Next { word: &'a str, lp: f64, delta: f64 },
}

/// A word of a decoded path: the text, the lp it was scored with, its demotion delta, the count of syllables it covers (`.3`), the
/// fuzzy-sound marker (`.4`, docs/spec/decoder.md §6.5): the word was read through the fuzzy-sound alternative of a span
/// with no unknown syllable. The decoder sets the marker from the word's `Source`, never from the delta or the scores, and a learning
/// boost does not take it off. And the SINIT marker (`.5`, docs/spec/learning.md §7.2): a sentence-start single character
/// (rule 10) the decoder matched under `Sinit::Lift`: `Some((lp0, gain))`, the lp the word has without the lift and how much the lift added to the
/// path's score (the word's term lifted minus unlifted, 0 when its lp was not below its reading's best). Its recorded lp (`.1`) is lifted to its
/// reading's best, above its own best lp without being a learned boost. The engine turns a path with the marker into the path the `Sinit::Off`
/// decode would have (lp0, score minus the gain) before it enters the pool (`Engine::sinit_unlift`).
/// And the mixed-word marker (`.6`, docs/spec/decoder.md §4.7): the word is the Han part of a mixed word, put out through the edge of `MixedEdges`. Its
/// recorded lp is the whole score of the edge (the best ordinary path over its syllables plus the bonus) and its delta 0: it has no word term of its own.
pub type DecodedWord<'a> = (&'a str, f64, f64, usize, bool, Option<(f64, f64)>, bool);

/// docs/spec/decoder.md §4.7: what the edge of a mixed word adds to the score of the best ordinary path over the same syllables (log10, the unit of the lexicon
/// scores). Chosen on the grid {0.5, 1, 2, 3, 4, 6} by the two scans of docs/spec/english-mixed.md §14; always above 0, so the edge never ties with that path.
pub const MIXED_BONUS: f64 = 2.0;

/// docs/spec/decoder.md §4.7: the mixed words that may start the segment: each (the syllables its Han part covers from the segment's start, the Han part), and
/// the bonus (`MIXED_BONUS`; another value only from the engine's evaluation hook). The caller decides that the segment stands right behind the English part.
pub type MixedEdges<'e, 'a> = (&'e [(usize, &'a str)], f64);

/// A path: total score and its words.
pub type Scored<'a> = (f64, Vec<DecodedWord<'a>>);

/// A path with a fuzzy word is a fuzzy path.
pub fn fuzzy_path(ws: &[DecodedWord]) -> bool {
    ws.iter().any(|w| w.4)
}

/// The fuzzy-sound rule of the semantic correction (docs/spec/decoder.md §6.5), the one function the engine's rerank job
/// and the evaluation CLI both use. From the decoder's n-best (one path per surface): `None` when the n-gram first path is a fuzzy path
/// (a rescue: no rerank, the segment shows the n-gram first) or `topk` is 0 (nothing to rerank), otherwise the indices into the n-best of
/// the first `topk` paths that are not fuzzy paths, in n-best order (all of them if fewer; the n-gram first is the first). Without a
/// fuzzy-sound bit no word is a fuzzy word, so this is the first `topk` indices, as before.
pub fn rerank_pool(best: &[Scored<'_>], topk: usize) -> Option<Vec<usize>> {
    if fuzzy_path(&best.first()?.1) {
        return None;
    }
    let pool: Vec<usize> = best.iter().enumerate().filter(|(_, (_, ws))| !fuzzy_path(ws)).map(|(i, _)| i).take(topk).collect();
    (!pool.is_empty()).then_some(pool)
}

struct Hyp<'a> {
    score: f64,
    surface: String,
    words: Vec<DecodedWord<'a>>,
    /// The two history words (docs/spec/decoder.md §3.4): `prev` the one before `last`, `None` when unknown.
    prev: Option<u32>,
    last: Option<u32>,
    ctx: Ctx,
    /// The stored trigram context (`prev`, `last`), looked up once per hypothesis; always `None` when the table is not in use.
    tri: Option<TriCtx>,
}

/// Learned boost (docs/spec/learning.md §5.3, §6.1, §6.2): which records may boost is decided by `Learner::lookup` (single
/// characters only at the exact full two-character key, or at sentence start under `^>` plus the next syllable's reading, rule 10). A learned word scores
/// `best of its reading + eps * w / (w + 1)`, eps being `LEARN_EPS` (6.0) at the exact and last-character
/// levels and `LEARN_EPS_GLOBAL` (0, `Learn::eps_global`) at the global level, for weight `w`
/// (so a heavier record outranks a lighter one: a re-pick halves the displaced word), never
/// less than its own score. The boost enters the score only through `(1 - lambda) * lp` and the
/// backoff term, so the bigram's liking for the common word survives a small value. Measured on the
/// mirror run of eval/learn/cases.tsv (core/tests/engine_learn.rs, 2026-10-05; same-context sentences
/// that follow a re-pick of the pair's other word, key reachable): 2.0 learned 4 of 10, 4.0 learned
/// 8 of 10, 6.0 and 8.0 learned 9 of 10 (smallest value that gets there). The unlearned
/// remainder is a 3-syllable word winning over the taught 2-syllable one.
/// Not for a rule 10 record (a single character at sentence start, docs/spec/learning.md §7): with a semantic correction job the decode that
/// builds the pool ignores it (`Sinit::Off`) and a second one only finds the learned path (`Sinit::Lift`; the preference is the job's `EPS_SINIT_FINE` / `EPS_SINIT_MID` / `EPS_SINIT_COARSE` term);
/// without a job it has no effect at all (rule 10).
pub const LEARN_EPS: f64 = 6.0;
/// Boost size for the global level only (docs/spec/learning.md §5.4): enough to break a near tie, not to override a confident
/// language model. 0 switches the level off (docs/spec/learning.md §6.2, §13.1): with the word-class
/// term (S2k) every value tried from 0.1 to 0.5 turned at least one correct common sentence wrong, because
/// the class model leaves some of them near ties (`global_eps_table`). Global records are still written.
pub const LEARN_EPS_GLOBAL: f64 = 0.0;
/// docs/spec/learning.md §7.4, the fine key's learning term in the semantic correction's fused score (the key is `^>` plus the next
/// three syllables, or two and `$`): `EPS_SINIT_FINE * (b_i - b_0)` with `b_i = w / (w + 1)` of the sentence-start single character candidate `i` starts with; both signs
/// (a learned anchor is also held against a better-scoring unlearned candidate). 4: the size of the fine key (offline projections over the first candidates only, no colloquial term; a single size 4 had learned the teach-once rows, error report rows 31 and 163 and 代你保管), kept
/// for the key that tells 代你保管 from 帶你保護自己. Shared by the three strengths (learning is
/// not the strength of the semantic correction). Without a rerank job a rule 10 record has no effect.
pub const EPS_SINIT_FINE: f64 = 4.0;
/// The mid key's learning term (`^>` plus the next two syllables), used only when the stretch has no fine-key record: `EPS_SINIT_MID * max(b_i - b_0, 0)`, and only for a
/// candidate the rerank model scores above the anchor (`ll_i > ll_0`), else 0. 4: the size of the fine key, gated by the model because two
/// syllables do not tell 代你保管 from 帶你保護自己.
pub const EPS_SINIT_MID: f64 = 4.0;
/// The coarse key's learning term (`^>` plus the next syllable), used only when the stretch has no mid- or fine-key record: `EPS_SINIT_COARSE * max(b_i - b_0, 0)`,
/// and only for a candidate the rerank model scores above the anchor (`ll_i > ll_0`), else 0. 2: the same projections; the coarse key alone does not
/// tell 再加一 from 在家睡覺 (a confirmation run), so it only lifts where the model already leans the same way, and half the mid size.
pub const EPS_SINIT_COARSE: f64 = 2.0;

/// The longest layer of sentence-start records a stretch hits (docs/spec/learning.md §7.4): the stretch uses that layer only, the three never add up.
/// `Coarse` is also the default (no `b`, no term).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SinitLayer {
    #[default]
    Coarse,
    Mid,
    Fine,
}

/// What the decoder does with a sentence-start single character it finds a record for (rule 10, docs/spec/learning.md §7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sinit {
    /// A job runs and this decode only finds the best path that starts with the learned character (docs/spec/learning.md §7.3): the character's lp is lifted to
    /// the best lp of its reading (never lower than its own) and it is scored by the ordinary path (`prob_tri`), the word carrying the SINIT marker
    /// (`DecodedWord`). The score of a path is still its `Sinit::Off` score plus the marker's gain; the engine unlifts it before use.
    Lift,
    /// Rule 10 records are ignored: the entry is scored as if it had none. Every decode that builds a result is this one (with a job: the pool, the n-gram
    /// scores, the anchor and the display before the rerank, docs/spec/learning.md §7.2; without a job the record has no effect, docs/spec/learning.md §7.6).
    Off,
}

/// What decoding needs to apply learning: the learner, the text just before the segment (only its
/// last two characters matter) and today's day number. The decoded path borrows new words (new-word B) from the
/// learner, so the learner lives as long as the lexicon borrow of the result.
#[derive(Clone, Copy)]
pub struct Learn<'a> {
    pub learner: &'a Learner,
    pub before: &'a str,
    /// The first syllable right of the segment (`None`: the segment ends the composition). A word that
    /// ends the segment is followed by it; under the sentence-start key the reading of the next syllable
    /// is part of the key (sentence-start key).
    pub after: Option<&'a str>,
    pub today: i64,
    /// ε of the global level: `LEARN_EPS_GLOBAL` in production; the integration tests sweep it through
    /// `Engine::set_eps_global` (a feature or cfg(test) cannot reach integration tests, and it is one
    /// float read per hypothesis key).
    pub eps_global: f64,
    /// What a rule 10 record does (SINIT): `Sinit::Off` for every decode that builds a result (with a rerank job or without: the record has no effect
    /// without a job), `Sinit::Lift` for the second decode that finds the learned path.
    pub sinit: Sinit,
}

/// lm.decode generalized to a segment: `start` is the word before the segment (`<s>` for a sentence),
/// `end` the closing term. Best first; `Err(NoPath)` when nothing covers the segment. `scoring` is a `Scoring` (from
/// `Lm::scoring`) or a bare lambda.
pub fn decode_segment<'a>(
    lex: &'a CappedLexicon,
    syls: &[String],
    lm: &Lm,
    scoring: impl Into<Scoring>,
    start: &str,
    end: End<'_>,
    beam: usize,
) -> Result<Vec<Scored<'a>>, Error> {
    decode_segment_learned(lex, syls, lm, scoring, start, end, beam, None, true)
}

/// `decode_segment` with learning (docs/spec/learning.md §6.2). With `learn` `None`, or a learner without a record for a
/// span's reading, the arithmetic is exactly that of the unlearned decoder. New words (docs/spec/learning.md §8.4) are
/// enumerated on their reading whatever the context, after the lexicon's entries, scored `newword_score` of their
/// decayed weight (no S4 boost, no demotion; the model sees them like a pack word it never saw), unless the
/// lexicon already has that word under that reading. `demote` switches the
/// lexicon's demotion table on (a delta is subtracted from the word's term, after learning; lp, the
/// backoff and the entries tried are unchanged) or off (bit-identical to a lexicon without the table).
///
/// Trigram level (a profile whose table is loaded, docs/spec/decoder.md §3.4): the state is the last two words, so paths
/// are recombined on (surface, previous word, last word). `start` is the history (u, v) of the first word: `<s>` is (`<s>`, `<s>`),
/// any other word is (unknown, that word), so the first word is scored by the bigram alone. The closing term uses the table too:
/// `Eos` and `End::Next` are scored from (second last word, last word); a segment of one word has the start word as the second last,
/// except that a one-word segment with an unknown start (`start` is not `<s>`) closes with the bigram (slice A2 (b'): u is unknown there too).
/// A learned-boosted entry skips both the Kneser-Ney substitution and the table (the learned-boost exception of docs/spec/decoder.md §3.3: the table's
/// back-off weight would shrink the boost the same way).
#[allow(clippy::too_many_arguments)]
pub fn decode_segment_learned<'a>(
    lex: &'a CappedLexicon,
    syls: &[String],
    lm: &Lm,
    scoring: impl Into<Scoring>,
    start: &str,
    end: End<'_>,
    beam: usize,
    learn: Option<&Learn<'a>>,
    demote: bool,
) -> Result<Vec<Scored<'a>>, Error> {
    decode_segment_fuzzy(lex, syls, lm, scoring, start, end, beam, learn, demote, 0, crate::fuzzy::DELTA_SOUND, None, None, None)
}

/// The last `RECUR_CHARS` Unicode scalar values of the left context are what the recurrence set is built from (docs/spec/decoder.md §4.6: the long-context set and the chat sets were measured with 64).
pub const RECUR_CHARS: usize = 64;
/// The weight (log10, the n-gram score's scale) of one recurring adjacent pair on a path. The long-context set's two halves chose 2 and 3, and the
/// typo reports are 0/0 at 2 (docs/spec/decoder.md §4.6).
pub const RECUR_BETA: f64 = 2.0;
/// The extra weight (log10, the n-gram score's scale) of one recurring pair on the n-gram score of a semantic correction pool candidate
/// (docs/spec/semantic-rerank.md §3.1.1); with the decoder's `RECUR_BETA` a pair weighs 4 there. The exploration slice recur-rerank (research
/// repository) measured 2 on both long-context development sets.
pub const POOL_RECUR_GAMMA: f64 = 2.0;
/// The pool weight applies only when the left context holds at least this many Unicode scalar values after the `RECUR_CHARS` cut
/// (docs/spec/semantic-rerank.md §3.1.1): at 32 the typo reports were row for row unchanged in the same exploration slice.
pub const POOL_RECUR_MIN_CHARS: usize = 32;

/// The adjacent character pairs of the left context's last `RECUR_CHARS` characters (both characters Han), and how many scalar values that cut
/// held. Private fields, no `Debug`/`Display`, no read access to either: what is observable is the number of pairs (`len`) and the pool weight of one
/// string (`pool_bonus`). `Default` is the empty set of a context of 0 characters.
#[derive(Default)]
pub struct RecurGrams {
    pairs: HashSet<(char, char)>,
    /// The scalar values of the context after the `RECUR_CHARS` cut (0 to `RECUR_CHARS`); `pool_bonus` compares it with `POOL_RECUR_MIN_CHARS`.
    chars: usize,
}

impl RecurGrams {
    /// The pairs of `text`'s last `RECUR_CHARS` characters of which both characters are Han (`learn::is_han`, the test `context_key` uses).
    pub fn from_text(text: &str) -> RecurGrams {
        let cs: Vec<char> = text.chars().rev().take(RECUR_CHARS).collect::<Vec<_>>().into_iter().rev().collect();
        let han = crate::learn::is_han;
        RecurGrams { pairs: cs.windows(2).filter(|w| han(w[0]) && han(w[1])).map(|w| (w[0], w[1])).collect(), chars: cs.len() }
    }
    /// docs/spec/semantic-rerank.md §3.1.1: what a pool candidate whose shown text is `surface` gains on its n-gram score,
    /// `POOL_RECUR_GAMMA` times the positions of `surface` whose adjacent pair is in the set, when the context held at least `POOL_RECUR_MIN_CHARS`
    /// scalar values after the cut; else 0 (an empty set gives 0 too).
    pub fn pool_bonus(&self, surface: &str) -> f64 {
        if self.chars < POOL_RECUR_MIN_CHARS {
            return 0.0;
        }
        POOL_RECUR_GAMMA * self.hits(surface) as f64
    }
    pub fn len(&self) -> usize {
        self.pairs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
    /// Adjacent pairs of `s` in the set.
    fn hits(&self, s: &str) -> usize {
        let mut it = s.chars();
        let Some(mut p) = it.next() else { return 0 };
        it.filter(|&c| {
            let hit = self.pairs.contains(&(p, c));
            p = c;
            hit
        })
        .count()
    }
}

/// docs/spec/semantic-rerank.md §3.1.1: the order of a semantic correction pool after the context recurrence weight. `ng` are the pool's n-gram
/// scores and `bonus` each candidate's `RecurGrams::pool_bonus`, both in the decoder's order; `masked` is `tinylm::manual_mask` of that same order
/// (made with the decoder's first candidate as the base; a missing entry is false). `None` (keep the pool as it is) when there are fewer than two
/// candidates, every bonus is 0, the two lists differ in length, any `ng + bonus` is not finite, or the new first candidate is masked (the weight
/// never puts a candidate that takes out a manual or protected word first). Else the indices into the decoder's order, best first (`ng + bonus`
/// descending, ties in the decoder's order: `f64::total_cmp`, then the index, a total order), and the scores `ng + bonus` in that order. The
/// engine's rerank job and the evaluation CLI both call this one function.
pub fn pool_order(ng: &[f64], bonus: &[f64], masked: &[bool]) -> Option<(Vec<usize>, Vec<f64>)> {
    if ng.len() < 2 || ng.len() != bonus.len() || bonus.iter().all(|&b| b == 0.0) {
        return None;
    }
    let s: Vec<f64> = ng.iter().zip(bonus).map(|(a, b)| a + b).collect();
    if !s.iter().all(|x| x.is_finite()) {
        return None;
    }
    let mut order: Vec<usize> = (0..s.len()).collect();
    order.sort_by(|&a, &b| s[b].total_cmp(&s[a]).then(a.cmp(&b)));
    if masked.get(order[0]) == Some(&true) {
        return None;
    }
    let scores = order.iter().map(|&i| s[i]).collect();
    Some((order, scores))
}

/// One reading a span's words are looked up under (fuzzy input, docs/spec/decoder.md §6.2).
struct Source {
    /// The entry positions of the reading in the lexicon (`None`: the typed reading is no lexicon reading).
    range: Option<std::ops::Range<usize>>,
    /// The colloquial rows of the typed reading (docs/spec/decoder.md §8.7): entries like the typed reading's, read only with the switch on; no new words.
    colloq: bool,
    /// Taken off the score of every word of this source (`fuzzy::DELTA_*`; 0 for the exact reading).
    pen: f64,
    /// The reading's syllables when it is a tolerant one (what learning is looked up under); `None` for the typed one.
    names: Option<Vec<String>>,
    /// The fuzzy-word marker (docs/spec/decoder.md §6.5): a tolerant source of a span with no unknown syllable, i.e. a fuzzy-sound
    /// alternative. An adjacent-key or one-symbol source (a span with an unknown syllable) and the typed reading are not.
    sound: bool,
    /// A tolerant source's words (entry positions), already chosen; unused for the exact one.
    picked: Vec<usize>,
}

impl CappedLexicon {
    /// The readings the words of one span are looked up under: the typed reading, then (a span with an unknown syllable, or the
    /// sound pairs in `fuzzy` on) the tolerant ones: words of a reading with one syllable replaced, not already words of the typed
    /// reading, each word at its best score, the best `PER_KEY` over all of them (the research's `tolerant_entries`).
    ///
    /// Then the sandhi source (docs/spec/decoder.md §6.6) when `tone3` holds the span's slice of the position table with a replacement in it: the words of the
    /// span's sandhi readings (`Lexicon::tone3_pick`), at most `PER_KEY` per reading and `PER_KEY` over all of them, counted apart from the fuzzy ones, each
    /// `delta` lower once. They are no fuzzy words (`sound` false).
    fn sources(&self, ids: &[u32], span: &[String], fuzzy: u32, delta_sound: f64, tone3: Option<(&[crate::tone3::Pos], f64)>) -> Vec<Source> {
        let base = &*self.base;
        let exact = base.find(ids);
        let mut out = vec![Source { range: exact.map(|r| base.range(r)), colloq: false, pen: 0.0, names: None, sound: false, picked: Vec::new() }];
        let entry = |p: usize| (self.word_of(self.cent(p)), self.cent(p).score);
        let mut put = |readings: Vec<(usize, Vec<u32>)>, words: Vec<(&str, f64, usize, usize)>, pen: f64, sound: bool| {
            for (a, (r, k)) in readings.iter().enumerate() {
                let picked: Vec<usize> = words.iter().filter(|w| w.3 == a).map(|w| w.2).collect();
                if !picked.is_empty() {
                    let names = k.iter().map(|&i| base.syl_names()[i as usize].clone()).collect();
                    out.push(Source { range: Some(base.range(*r)), colloq: false, pen, names: Some(names), sound, picked });
                }
            }
        };
        if fuzzy & crate::fuzzy::FUZZY_SOUND != 0 || ids.contains(&u32::MAX) {
            let unknown = ids.contains(&u32::MAX);
            // docs/spec/decoder.md §6.3: bit 5 alone reads an unknown syllable through the one-symbol table only (its own penalty, and
            // the larger cap for one syllable alone); without bit 5 only through the adjacent table (every flags value before bit 5); both bits: the
            // adjacent table first, then (below) the one-symbol readings it does not hold.
            let one_only = fuzzy & crate::fuzzy::FUZZY_ONE_SYM != 0 && fuzzy & crate::fuzzy::FUZZY_ADJACENT == 0;
            let pen = match (unknown, one_only) {
                (false, _) => delta_sound,
                (true, false) => crate::fuzzy::DELTA_ADJACENT,
                (true, true) => crate::fuzzy::DELTA_ONE_SYM,
            };
            let one_total = if ids.len() == 1 { crate::fuzzy::ONE_SYM_SINGLE_TOTAL } else { PER_KEY };
            let t3_span = tone3.map_or(&[][..], |t| t.0);
            // The words and the readings are chosen by the one function the candidate window uses too (`Lexicon::tolerant_pick`), here with the
            // capped scores and the cap per key.
            // An unaccepted syllable of the sandhi table has no adjacent reading (docs/spec/decoder.md §6.6): it is read through the sandhi source only.
            let (readings, words) = base.tolerant_pick(ids, span, fuzzy, t3_span, PER_KEY, if one_only && unknown { one_total } else { PER_KEY }, entry);
            let taken: HashSet<&str> = words.iter().map(|w| w.0).collect();
            put(readings, words, pen, !unknown);
            let (readings, words) = base.tolerant_pick_extra(ids, span, fuzzy, t3_span, PER_KEY, one_total, entry, &taken);
            put(readings, words, crate::fuzzy::DELTA_ONE_SYM, false);
        }
        if let Some((t3, delta)) = tone3 {
            let (readings, words) = base.tone3_pick(ids, t3, PER_KEY, PER_KEY, entry);
            let taken: HashSet<&str> = words.iter().map(|w| w.0).collect();
            put(readings, words, delta, false);
            // K: the one-syllable words of a neutral syllable's alternatives, those not read under Xˇ above; then the neutral source for the longer
            // spans. Both take `DELTA_NEUTRAL` once, and neither is a fuzzy word.
            let neutral = crate::tone3::neutral_delta();
            let (readings, words) = base.single_pick(ids, t3, PER_KEY, PER_KEY, entry, &taken);
            put(readings, words, neutral, false);
            let (readings, words) = base.neutral_pick(ids, t3, PER_KEY, PER_KEY, entry);
            put(readings, words, neutral, false);
            // The colloquial rows of the typed reading: with the switch on they are entries of it (their penalty is in the row's score).
            if let Some(range) = base.colloq_range(span) {
                out.push(Source { range: Some(range), colloq: true, pen: 0.0, names: None, sound: false, picked: Vec::new() });
            }
        }
        out
    }
}

/// `decode_segment_learned` with fuzzy input (docs/spec/decoder.md §6.2). `fuzzy` holds the sound-pair bits 0-3: a
/// word may also be read through one syllable replaced by its fuzzy-sound alternative, scored `delta_sound` lower (the engine and the app
/// always pass `fuzzy::DELTA_SOUND`; another value is for the evaluation CLI, docs/spec/decoder.md §6.1). A syllable the lexicon does not have is
/// read through its adjacent-key alternatives (`fuzzy::DELTA_ADJACENT` lower), whatever bits 0-4 say: the switch only decides
/// whether such a syllable is accepted when typed. Bit 5 (docs/spec/decoder.md §6) changes which table: with it alone the one-symbol
/// alternatives (`fuzzy::DELTA_ONE_SYM` lower, up to `fuzzy::ONE_SYM_SINGLE_TOTAL` words for a syllable alone), with it and bit 4 the adjacent ones first
/// and the one-symbol ones they do not hold after them. Without bit 5 the one-symbol table is never read. With `fuzzy` 0 and only known syllables the
/// arithmetic is exactly that of `decode_segment_learned` before this existed.
#[allow(clippy::too_many_arguments)]
pub fn decode_segment_fuzzy<'a>(
    lex: &'a CappedLexicon,
    syls: &[String],
    lm: &Lm,
    scoring: impl Into<Scoring>,
    start: &str,
    end: End<'_>,
    beam: usize,
    learn: Option<&Learn<'a>>,
    demote: bool,
    fuzzy: u32,
    delta_sound: f64,
    recur: Option<&RecurGrams>,
    tone3: Option<(&[crate::tone3::Pos], f64)>,
    mixed: Option<MixedEdges<'_, 'a>>,
) -> Result<Vec<Scored<'a>>, Error> {
    let recur = recur.filter(|r| !r.is_empty());
    let boost = lex.boost_now();
    let base = &*lex.base;
    // New words are 2..=NEWWORD_MAX syllables and their reading may be no lexicon reading at all.
    let fresh_on = learn.filter(|ln| ln.learner.has_new_words());
    let max_l = if fresh_on.is_some() { base.max_len.max(NEWWORD_MAX) } else { base.max_len };
    let cfg: Scoring = scoring.into();
    let lam = cfg.lam;
    let tri_on = lm.tri_table(cfg).is_some();
    let mut memo = TriMemo::default();
    let n = syls.len();
    let ids = base.ids(syls);
    let reading = lex.reading.as_ref().filter(|_| lex.reading_active.load(std::sync::atomic::Ordering::Relaxed));
    let start_id = lex.model_id(lm, start);
    let start_prev = if start == "<s>" { start_id } else { None };
    let before_tail: String = {
        let t: Vec<char> = learn.map_or("", |l| l.before).chars().rev().take(crate::learn::MAX_CONTEXT).collect();
        t.into_iter().rev().collect()
    };
    let mut hyps: Vec<Vec<Hyp<'a>>> = (0..=n).map(|_| Vec::new()).collect();
    hyps[0].push(Hyp {
        score: 0.0,
        surface: String::new(),
        words: Vec::new(),
        prev: start_prev,
        last: start_id,
        ctx: lm.ctx_of(start_id),
        tri: lm.tri_of(cfg, start_prev, start_id, &mut memo),
    });
    for i in 1..=n {
        let mut cand: Vec<Hyp<'a>> = Vec::new();
        // One path per (surface, last word): the next word's score depends on the last word, so a path that
        // ends in a different word must not be merged away (docs/spec/decoder.md §4.1). With the trigram level it depends on the last
        // two, so the previous word is part of the key too (empty without the table: the key is the old one).
        let mut idx: HashMap<(String, &str, &str), usize> = HashMap::new();
        for l in 1..=max_l.min(i) {
            if hyps[i - l].is_empty() {
                continue;
            }
            let t3 = tone3.and_then(|(t, d)| Some((t.get(i - l..i)?, d)));
            let sources = {
                crate::ph!(SOURCES);
                lex.sources(&ids[i - l..i], &syls[i - l..i], fuzzy, delta_sound, t3)
            };
            for src in sources {
                let found = src.range.clone();
                // A tolerant source is learned under its lexicon reading (docs/spec/decoder.md §6.2): a pick of its word was recorded there.
                let span = src.names.as_deref().unwrap_or(&syls[i - l..i]);
                // New words of this span the lexicon lacks under it (docs/spec/learning.md §8.4), tried after the lexicon's entries.
                let fresh: Vec<(&'a str, f64)> = match fresh_on {
                    Some(ln) if src.names.is_none() && !src.colloq && (NEWWORD_MIN..=NEWWORD_MAX).contains(&l) => ln
                        .learner
                        .new_words(span, ln.today)
                        .into_iter()
                        .filter(|(w, _)| found.is_none() || !base.has(span, w))
                        .map(|(w, wt)| (w, newword_score(wt)))
                        .collect(),
                    _ => Vec::new(),
                };
                if found.is_none() && fresh.is_empty() {
                    continue;
                }
                let learned = learn.filter(|ln| found.is_some() && ln.learner.has_reading(span));
                let range = found.clone().unwrap_or(0..0);
                let best = if range.is_empty() { 0.0 } else { lex.cent(range.start).score };
                let dl = if demote { lex.deltas_in(&range) } else { &[] };
                // Entries to try: the top PER_KEY, plus learned words ranked below it (`extra`: only
                // usable on a path whose context has a learned record for them). A tolerant source has its chosen words and no
                // extras (ponytail: a learned word ranked below its top PER_KEY is not reached through a tolerant reading).
                let mut entries: Vec<(usize, bool)> = match src.names {
                    None => range.clone().take(PER_KEY).map(|p| (p, false)).collect(),
                    Some(_) => src.picked.iter().map(|&p| (p, false)).collect(),
                };
                if let (Some(ln), None) = (learned, &src.names) {
                    let words = ln.learner.words_of(span);
                    let mut seen: HashSet<&str> = entries.iter().map(|&(p, _)| lex.word_of(lex.cent(p))).collect();
                    for p in range.clone().skip(PER_KEY) {
                        let w = lex.word_of(lex.cent(p));
                        if words.binary_search(&w).is_ok() && seen.insert(w) {
                            entries.push((p, true));
                        }
                    }
                }
                // Each hypothesis's learned hits depend only on its context key, not on the entry: look
                // them up once per hypothesis (shared by key) before trying the entries.
                let hits_of: Vec<usize>;
                // The flag: the key is a sentence-start key (`^>` plus the next syllable), where only rule 10 records of a single character exist.
                // The last: the records of the mid key (`^>` plus the next two syllables of the segment) and of the fine key (the next three, or two and `$`
                // when the segment ends the composition; docs/spec/learning.md §7.1) for a one-syllable span at sentence start; empty otherwise. Which layer a stretch uses
                // is the engine's job (`sinit_chars`); here either one is a rule 10 hit.
                let mut hits: Vec<(Level, Vec<(&str, f64)>, bool, Vec<(&str, f64)>)> = Vec::new();
                if let Some(ln) = learned {
                    let mut by_ctx: HashMap<String, usize> = HashMap::new();
                    // Sentence-start key: at sentence start the key also holds the syllable after the word.
                    let next = syls.get(i).map(String::as_str).or(ln.after);
                    hits_of = hyps[i - l]
                        .iter()
                        .map(|h| {
                            let key = record_key(context_key(&format!("{before_tail}{}", h.surface)), next);
                            *by_ctx.entry(key).or_insert_with_key(|k| {
                                let (lv, ws) = ln.learner.lookup(k, span, ln.today);
                                let sentence_start = k.starts_with(NEXT_PREFIX);
                                let (s1, s2) = (syls.get(i).map(String::as_str), syls.get(i + 1).map(String::as_str));
                                // The third syllable is the segment's, or the one right of it when the segment ends there (`None`: the composition ends).
                                let s3 = if i + 2 < syls.len() { syls.get(i + 2).map(String::as_str) } else { ln.after };
                                let fine: Vec<_> = [mid_key(s1, s2), fine_key(s1, s2, s3)]
                                    .into_iter()
                                    .flatten()
                                    .filter(|_| sentence_start && l == 1)
                                    .map(|fk| ln.learner.lookup(&fk, span, ln.today))
                                    .filter(|(lv, _)| *lv == Level::Exact)
                                    .flat_map(|(_, ws)| ws)
                                    .collect();
                                hits.push((lv, ws, sentence_start, fine));
                                hits.len() - 1
                            })
                        })
                        .collect();
                } else {
                    hits_of = Vec::new();
                }
                // Lexicon entries (`Some(position)`), then the new words (`None`: no learned boost, no demotion).
                let items = entries.into_iter().map(|(p, extra)| (Some(p), extra, lex.word_of(lex.cent(p)), lex.cent(p).score));
                for (p, extra, word, lp0) in items.chain(fresh.iter().map(|&(w, lp)| (None, false, w, lp))) {
                    let (wid, pb0) = (lex.model_id(lm, word), pow10(lp0));
                    // Context recurrence (docs/spec/decoder.md §4.6): the pairs inside the word, once per word.
                    let (in_word, first) = recur.map_or((0, None), |r| (r.hits(word), word.chars().next()));
                    // The tolerance penalty rides in the delta (subtracted from the word's term, kept in the path), so that
                    // `Engine::total_score` and the rerank job see the score the decoder used.
                    let delta = p.and_then(|p| dl.iter().find(|&&(q, _)| q == p)).map_or(0.0, |x| x.1) + src.pen;
                    // The word boost (docs/spec/decoder.md §4.8) rides in the delta as a negative part too, once per use of the entry: the entry is the one
                    // under its lexicon reading (`p`, the typed reading's or a tolerant source's), so a path that reaches a table row through a fuzzy,
                    // adjacent-key or sandhi reading gains it as well. A new word (`p` is `None`) and a colloquial row (another position) never do.
                    let delta = match (boost, p) {
                        (Some((pos, v)), Some(p)) if pos.binary_search(&p).is_ok() => delta - v,
                        _ => delta,
                    };
                    // A single-character word of a lexicon entry adds its reading term to the path score, so the beam prunes on it (docs/spec/decoder.md §5).
                    // The reading is the one the entry is under (`span`: the typed syllable, or a tolerant source's lexicon reading). A word learning
                    // lifted (`was_boosted`) does not take it: the term costs up to LAMBDA * CAP = 8, the lift gives at most 6, and a reading the user taught must stand.
                    let rd_term = match (reading, p, l) {
                        (Some(rd), Some(_), 1) => rd.term(base, &span[0], word),
                        _ => 0.0,
                    };
                    for (hi, h) in hyps[i - l].iter().enumerate() {
                        let (mut lp, mut pb, mut was_boosted, mut sinit_mark) = (lp0, pb0, false, None);
                        if let Some(ln) = learned.filter(|_| p.is_some()) {
                            let (lv, ws, sentence_start, fine) = &hits[hits_of[hi]];
                            // Rule 10 (SINIT): a single character under a sentence-start key, the coarse or the fine one.
                            let rule10 = *sentence_start && is_single(word);
                            let r10_hit = rule10 && (ws.iter().any(|(w, _)| *w == word) || fine.iter().any(|(w, _)| *w == word));
                            let eps = if *lv == Level::Global { ln.eps_global } else { LEARN_EPS };
                            // eps 0 switches the level off, for `extra` entries too: `best + 0` would
                            // still lift a word to a tie with the top.
                            match ws.iter().find(|(w, _)| *w == word) {
                                // A rule 10 record is not looked at at all when `Sinit::Off`: the entry is scored as if it had no record.
                                _ if r10_hit && ln.sinit == Sinit::Off => {
                                    if extra {
                                        continue;
                                    }
                                }
                                // A job runs: only the way into the pool (docs/spec/learning.md §7.2), the preference is the job's.
                                _ if r10_hit && ln.sinit == Sinit::Lift => {
                                    if best > lp {
                                        lp = best;
                                        pb = pow10(lp);
                                    }
                                    sinit_mark = Some((lp0, 0.0));
                                }
                                Some(&(_, w)) if eps > 0.0 => {
                                    let boosted = best + eps * (w / (w + 1.0));
                                    if boosted > lp {
                                        lp = boosted;
                                        pb = pow10(lp);
                                        was_boosted = true;
                                    }
                                }
                                _ if extra => continue,
                                _ => {}
                            }
                        }
                        // docs/spec/decoder.md §3.3 (the learned-boost exception): a boosted entry skips the Kneser-Ney substitution (its boosted pb would be replaced
                        // by N'/sum(N') and the boost would shrink to the (1 - lam) * lp part); every other entry is scored as before.
                        let prob = if was_boosted { lm.prob_learned(h.ctx, wid, pb) } else { lm.prob_tri(cfg, h.tri, h.ctx, wid, pb) };
                        let term = word_term(lam, prob, lp);
                        // A lifted word: what the lift added to its term, against the same word unlifted (lp0 and the probability from its pb), the
                        // only thing that separates the path's score from its `Sinit::Off` score.
                        if let Some(m) = sinit_mark.as_mut() {
                            if lp > lp0 {
                                m.1 = term - word_term(lam, lm.prob_tri(cfg, h.tri, h.ctx, wid, pb0), lp0);
                            }
                        }
                        // The reading term (R1) rides on every path of every `Sinit` mode, a lifted word included (`was_boosted` is set only by a learned boost):
                        // it is the same in the lifted and the unlifted score, so the marker's gain above is the whole difference.
                        // The recurrence gain rides in the delta as a negative part, like the tolerance penalty above (`Engine::total_score` and the rerank
                        // job read the delta), so the path score, `total_score` and the pool's n-gram scores all hold it. Pairs inside the word and
                        // across the boundary with the hypothesis's text (none for the first word of the segment).
                        let delta = match (recur, first, h.surface.chars().next_back()) {
                            (Some(r), Some(f), Some(l)) => delta - RECUR_BETA * (in_word + usize::from(r.pairs.contains(&(l, f)))) as f64,
                            (Some(_), ..) => delta - RECUR_BETA * in_word as f64,
                            _ => delta,
                        };
                        let sc = h.score + (term - delta) + if was_boosted { 0.0 } else { rd_term };
                        let before = if tri_on { h.words.last().map_or(start, |w| w.0) } else { "" };
                        let key = (format!("{}{word}", h.surface), before, word);
                        match idx.get(&key).copied() {
                            Some(q) if !(sc > cand[q].score) => {}
                            found => {
                                let mut words = h.words.clone();
                                words.push((word, lp, delta, l, src.sound, sinit_mark, false));
                                // The surface is cloned only for a new slot (the index keeps one copy); a replacement moves it.
                                let surface = match found {
                                    Some(_) => key.0,
                                    None => {
                                        let s = key.0.clone();
                                        idx.insert(key, cand.len());
                                        s
                                    }
                                };
                                let nh = Hyp { score: sc, surface, words, prev: h.last, last: wid, ctx: lm.ctx_of(None), tri: None };
                                match found {
                                    Some(q) => cand[q] = nh,
                                    None => cand.push(nh),
                                }
                            }
                        }
                    }
                }
            }
        }
        // docs/spec/decoder.md §4.7: the edge of a mixed word whose Han part covers the first `i` syllables. It leaves the start state and scores the best
        // ordinary path over those syllables (no path that took a shorter edge) plus the bonus; nothing else is added to it. The next word sees the Han part
        // as the last word (unknown to the model unless it is one model word) and the start word before it. It has the merge key of the same word reached
        // the ordinary way and, scoring higher, takes its place.
        for &(_, han) in mixed.iter().flat_map(|m| m.0).filter(|e| e.0 == i) {
            let Some(s) = cand.iter().filter(|h| !h.words[0].6).map(|h| h.score).max_by(f64::total_cmp) else { continue };
            let sc = s + mixed.map_or(0.0, |m| m.1);
            let nh = Hyp { score: sc, surface: han.to_string(), words: vec![(han, sc, 0.0, i, false, None, true)], prev: start_id, last: lex.model_id(lm, han), ctx: lm.ctx_of(None), tri: None };
            match idx.get(&(han.to_string(), if tri_on { start } else { "" }, han)).copied() {
                Some(q) => cand[q] = nh,
                None => cand.push(nh),
            }
        }
        cand.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        cand.truncate(beam);
        for h in &mut cand {
            h.ctx = lm.ctx_of(h.last);
            h.tri = lm.tri_of(cfg, h.prev, h.last, &mut memo);
        }
        hyps[i] = cand;
    }
    let last = std::mem::take(&mut hyps[n]);
    let closing = match end {
        End::Eos => None,
        End::Next { word, lp, delta } => Some((lex.model_id(lm, word), pow10(lp), lp, delta)),
    };
    let mut out: Vec<(f64, Vec<DecodedWord<'a>>, String)> = last
        .into_iter()
        .map(|h| {
            // (b') a one-word segment from an unknown start closes without the table.
            let tri = if start != "<s>" && h.words.len() == 1 { None } else { h.tri };
            let term = match closing {
                None => lam * lm.prob_tri(cfg, tri, h.ctx, Some(1), lm.p_eos).log10(),
                Some((wid, pb, lp, delta)) => word_term(lam, lm.prob_tri(cfg, tri, h.ctx, wid, pb), lp) - delta,
            };
            (h.score + term, h.words, h.surface)
        })
        .collect();
    if out.is_empty() {
        return Err(Error::NoPath { len: n });
    }
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    // The n-best has distinct surfaces: keep each surface's best path (docs/spec/decoder.md §4.4).
    let mut seen: HashSet<String> = HashSet::new();
    Ok(out.into_iter().filter_map(|(sc, ws, s)| seen.insert(s).then_some((sc, ws))).collect())
}

/// docs/spec/decoder.md §4.3: the word that conditions the first word of a composition with no fixed word on its left.
/// `left` is the stored context (`context_key` result, at most 2 Han characters, "" for none). Tries
/// the whole of `left`, then its last character; the first one with bigram history in the model wins.
/// None: `<s>`. A word without history still has a class (S2k), so it could condition through the class
/// term; it is not used, because S2k phase one was measured with this rule (a change is a new experiment).
pub fn history<'a>(left: &'a str, lm: &Lm) -> &'a str {
    let last = left.char_indices().next_back().map_or(0, |(i, _)| i);
    [left, &left[last..]]
        .into_iter()
        .find(|w| !w.is_empty() && lm.ctx_of(lm.word_id(w)).idx.is_some())
        .unwrap_or("<s>")
}

/// lm.decode: whole sentence, beam `beam` (the reference uses `BEAM_S1`).
pub fn decode(
    lex: &CappedLexicon,
    syls: &[String],
    lm: &Lm,
    profile: Profile,
    beam: usize,
) -> Result<Vec<(f64, Vec<String>)>, Error> {
    decode_from(lex, syls, lm, profile, beam, "<s>", true)
}

/// `decode` with the first word conditioned on `start` (lm.py `decode(..., start=)`) and the demotion
/// table on or off (`demote`).
pub fn decode_from(
    lex: &CappedLexicon,
    syls: &[String],
    lm: &Lm,
    profile: Profile,
    beam: usize,
    start: &str,
    demote: bool,
) -> Result<Vec<(f64, Vec<String>)>, Error> {
    Ok(decode_from_fuzzy_scored(lex, syls, lm, profile, beam, start, demote, 0, crate::fuzzy::DELTA_SOUND, None, None)?
        .into_iter()
        .map(|(s, ws)| (s, ws.into_iter().map(|(w, ..)| w.to_string()).collect()))
        .collect())
}

/// `decode_from` with the fuzzy flags of `decode_segment_fuzzy` (the evaluation CLI's `--fuzzy`) and its fuzzy-sound penalty `delta_sound`
/// (the CLI's evaluation-only `--fuzzy-delta-sound`; `fuzzy::DELTA_SOUND` by default), and the paths as the decoder has them, fuzzy-word
/// markers included (what `rerank_pool` reads). `tone3`: the position table of `syls` (`tone3::positions`) and the sandhi penalty (`tone3::DELTA_TONE3`
/// unless the CLI's evaluation-only option changes it), `None` for the switch off (docs/spec/decoder.md §6.6).
#[allow(clippy::too_many_arguments)]
pub fn decode_from_fuzzy_scored<'a>(
    lex: &'a CappedLexicon,
    syls: &[String],
    lm: &Lm,
    profile: Profile,
    beam: usize,
    start: &str,
    demote: bool,
    fuzzy: u32,
    delta_sound: f64,
    recur: Option<&RecurGrams>,
    tone3: Option<(&[crate::tone3::Pos], f64)>,
) -> Result<Vec<Scored<'a>>, Error> {
    decode_segment_fuzzy(lex, syls, lm, lm.scoring(profile), start, End::Eos, beam, None, demote, fuzzy, delta_sound, recur, tone3, None)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::test_tri as tri_bytes;
    use super::*;
    use crate::Lexicon;

    /// Vocab `<s> </s> a b`; contexts `<s>` (total 5: a 3, b 2) and `a` (total 4: `</s>` 2).
    fn tiny() -> Vec<u8> {
        let mut b = b"SJLM0001".to_vec();
        b.extend(4u32.to_le_bytes());
        b.extend(10u64.to_le_bytes());
        b.extend(4u64.to_le_bytes());
        b.extend(0.75f64.to_le_bytes());
        for w in ["<s>", "</s>", "a", "b"] {
            b.extend((w.len() as u16).to_le_bytes());
            b.extend(w.as_bytes());
        }
        for u in [0u64, 0, 6, 4] {
            b.extend(u.to_le_bytes());
        }
        b.extend(2u32.to_le_bytes());
        for c in [0u32, 2] {
            b.extend(c.to_le_bytes());
        }
        for t in [5u64, 4] {
            b.extend(t.to_le_bytes());
        }
        for o in [0u32, 2, 3] {
            b.extend(o.to_le_bytes());
        }
        b.extend(3u32.to_le_bytes());
        for n in [2u32, 3, 1] {
            b.extend(n.to_le_bytes());
        }
        for c in [3u32, 2, 2] {
            b.extend(c.to_le_bytes());
        }
        b
    }

    /// Python `f"{x:g}"` (the summary line's beta).
    #[test]
    fn fmt_g_matches_python() {
        for (x, want) in [(1.0, "1"), (0.5, "0.5"), (0.0, "0"), (0.25, "0.25"), (0.75, "0.75"), (0.123456789, "0.123457"), (0.0001, "0.0001"), (0.00001234, "1.234e-05"), (1e-5, "1e-05"), (0.999999999, "1")] {
            assert_eq!(fmt_g(x), want, "{x}");
        }
    }

    #[test]
    fn scores_follow_the_formulas() {
        let lm = Lm::parse(&tiny()).unwrap();
        let back = 1.0 - ((3.0 - 0.75) + (2.0 - 0.75)) / 5.0;
        // seen bigram, unseen next word, context without entries, unknown word
        assert_eq!(lm.prob("<s>", "a", 0.1), (3.0 - 0.75) / 5.0 + back * 0.1);
        assert_eq!(lm.prob("a", "b", 0.1), (1.0 - (2.0 - 0.75) / 4.0) * 0.1);
        assert_eq!(lm.prob("b", "a", 0.1), 0.1);
        assert_eq!(lm.prob("zzz", "qqq", 0.1), 0.1);
        let p_eos: f64 = 4.0 / 10.0;
        assert_eq!(lm.eos(0.5, "a"), 0.5 * ((2.0 - 0.75) / 4.0 + (1.0 - (2.0 - 0.75) / 4.0) * p_eos).log10());
        assert_eq!(lm.eos(0.5, "b"), 0.5 * p_eos.log10());
        assert_eq!((lm.count("a"), lm.count("<s>"), lm.count("zzz"), lm.total()), (6, 0, 0, 10));
    }

    /// Classes of the tiny model (K 2, so 5 classes; `<s>` is 3 and `</s>` is 4): a 0, b 1. Emission a 0.6, b 0.4.
    const MU: f64 = 0.75;
    fn pc() -> Vec<f64> {
        (0..25).map(|i| 0.01 * (i + 1) as f64).collect()
    }
    fn tiny_classes(model: &[u8]) -> Vec<u8> {
        test_classes(model, 2, MU, &[3, 4, 0, 1], &[1.0, 1.0, 0.6, 0.4], &pc())
    }
    fn classed() -> Lm {
        Lm::parse_with_classes(&tiny(), &tiny_classes(&tiny())).unwrap()
    }
    /// The class term as the spec writes it, with the operation order of lm.py.
    fn class_p(back: f64, pb: f64, cv: usize, cw: usize, emit: f64) -> f64 {
        back * ((1.0 - MU) * pb + MU * pc()[cv * 5 + cw] * emit)
    }

    /// S2k 4.2 on the tiny model: kept bigrams are untouched; every other pair (also `b`, which has no
    /// context entry) gets the class term, `back` being 1 there; a word without a class or without an id keeps `back * pb`.
    #[test]
    fn class_term_applies_to_unkept_pairs_only() {
        let lm = classed();
        let back_a = 1.0 - (2.0 - 0.75) / 4.0;
        assert_eq!(lm.prob("<s>", "a", 0.1), (3.0 - 0.75) / 5.0 + (1.0 - (3.0 - 0.75 + 2.0 - 0.75) / 5.0) * 0.1, "kept bigram unchanged");
        assert_eq!(lm.prob("a", "b", 0.1), class_p(back_a, 0.1, 0, 1, 0.4), "context without this entry: back * class mix");
        assert_eq!(lm.prob("b", "a", 0.1), class_p(1.0, 0.1, 1, 0, 0.6), "context without entries: back is 1");
        assert_ne!(lm.prob("b", "a", 0.1), 0.1);
        assert_eq!(lm.prob("zzz", "a", 0.1), 0.1, "unknown previous word");
        assert_eq!(lm.prob("b", "qqq", 0.1), 0.1, "unknown word");
        let p_eos: f64 = 4.0 / 10.0;
        assert_eq!(lm.eos(0.5, "a"), 0.5 * ((2.0 - 0.75) / 4.0 + back_a * p_eos).log10(), "kept </s> unchanged");
        assert_eq!(lm.eos(0.5, "b"), 0.5 * class_p(1.0, p_eos, 1, 4, 1.0).log10(), "eos goes through the class term");
        assert_eq!(lm.word(0.5, "b", "a", -1.0), 0.5 * class_p(1.0, 10f64.powf(-1.0), 1, 0, 0.6).log10() + 0.5 * -1.0);
        let c = lm.context_of("b");
        assert_eq!(lm.word_by_id(0.5, c, lm.word_id("a"), -1.0), lm.word(0.5, "b", "a", -1.0), "word_by_id is the same function");
        // A model without classes is the old arithmetic (--no-classes).
        let plain = Lm::parse(&tiny()).unwrap();
        assert_eq!(plain.prob("b", "a", 0.1), 0.1);
    }

    /// The decoder's word terms and both closing terms (sentence end, a fixed next word) use the class term.
    #[test]
    fn decoder_goes_through_the_class_term() {
        let lm = classed();
        let lex = Arc::new(Lexicon::parse(TINY_LEX).unwrap());
        let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
        let syls = ["ㄅ".to_string()];
        let run = |end| decode_segment_learned(&capped, &syls, &lm, 0.5, "<s>", end, 64, None, true).unwrap();
        let score = |v: &[Scored], w: &str| v.iter().find(|(_, ws)| ws[0].0 == w).unwrap().0;
        let eos = run(End::Eos);
        assert_eq!(score(&eos, "b"), lm.word(0.5, "<s>", "b", -2.0) + lm.eos(0.5, "b"));
        assert_eq!(score(&eos, "a"), lm.word(0.5, "<s>", "a", -1.0) + lm.eos(0.5, "a"));
        let next = run(End::Next { word: "a", lp: -1.0, delta: 0.0 });
        assert_eq!(score(&next, "b"), lm.word(0.5, "<s>", "b", -2.0) + lm.word(0.5, "b", "a", -1.0));
        // Starting from `b` (no context entry): the first word itself is class-scored.
        let from_b = decode_segment_learned(&capped, &syls, &lm, 0.5, "b", End::Eos, 64, None, true).unwrap();
        assert_eq!(score(&from_b, "a"), lm.word(0.5, "b", "a", -1.0) + lm.eos(0.5, "a"));
    }

    /// `with_reading` adds LAMBDA * max(t, -CAP) to the score of a single-character word's path, so a rare reading can lose the first place; the sandhi
    /// reading of 一 costs nothing; a lexicon without it, or with `set_reading_active(false)`, is the decoder as it was.
    #[test]
    fn reading_decode_adds_the_term_to_the_path_score() {
        use crate::reading::{CAP, LAMBDA};
        let lm = Lm::parse(&tiny()).unwrap();
        // a: best reading x, rare reading y (t -1.1); b has only y; 乙 reads ㄧˊ rarely (t -5.5, clipped to -CAP); 一 reads ㄧˊ as a sandhi reading.
        let text = "x a -0.1\ny a -1.2\ny b -1.5\nㄧ 一 -0.1\nㄧˊ 一 -3.0\nㄧ 乙 -0.5\nㄧˊ 乙 -6.0\n";
        let capped = || {
            let (lex, rd) = crate::reading::test_support::built(text, None, "");
            (CappedLexicon::new(Arc::new(lex), "", &lm, Some(&Demote::parse("").unwrap())).unwrap(), rd)
        };
        let (off, on) = (capped().0, { let (c, rd) = capped(); c.with_reading(rd) });
        let run = |c: &CappedLexicon, s: &str| -> Vec<(f64, String)> {
            decode_segment_learned(c, &[s.to_string()], &lm, 0.5, "<s>", End::Eos, 64, None, true).unwrap().into_iter().map(|(sc, ws)| (sc, ws[0].0.to_string())).collect()
        };
        let score = |v: &[(f64, String)], w: &str| v.iter().find(|(_, x)| x == w).unwrap().0;
        let (o, n) = (run(&off, "y"), run(&on, "y"));
        assert_eq!(o[0].1, "a", "premise: without the term the common reading's word wins");
        assert_eq!(n[0].1, "b", "the rare reading of a loses the first place");
        assert!((score(&n, "a") - (score(&o, "a") + LAMBDA * -1.1)).abs() < 1e-9);
        assert!((score(&n, "b") - score(&o, "b")).abs() < 1e-12, "b's only reading: its own best, 0");
        let (o, n) = (run(&off, "ㄧˊ"), run(&on, "ㄧˊ"));
        assert!((score(&n, "一") - score(&o, "一")).abs() < 1e-12, "the sandhi reading is free");
        assert!((score(&n, "乙") - (score(&o, "乙") - LAMBDA * CAP)).abs() < 1e-9, "clipped at -CAP");
        // the switch alone changes nothing about a reading with no single-character word, or a word the lexicon has one reading of
        assert_eq!(run(&off, "x").iter().map(|r| r.0.to_bits()).collect::<Vec<_>>(), run(&on, "x").iter().map(|r| r.0.to_bits()).collect::<Vec<_>>());
        // the evaluation switch: off, every score is bit for bit the decoder without a table; on again, the term is back
        on.set_reading_active(false);
        let bits = |c: &CappedLexicon| run(c, "y").iter().map(|r| (r.0.to_bits(), r.1.clone())).collect::<Vec<_>>();
        assert_eq!(bits(&on), bits(&off));
        on.set_reading_active(true);
        assert_ne!(bits(&on), bits(&off));
    }

    /// `RecurGrams::from_text` keeps only pairs of two Han characters out of the last `RECUR_CHARS` scalar values.
    #[test]
    fn recur_grams_hold_the_han_pairs_of_the_last_64_chars() {
        let n = |t: &str| RecurGrams::from_text(t).len();
        assert!(RecurGrams::from_text("").is_empty());
        assert!(RecurGrams::from_text("甲").is_empty());
        assert_eq!(n("甲乙"), 1);
        // ASCII, digits, punctuation and an emoji break the pairs; a 4-byte Han character (U+20000) is one character.
        assert_eq!(n("甲a乙丙1丁，戊😀己\u{20000}庚"), 3, "乙丙, 己𠀀 and 𠀀庚");
        // Only the last 64 characters are read: 64 distinct Han characters give at most 63 pairs, a first one outside them is not a pair.
        let han: String = (0..70).map(|i| char::from_u32(0x4E00 + i).unwrap()).collect();
        assert_eq!(n(&han), 63);
        let g = RecurGrams::from_text(&han);
        assert!(!g.pairs.contains(&('\u{4E00}', '\u{4E01}')) && g.pairs.contains(&('\u{4E06}', '\u{4E07}')));
    }

    /// docs/spec/semantic-rerank.md §3.1.1: the pool weight is `POOL_RECUR_GAMMA` per recurring position of the string, only for a context of at least
    /// `POOL_RECUR_MIN_CHARS` scalar values after the `RECUR_CHARS` cut (counted in scalar values: an emoji of five is five); an empty set gives 0.
    #[test]
    fn pool_bonus_needs_32_scalar_values_and_counts_positions() {
        let ctx = |n: usize| RecurGrams::from_text(&format!("{}甲乙", "a".repeat(n - 2)));
        assert_eq!((POOL_RECUR_GAMMA, POOL_RECUR_MIN_CHARS), (2.0, 32));
        assert_eq!(ctx(31).pool_bonus("甲乙"), 0.0, "31 scalar values");
        assert_eq!(ctx(32).pool_bonus("甲乙"), POOL_RECUR_GAMMA);
        assert_eq!(ctx(32).pool_bonus("甲乙甲乙"), 2.0 * POOL_RECUR_GAMMA, "two positions (乙甲 is not in the set)");
        assert_eq!(ctx(32).pool_bonus("丙丁"), 0.0);
        assert_eq!(ctx(32).pool_bonus(""), 0.0);
        // A long text: only the last 64 count, and they are 64 >= 32.
        assert_eq!(RecurGrams::from_text(&format!("甲乙{}", "丙".repeat(70))).pool_bonus("甲乙"), 0.0, "the pair was cut off");
        assert_eq!(RecurGrams::from_text(&format!("甲乙{}", "a".repeat(62))).pool_bonus("甲乙"), POOL_RECUR_GAMMA, "64 after the cut");
        // An empty set, however long the context.
        let ascii = RecurGrams::from_text(&"a".repeat(40));
        assert!(ascii.is_empty());
        assert_eq!(ascii.pool_bonus("甲乙"), 0.0);
        assert_eq!(RecurGrams::default().pool_bonus("甲乙"), 0.0);
        // Scalar values, not grapheme clusters: a family emoji (man ZWJ woman ZWJ girl) is five.
        let fam = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(fam.chars().count(), 5);
        assert_eq!(RecurGrams::from_text(&format!("甲乙{}", fam.repeat(6))).pool_bonus("甲乙"), POOL_RECUR_GAMMA, "2 + 30");
        assert_eq!(RecurGrams::from_text(&format!("甲乙{}aaaa", fam.repeat(5))).pool_bonus("甲乙"), 0.0, "2 + 29");
    }

    /// `pool_order`: by `ng + bonus` descending, ties in the decoder's order; `None` for every case the pool stays as it is, never a panic.
    #[test]
    fn pool_order_sorts_stably_and_refuses_what_it_cannot_order() {
        assert_eq!(pool_order(&[-1.0, -2.0, -3.0], &[0.0, 2.0, 0.0], &[]), Some((vec![1, 0, 2], vec![0.0, -1.0, -3.0])));
        // Ties keep the decoder's order (2 and 0 tie at -1, 1 and 3 at -2).
        assert_eq!(pool_order(&[-1.0, -2.0, -3.0, -2.0], &[0.0, 0.0, 2.0, 0.0], &[]).unwrap().0, [0, 2, 1, 3]);
        // A weight that leaves the order as it is still gives the new scores.
        assert_eq!(pool_order(&[-1.0, -2.0], &[2.0, 0.0], &[]), Some((vec![0, 1], vec![1.0, -2.0])));
        assert_eq!(pool_order(&[-1.0, -2.0], &[0.0, 0.0], &[]), None, "every weight 0");
        assert_eq!(pool_order(&[-1.0, -2.0], &[-0.0, 0.0], &[]), None, "-0 is 0");
        assert_eq!(pool_order(&[-1.0], &[2.0], &[]), None, "one candidate");
        assert_eq!(pool_order(&[], &[], &[]), None);
        assert_eq!(pool_order(&[-1.0, -2.0], &[0.0, 2.0, 0.0], &[]), None, "lengths differ");
        assert_eq!(pool_order(&[-1.0, -2.0, -3.0], &[0.0, 2.0], &[]), None, "lengths differ");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(pool_order(&[-1.0, bad, -3.0], &[0.0, 2.0, 0.0], &[]), None, "ng {bad}");
            assert_eq!(pool_order(&[-1.0, -2.0, -3.0], &[0.0, bad, 0.0], &[]), None, "bonus {bad}");
        }
        assert_eq!(pool_order(&[f64::MAX, -2.0], &[f64::MAX, 0.0], &[]), None, "overflows to infinity");
        // The new first is masked: not reordered. A masked candidate elsewhere does not matter.
        assert_eq!(pool_order(&[-1.0, -2.0, -3.0], &[0.0, 2.0, 0.0], &[false, true, false]), None);
        assert_eq!(pool_order(&[-1.0, -2.0, -3.0], &[0.0, 2.0, 0.0], &[false, false, true]).unwrap().0, [1, 0, 2]);
        assert_eq!(pool_order(&[-1.0, -2.0, -3.0], &[0.0, 2.0, 0.0], &[false]).unwrap().0, [1, 0, 2], "a missing entry is false");
    }

    /// The recurrence term: a pair inside a word or across a word boundary of the path counts, the first word of a segment has no boundary,
    /// and `None` or an empty set is bit for bit the decoder without the argument.
    #[test]
    fn recurrence_term_reorders_homophones_and_none_is_the_old_decode() {
        let lm = Lm::parse(&tiny()).unwrap();
        let decode = |lex: &str, syls: &[&str], g: Option<&RecurGrams>| {
            let lex = Arc::new(Lexicon::parse(lex).unwrap());
            let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
            let syls: Vec<String> = syls.iter().map(|s| s.to_string()).collect();
            let r = decode_segment_fuzzy(&capped, &syls, &lm, 0.5, "<s>", End::Eos, 64, None, true, 0, crate::fuzzy::DELTA_SOUND, g, None, None).unwrap();
            r.into_iter().map(|(s, ws)| (s, ws.iter().map(|w| w.0.to_string()).collect::<String>(), ws.iter().map(|w| w.2).sum::<f64>())).collect::<Vec<_>>()
        };
        let text = |r: &[(f64, String, f64)]| -> Vec<String> { r.iter().map(|x| x.1.clone()).collect() };
        // Inside a word: two two-syllable homophones of equal score.
        let within = "ㄧ-ㄨ 甲丙 -1.0\nㄧ-ㄨ 乙丁 -1.0\n";
        let (a, b) = (RecurGrams::from_text("乙丁"), RecurGrams::from_text("甲丙"));
        assert_eq!(text(&decode(&within, &["ㄧ", "ㄨ"], Some(&a)))[0], "乙丁");
        assert_eq!(text(&decode(&within, &["ㄧ", "ㄨ"], Some(&b)))[0], "甲丙");
        // A pair counts at every position it stands: 乙丁乙丁 gains two RECUR_BETA (丁乙 is not in the set).
        let twice = decode(within, &["ㄧ", "ㄨ", "ㄧ", "ㄨ"], Some(&a));
        let plain = decode(within, &["ㄧ", "ㄨ", "ㄧ", "ㄨ"], None);
        assert_eq!(twice[0].1, "乙丁乙丁");
        let gain = twice[0].0 - plain.iter().find(|x| x.1 == "乙丁乙丁").unwrap().0;
        assert!((gain - 2.0 * RECUR_BETA).abs() < 1e-9, "two positions, two RECUR_BETA: {gain}");
        // Across a boundary only: one-syllable words, the pair (乙, 丙) joins two words.
        let across = "ㄧ 甲 -1.0\nㄧ 乙 -1.0\nㄨ 丙 -1.0\nㄨ 丁 -1.0\n";
        let g = RecurGrams::from_text("乙丙");
        let r = decode(across, &["ㄧ", "ㄨ"], Some(&g));
        assert_eq!(text(&r)[0], "乙丙");
        let plain = decode(across, &["ㄧ", "ㄨ"], None);
        let gain = r[0].0 - plain.iter().find(|x| x.1 == "乙丙").unwrap().0;
        assert!((gain - RECUR_BETA).abs() < 1e-9, "one pair, one RECUR_BETA: {gain}");
        // The path's delta holds the gain (what `Engine::total_score` and the rerank job read).
        assert!((r[0].2 + RECUR_BETA).abs() < 1e-9);
        // The first word of the segment has nothing on its left: a pair (乙, 丙) does not help 丙 alone, nor 乙 count a left neighbour.
        let single = "ㄨ 丙 -1.0\nㄨ 丁 -1.0\n";
        let before = decode(single, &["ㄨ"], None);
        let after = decode(single, &["ㄨ"], Some(&RecurGrams::from_text("乙丙")));
        assert_eq!(before.iter().map(|r| r.0.to_bits()).collect::<Vec<_>>(), after.iter().map(|r| r.0.to_bits()).collect::<Vec<_>>());
        // None and an empty set: the old arithmetic, bit for bit.
        let bits = |r: &[(f64, String, f64)]| r.iter().map(|(s, w, d)| (s.to_bits(), w.clone(), d.to_bits())).collect::<Vec<_>>();
        let old = bits(&decode(across, &["ㄧ", "ㄨ"], None));
        assert_eq!(old, bits(&decode(across, &["ㄧ", "ㄨ"], Some(&RecurGrams::from_text("")))));
        assert_eq!(old, bits(&decode(across, &["ㄧ", "ㄨ"], Some(&RecurGrams::from_text("乙")))));
        // The old entry point is the same decode.
        let lex = Arc::new(Lexicon::parse(across).unwrap());
        let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
        let syls = ["ㄧ".to_string(), "ㄨ".to_string()];
        let wrapped = decode_segment_learned(&capped, &syls, &lm, 0.5, "<s>", End::Eos, 64, None, true).unwrap();
        let wrapped: Vec<_> = wrapped.into_iter().map(|(s, ws)| (s, ws.iter().map(|w| w.0.to_string()).collect::<String>(), ws.iter().map(|w| w.2).sum::<f64>())).collect();
        assert_eq!(old, bits(&wrapped));
    }

    /// A table of `rows` (word, reading with spaces) over `lex_text`, at `value` (`None`: no table at all). -> the n-best as (score, text, summed delta).
    fn boosted(lex_text: &str, rows: &[(&str, &str)], value: Option<f64>, syls: &[&str], beam: usize, fuzzy: u32) -> Vec<(f64, String, f64)> {
        let lm = Lm::parse(&tiny()).unwrap();
        let lex = Arc::new(Lexicon::parse(lex_text).unwrap());
        let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
        let text: String = rows.iter().map(|(w, r)| format!("{w}\t{r}\tbase\tn\n")).collect();
        let capped = match value {
            Some(v) => {
                let c = capped.with_word_boost(&WordBoost::new(WordBoost::parse_rows(&text).unwrap(), &text));
                c.set_word_boost(true, v);
                c
            }
            None => capped,
        };
        let syls: Vec<String> = syls.iter().map(|s| s.to_string()).collect();
        let r = decode_segment_fuzzy(&capped, &syls, &lm, 0.5, "<s>", End::Eos, beam, None, true, fuzzy, crate::fuzzy::DELTA_SOUND, None, None, None).unwrap();
        r.into_iter().map(|(s, ws)| (s, ws.iter().map(|w| w.0.to_string()).collect::<String>(), ws.iter().map(|w| w.2).sum::<f64>())).collect()
    }

    /// docs/spec/decoder.md §4.8: each use of a table row on a path adds the value once, in the word's delta; a word that is not in the table, or
    /// the table's word under another reading, gains nothing; no table, the switch off and the value 0 are the same decode bit for bit.
    #[test]
    fn word_boost_adds_the_value_per_use_and_only_to_the_table_rows() {
        let lex = "ㄧ-ㄨ 甲丙 -1.0\nㄧ-ㄨ 乙丁 -1.5\nㄨ-ㄧ 乙丁 -1.0\nㄨ-ㄧ 丙甲 -1.0\n";
        let rows = [("乙丁", "ㄧ ㄨ")];
        let score = |r: &[(f64, String, f64)], t: &str| r.iter().find(|x| x.1 == t).unwrap_or_else(|| panic!("no path {t}")).0;
        let plain = boosted(lex, &rows, None, &["ㄧ", "ㄨ"], 64, 0);
        assert_eq!(plain[0].1, "甲丙", "premise: the table's word is second");
        let on = boosted(lex, &rows, Some(1.5), &["ㄧ", "ㄨ"], 64, 0);
        assert_eq!(on[0].1, "乙丁");
        assert!((score(&on, "乙丁") - score(&plain, "乙丁") - 1.5).abs() < 1e-9, "one use, one value");
        assert_eq!(score(&on, "甲丙").to_bits(), score(&plain, "甲丙").to_bits(), "a word that is not in the table");
        assert!((on[0].2 + 1.5).abs() < 1e-9, "the path's delta holds the gain (what total_score and the rerank job read)");
        // Twice on one path: two values.
        let (p2, o2) = (boosted(lex, &rows, None, &["ㄧ", "ㄨ", "ㄧ", "ㄨ"], 64, 0), boosted(lex, &rows, Some(1.5), &["ㄧ", "ㄨ", "ㄧ", "ㄨ"], 64, 0));
        assert!((score(&o2, "乙丁乙丁") - score(&p2, "乙丁乙丁") - 3.0).abs() < 1e-9);
        // The same word under the reading the table does not name.
        let (pr, or) = (boosted(lex, &rows, None, &["ㄨ", "ㄧ"], 64, 0), boosted(lex, &rows, Some(1.5), &["ㄨ", "ㄧ"], 64, 0));
        assert_eq!(pr, or, "ㄨ-ㄧ 乙丁 is not the row");
        // No table, the switch off, the value 0, a table of other words: the old decode, bit for bit.
        let bits = |r: Vec<(f64, String, f64)>| r.into_iter().map(|(s, w, d)| (s.to_bits(), w, d.to_bits())).collect::<Vec<_>>();
        let old = bits(plain);
        assert_eq!(old, bits(boosted(lex, &rows, Some(0.0), &["ㄧ", "ㄨ"], 64, 0)));
        assert_eq!(old, bits(boosted(lex, &[("丙甲", "ㄨ ㄧ")], Some(1.5), &["ㄧ", "ㄨ"], 64, 0)));
        let lm = Lm::parse(&tiny()).unwrap();
        let capped = CappedLexicon::new(Arc::new(Lexicon::parse(lex).unwrap()), "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
        let text = "乙丁\tㄧ ㄨ\tbase\tn\n";
        let capped = capped.with_word_boost(&WordBoost::new(WordBoost::parse_rows(text).unwrap(), text));
        capped.set_word_boost(false, 1.5);
        assert_eq!(capped.word_boost_tag(), None, "off: no mark");
        let syls = ["ㄧ".to_string(), "ㄨ".to_string()];
        let off = decode_segment_fuzzy(&capped, &syls, &lm, 0.5, "<s>", End::Eos, 64, None, true, 0, crate::fuzzy::DELTA_SOUND, None, None, None).unwrap();
        assert_eq!(old, bits(off.into_iter().map(|(s, ws)| (s, ws.iter().map(|w| w.0.to_string()).collect::<String>(), ws.iter().map(|w| w.2).sum::<f64>())).collect()));
        // The mark: the file's hash, and the value only off the default.
        let sha8 = &crate::eval::sha256_hex(text.as_bytes())[..8];
        capped.set_word_boost(true, WORD_BOOST);
        assert_eq!(capped.word_boost_tag(), Some(format!("+wb:{sha8}")));
        capped.set_word_boost(true, 1.25);
        assert_eq!(capped.word_boost_tag(), Some(format!("+wb:{sha8}:b1.25")));
    }

    /// The boost is in the beam (docs/spec/decoder.md §4.8), not added to finished paths: with a beam of 1 the first step keeps only the better of
    /// 甲 and 乙, so without the table 乙丙 is never built; with 乙 boosted past 甲 it is the path kept, and 甲丙 the one pruned. A wide beam has both.
    #[test]
    fn word_boost_changes_what_the_beam_prunes() {
        let lex = "ㄧ 甲 -1.0\nㄧ 乙 -2.0\nㄨ 丙 -1.0\n";
        let rows = [("乙", "ㄧ")];
        let texts = |r: Vec<(f64, String, f64)>| r.into_iter().map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(texts(boosted(lex, &rows, None, &["ㄧ", "ㄨ"], 1, 0)), ["甲丙"], "premise: 乙 is pruned at the first step");
        assert_eq!(texts(boosted(lex, &rows, Some(3.0), &["ㄧ", "ㄨ"], 1, 0)), ["乙丙"], "boosted in the beam: 乙 survives and 甲 is pruned");
        assert_eq!(texts(boosted(lex, &rows, Some(3.0), &["ㄧ", "ㄨ"], 64, 0)), ["乙丙", "甲丙"]);
        assert_eq!(texts(boosted(lex, &rows, None, &["ㄧ", "ㄨ"], 64, 0)), ["甲丙", "乙丙"]);
    }

    /// A path that reaches a table row through a fuzzy-sound reading gains the value too (the entry is matched under its lexicon reading, ㄗ, not the
    /// typed ㄓ): its delta is the sound penalty minus the value. A row under the typed reading's spelling of another word gains nothing.
    #[test]
    fn word_boost_reaches_a_row_through_a_fuzzy_reading() {
        let lex = "ㄓ 甲 -1.0\nㄗ 乙 -1.0\n";
        let get = |r: &[(f64, String, f64)], t: &str| r.iter().find(|x| x.1 == t).unwrap_or_else(|| panic!("no path {t}")).clone();
        let plain = boosted(lex, &[("乙", "ㄗ")], None, &["ㄓ"], 64, 0b0010);
        let on = boosted(lex, &[("乙", "ㄗ")], Some(1.0), &["ㄓ"], 64, 0b0010);
        assert!((get(&plain, "乙").2 - crate::fuzzy::DELTA_SOUND).abs() < 1e-12, "premise: 乙 is read through the sound alternative");
        assert!((get(&on, "乙").2 - (crate::fuzzy::DELTA_SOUND - 1.0)).abs() < 1e-12);
        assert!((get(&on, "乙").0 - get(&plain, "乙").0 - 1.0).abs() < 1e-9);
        assert_eq!(get(&on, "甲"), get(&plain, "甲"));
    }

    /// A learned word that is also a table row gets both: the learned lift on its lp and the boost in its delta (docs/spec/decoder.md §4.8).
    #[test]
    fn word_boost_adds_to_a_learned_word() {
        use crate::learn::{context_key, Learner};
        let lm = Lm::parse(&tiny()).unwrap();
        let text = "乙\tㄧ\tbase\tn\n";
        let build = |v: Option<f64>| {
            let c = CappedLexicon::new(Arc::new(Lexicon::parse("ㄧ 甲 -1.0\nㄧ 乙 -3.0\n").unwrap()), "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
            match v {
                Some(v) => {
                    let c = c.with_word_boost(&WordBoost::new(WordBoost::parse_rows(text).unwrap(), text));
                    c.set_word_boost(true, v);
                    c
                }
                None => c,
            }
        };
        let reading = vec!["ㄧ".to_string()];
        let (before, today) = ("我們", 20_000);
        let mut learner = Learner::from_records(Vec::new());
        assert!(!learner.teach(&context_key(before), &reading, "乙", "甲", today).is_empty(), "premise: a context record for 乙");
        let learn = Learn { learner: &learner, before, after: None, today, eps_global: LEARN_EPS_GLOBAL, sinit: Sinit::Off };
        let (plain, on) = (build(None), build(Some(1.0)));
        let run = |c: &CappedLexicon| {
            let nb = decode_segment_learned(c, &reading, &lm, 0.5, "<s>", End::Eos, 64, Some(&learn), true).unwrap();
            nb.iter().find(|(_, ws)| ws[0].0 == "乙").map(|(s, ws)| (*s, ws[0].1, ws[0].2)).unwrap()
        };
        let ((s0, lp0, d0), (s1, lp1, d1)) = (run(&plain), run(&on));
        assert!(lp0 > -1.0, "premise: 乙 is lifted above its reading's best ({lp0})");
        assert_eq!((lp0.to_bits(), d0), (lp1.to_bits(), 0.0), "the learned lp is the same with the table");
        assert!((d1 + 1.0).abs() < 1e-12 && (s1 - s0 - 1.0).abs() < 1e-9, "and the boost is added to it: {s0} {s1} {d1}");
    }

    /// `WordBoost::parse_rows`: comments and blank lines are skipped; each kind of bad row is an error naming its line.
    #[test]
    fn word_boost_rows_are_checked_and_errors_name_the_line() {
        let ok = WordBoost::parse_rows("# c\n\n甲乙\tㄧ ㄨ\tbase\tnote\n甲乙\tㄨ ㄧ\tschool-list\t\n").unwrap();
        assert_eq!(ok.iter().map(|r| (r.line, r.word.as_str(), r.syls.join("-"), r.school)).collect::<Vec<_>>(), [(3, "甲乙", "ㄧ-ㄨ".to_string(), false), (4, "甲乙", "ㄨ-ㄧ".to_string(), true)]);
        for (text, line, what) in [
            ("甲乙\tㄧ ㄨ\tbase\n", 1, "three fields"),
            ("# c\n甲乙\tㄧ ㄨ\tbase\tn\textra\n", 2, "five fields"),
            ("甲a\tㄧ ㄨ\tbase\tn\n", 1, "not all Han"),
            ("\tㄧ\tbase\tn\n", 1, "empty word"),
            ("甲乙\tㄧ\tbase\tn\n", 1, "length differs from the syllables"),
            ("甲乙\tㄧ  ㄨ\tbase\tn\n", 1, "two spaces"),
            ("甲乙\tㄧ-ㄨ\tbase\tn\n", 1, "hyphen-joined reading"),
            ("甲乙\t ㄧ ㄨ\tbase\tn\n", 1, "leading space"),
            ("甲乙\tㄧ ㄨ\tnames\tn\n", 1, "layer names"),
            ("甲乙\tㄧ ㄨ\tstore\tn\n", 1, "layer store"),
            ("甲乙\tㄧ ㄨ\t\tn\n", 1, "empty layer"),
            ("甲乙\tㄧ ㄨ\tbase\tn\n\n甲乙\tㄧ ㄨ\tbase\tn\n", 3, "duplicate key"),
            ("甲乙\tㄧ ㄨ\tbase\tn\n甲乙\tㄧ ㄨ\tschool-list\tn\n", 2, "duplicate key in another layer"),
        ] {
            let err = WordBoost::parse_rows(text).err().unwrap_or_else(|| panic!("{what}: accepted"));
            assert!(err.starts_with(&format!("line {line}:")), "{what}: {err}");
        }
    }

    /// 4.3: classes.sjc must be this model's (SHA-256), with the right magic and exact length; the parse never panics.
    #[test]
    fn class_file_must_match_the_model() {
        let model = tiny();
        let good = tiny_classes(&model);
        assert!(Lm::parse_with_classes(&model, &good).is_ok());
        let mut other = model.clone();
        other[8] = 5; // another vocabulary size: another model, same everything else
        assert_eq!(Lm::parse_with_classes(&model, &tiny_classes(&other)).err(), Some(LmError::Format), "another model's hash");
        let mut magic = good.clone();
        magic[7] = b'2';
        let mut trailing = good.clone();
        trailing.push(0);
        let mut bad_class = good.clone();
        let at = 8 + 32 + 4 + 8 + 4;
        bad_class[at..at + 2].copy_from_slice(&5u16.to_le_bytes()); // class 5 is outside K + 3
        // Numbers the hash cannot vouch for: mu outside [0, 1], a negative emission, a NaN in P(d|c).
        let v = u32::from_le_bytes(good[52..56].try_into().unwrap()) as usize;
        let mut bad_mu = good.clone();
        bad_mu[44..52].copy_from_slice(&1.5f64.to_le_bytes());
        let mut bad_emit = good.clone();
        bad_emit[56 + 2 * v..56 + 2 * v + 8].copy_from_slice(&(-0.1f64).to_le_bytes());
        let mut bad_pc = good.clone();
        let n = bad_pc.len();
        bad_pc[n - 8..].copy_from_slice(&f64::NAN.to_le_bytes());
        for (name, bytes) in [("magic", &magic), ("trailing byte", &trailing), ("short", &good[..good.len() - 1].to_vec()), ("class out of range", &bad_class), ("empty", &vec![]), ("mu 1.5", &bad_mu), ("negative emit", &bad_emit), ("NaN in Pc", &bad_pc)] {
            assert_eq!(Lm::parse_with_classes(&model, bytes).err(), Some(LmError::Format), "{name}");
        }
    }

    /// 4.3 on disk: `Lm::load` needs classes.sjc beside the model; `load_without_classes` does not.
    #[test]
    fn load_needs_the_class_file_beside_the_model() {
        let dir = std::env::temp_dir().join(format!("shanjie-lm-classes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (m, c) = (dir.join("tiny.sjlm"), dir.join("classes.sjc"));
        std::fs::write(&m, tiny()).unwrap();
        assert_eq!(Lm::load(&m).err(), Some(LmError::Io), "no classes.sjc");
        assert!(Lm::load_without_classes(&m).is_ok());
        std::fs::write(&c, tiny_classes(&tiny())).unwrap();
        assert_eq!(Lm::load(&m).unwrap().prob("b", "a", 0.1), classed().prob("b", "a", 0.1), "file round trip");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// docs/spec/decoder.md §4.3 on the tiny model (history only for `<s>` and `a`): whole, then last character, else `<s>`.
    #[test]
    fn history_prefers_whole_then_last_char_then_sentence_start() {
        let lm = Lm::parse(&tiny()).unwrap();
        assert_eq!(history("", &lm), "<s>");
        assert_eq!(history("a", &lm), "a");
        assert_eq!(history("ba", &lm), "a");
        assert_eq!(history("ab", &lm), "<s>");
        assert_eq!(history("b", &lm), "<s>");
        assert_eq!(history("zz", &lm), "<s>");
    }

    const TINY_LEX: &str = "ㄅ a -1.0\nㄆ a -1.0\nㄅ b -2.0\nㄆ b -2.0\n";

    /// Word "a" under two readings, word "b" under both too; "a" is the better word everywhere.
    fn capped_with(table: &str, lm: &Lm) -> Option<CappedLexicon> {
        let lex = Arc::new(Lexicon::parse(TINY_LEX).unwrap());
        CappedLexicon::new(lex, "", lm, Some(&Demote::parse(table).unwrap()))
    }

    fn scores(lex: &CappedLexicon, lm: &Lm, reading: &str, demote: bool) -> Vec<(String, f64)> {
        let syls = [reading.to_string()];
        decode_segment_learned(lex, &syls, lm, 0.5, "<s>", End::Eos, 64, None, demote)
            .unwrap()
            .into_iter()
            .map(|(s, ws)| (ws.iter().map(|w| w.0).collect(), s))
            .collect()
    }

    fn score_of(v: &[(String, f64)], w: &str) -> f64 {
        v.iter().find(|(x, _)| x == w).unwrap().1
    }

    /// docs/spec/decoder.md §2.4: delta applies only under the listed reading (the same
    /// word under another reading keeps its score, bit for bit); `*` applies under every reading; a
    /// specific reading wins over `*`; the unlisted word is untouched.
    #[test]
    fn delta_applies_only_under_the_listed_reading() {
        let lm = Lm::parse(&tiny()).unwrap();
        let lex = capped_with("ㄅ\ta\t5.0\treading\tt\n*\tb\t0.25\treading\tt\nㄅ\tb\t1.0\treading\tt\n", &lm).unwrap();
        let (on_b, off_b) = (scores(&lex, &lm, "ㄅ", true), scores(&lex, &lm, "ㄅ", false));
        let (on_p, off_p) = (scores(&lex, &lm, "ㄆ", true), scores(&lex, &lm, "ㄆ", false));
        // The standard reading ㄆ of "a" is not charged.
        assert_eq!(score_of(&on_p, "a").to_bits(), score_of(&off_p, "a").to_bits());
        // ㄅ: "a" loses 5.0, "b" loses the specific 1.0 (not the `*` 0.25).
        assert!((score_of(&off_b, "a") - score_of(&on_b, "a") - 5.0).abs() < 1e-12);
        assert!((score_of(&off_b, "b") - score_of(&on_b, "b") - 1.0).abs() < 1e-12);
        // ㄆ: "b" has only the `*` row.
        assert!((score_of(&off_p, "b") - score_of(&on_p, "b") - 0.25).abs() < 1e-12);
        assert_eq!(on_b[0].0, "b", "demoted 'a' no longer first under ㄅ");
        assert_eq!(on_p[0].0, "a", "still first under ㄆ");
        // A fixed word finds its delta from the same entry.
        let key = |s: &str| [s.to_string()];
        assert_eq!(lex.best_lp_delta(&key("ㄅ"), "a"), Some((-1.0, 5.0)));
        assert_eq!(lex.best_lp_delta(&key("ㄆ"), "a"), Some((-1.0, 0.0)));
        assert_eq!(lex.best_lp_delta(&key("ㄆ"), "b"), Some((-2.0, 0.25)));
        assert_eq!(lex.best_lp_delta(&key("ㄆ"), "zz"), None);
    }

    /// docs/spec/decoder.md §3.4: a row naming no lexicon entry fails the load (a reading typed with a space
    /// instead of `-`, a reading the lexicon lacks, a word absent under that reading, a `*` word the
    /// lexicon lacks), and `Demote::check` (what `Engine::new` runs) says the same.
    #[test]
    fn rows_must_name_a_lexicon_entry() {
        let lm = Lm::parse(&tiny()).unwrap();
        let lex = Arc::new(Lexicon::parse("ㄅ-ㄆ ab -1.0\nㄅ a -1.0\n").unwrap());
        let new = |t: &str| {
            let d = Demote::parse(t).unwrap();
            let (built, checked) = (CappedLexicon::new(lex.clone(), "", &lm, Some(&d)).is_some(), d.check(&lex));
            assert_eq!(built, checked);
            built
        };
        assert!(new("ㄅ-ㄆ\tab\t1\treading\ts\n"));
        assert!(new("*\tab\t1\treading\ts\n"));
        assert!(!new("ㄅ ㄆ\tab\t1\treading\ts\n"), "a mistyped reading");
        assert!(!new("ㄆ-ㄆ\tab\t1\treading\ts\n"), "a reading the lexicon lacks");
        assert!(!new("ㄅ\tab\t1\treading\ts\n"), "a word absent under that reading");
        assert!(!new("*\tzz\t1\treading\ts\n"), "a `*` word the lexicon lacks");
        assert!(new(""));
    }

    #[test]
    fn demote_table_parsing() {
        assert!(Demote::parse("# c\n\nㄅ-ㄆ\tab\t2.5\treading\ts\n*\tab\t0.5\treading\ts\n").is_some());
        assert!(Demote::parse("ㄅ\ta\t2\treading\ts\r\n\r\n").is_some(), "CRLF and a blank line");
        for bad in [
            "ㄅ\ta\t1\treading\n",
            "ㄅ\ta\t1\treading\ts\textra\n",
            "ㄅ\ta\t0\treading\ts\n",
            "ㄅ\ta\t0.0\treading\ts\n",
            "ㄅ\ta\t-1\treading\ts\n",
            "ㄅ\ta\tinf\treading\ts\n",
            "ㄅ\ta\tnan\treading\ts\n",
            "ㄅ\ta\tx\treading\ts\n",
            "ㄅ\ta\t2_0\treading\ts\n",
            "ㄅ\ta\t 2\treading\ts\n",
            "ㄅ\ta\t2 \treading\ts\n",
            "ㄅ\ta\t+2\treading\ts\n",
            "ㄅ\ta\t1e1\treading\ts\n",
            "ㄅ\ta\t.5\treading\ts\n",
            "ㄅ\ta\t2.\treading\ts\n",
            "ㄅ\ta\t２\treading\ts\n",
            "ㄅ\ta\t٢\treading\ts\n",
            " ㄅ\ta\t1\treading\ts\n",
            "ㄅ\ta \t1\treading\ts\n",
            "ㄅ\ta\t1\t\ts\n",
            "ㄅ\ta\t1\treading\ts \n",
            "ㄅ\ta\t1\treading\ts\nㄅ\ta\t2\treading\ts\n",
        ] {
            assert!(Demote::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn malformed_files_are_rejected() {
        let good = tiny();
        let mut trailing = good.clone();
        trailing.push(0);
        let mut magic = good.clone();
        magic[7] = b'2';
        assert!(Lm::parse(&trailing).err() == Some(LmError::Format));
        assert!(Lm::parse(&magic).err() == Some(LmError::Format));
        assert!(Lm::parse(&good[..good.len() - 1]).err() == Some(LmError::Format));
        assert!(Lm::parse(&[]).err() == Some(LmError::Format));
    }

    /// A model file from vocabulary (ids from 0; `<s>`, `</s>`, then the words in byte order), unigram counts and
    /// contexts `(id, total, [(next id, count)])` sorted by id. N 20, `</s>` total 4, D 0.75.
    pub(crate) fn lm_bytes(words: &[&str], uni: &[u64], ctxs: &[(u32, u64, &[(u32, u32)])]) -> Vec<u8> {
        let mut b = b"SJLM0001".to_vec();
        b.extend((words.len() as u32).to_le_bytes());
        b.extend(20u64.to_le_bytes());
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
        b
    }

    /// docs/spec/decoder.md §4.1: one path per (surface, last word). `下來分析` has two segmentations. After
    /// two syllables `下來` alone (-0.66) beats `下 | 來` (-1.24), so a decoder that keeps one path per surface
    /// drops `下 | 來`; but `來 -> 分析` is a seen bigram and `下來 -> 分析` is not, so with `分析` the dropped path wins
    /// (-2.76 against -3.66). The n-best still lists the surface once.
    #[test]
    fn keeps_the_path_whose_last_word_scores_the_next_word_better() {
        // ids: <s> </s> 下 下來 來 分析
        let words = ["<s>", "</s>", "下", "下來", "來", "分析"];
        let model = lm_bytes(
            &words,
            &[0, 0, 4, 5, 6, 8],
            &[(0, 9, &[(2, 4), (3, 5)]), (2, 6, &[(4, 6)]), (4, 8, &[(5, 8)])],
        );
        let lm = Lm::parse(&model).unwrap();
        let lex = Arc::new(Lexicon::parse("ㄒㄧㄚˋ 下 -1.0\nㄌㄞˊ 來 -1.0\nㄒㄧㄚˋ-ㄌㄞˊ 下來 -1.0\nㄈㄣ-ㄒㄧ 分析 -3.0\n").unwrap());
        let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
        let w = |v, x, lp| lm.word(0.5, v, x, lp);
        // The premise, straight from the model: the merge in the old rule would keep `下來`, and then lose.
        let (split, joined) = (w("<s>", "下", -1.0) + w("下", "來", -1.0), w("<s>", "下來", -1.0));
        assert!(joined > split, "{joined} {split}");
        let (split_all, joined_all) = (split + w("來", "分析", -3.0), joined + w("下來", "分析", -3.0));
        assert!(split_all > joined_all, "{split_all} {joined_all}");
        let syls: Vec<String> = ["ㄒㄧㄚˋ", "ㄌㄞˊ", "ㄈㄣ", "ㄒㄧ"].iter().map(|s| s.to_string()).collect();
        let out = decode_segment_learned(&capped, &syls, &lm, 0.5, "<s>", End::Eos, 64, None, true).unwrap();
        assert_eq!(out.len(), 1, "the surface is listed once");
        let words: Vec<&str> = out[0].1.iter().map(|x| x.0).collect();
        assert_eq!(words, ["下", "來", "分析"]);
        assert_eq!(out[0].0, split_all + lm.eos(0.5, "分析"));
    }

    /// docs/spec/decoder.md §4.4: `下來` and `下 | 來` end in different words, so both paths reach the end of
    /// `ㄒㄧㄚˋ ㄌㄞˊ`; the n-best lists the surface once, with the better of the two closed scores.
    #[test]
    fn n_best_lists_a_surface_reached_by_two_last_words_once() {
        let words = ["<s>", "</s>", "下", "下來", "來", "分析"];
        let model = lm_bytes(
            &words,
            &[0, 0, 4, 5, 6, 8],
            &[(0, 9, &[(2, 4), (3, 5)]), (2, 6, &[(4, 6)]), (4, 8, &[(5, 8)])],
        );
        let lm = Lm::parse(&model).unwrap();
        let lex = Arc::new(Lexicon::parse("ㄒㄧㄚˋ 下 -1.0\nㄌㄞˊ 來 -1.0\nㄒㄧㄚˋ-ㄌㄞˊ 下來 -1.0\n").unwrap());
        let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse("").unwrap())).unwrap();
        let w = |v, x, lp| lm.word(0.5, v, x, lp);
        let split = w("<s>", "下", -1.0) + w("下", "來", -1.0) + lm.eos(0.5, "來");
        let joined = w("<s>", "下來", -1.0) + lm.eos(0.5, "下來");
        let syls: Vec<String> = ["ㄒㄧㄚˋ", "ㄌㄞˊ"].iter().map(|s| s.to_string()).collect();
        let out = decode_segment_learned(&capped, &syls, &lm, 0.5, "<s>", End::Eos, 64, None, true).unwrap();
        assert_eq!(out.len(), 1, "two paths, one surface");
        assert_eq!(out[0].0, split.max(joined));
    }
    /// The tiny model's table: (<s>,<s>) -> a 3, b 1 (total 6, two counts pruned); (<s>,a) -> b 2 (total 4); (a,b) -> </s> 1 (total 2).
    fn tiny_tri(model: &[u8]) -> Vec<u8> {
        tri_bytes(model, 0.75, &[((0, 0), 6, &[(2, 3), (3, 1)]), ((0, 2), 4, &[(3, 2)]), ((2, 3), 2, &[(1, 1)])])
    }

    /// docs/spec/decoder.md §3.4, acceptance 2: the four situations by hand (kept entry, stored context without the entry,
    /// context not stored, u unknown), for a word and for the closing term. Without the back-off term `back3 * P2` the first two fail.
    #[test]
    fn trigram_terms_follow_the_formula() {
        let model = tiny();
        let mut lm = Lm::parse(&model).unwrap();
        lm.add_tri_for(Profile::Formal, tiny_tri(&model)).unwrap();
        let cfg = Scoring { lam: 0.5, profile: Some(Profile::Formal) };
        let (lp, d) = (-1.0, 0.75);
        let pb = pow10(lp);
        // kept entry: (<s>, <s>) -> a
        let back3 = 1.0 - ((3.0 - d) + (1.0 - d)) / 6.0;
        assert_eq!(lm.word3(cfg, Some("<s>"), "<s>", "a", lp), word_term(0.5, (3.0 - d) / 6.0 + back3 * lm.prob("<s>", "a", pb), lp));
        // the context is stored, the entry is not: (<s>, a) -> a
        let back3 = 1.0 - (2.0 - d) / 4.0;
        assert_eq!(lm.word3(cfg, Some("<s>"), "a", "a", lp), word_term(0.5, back3 * lm.prob("a", "a", pb), lp));
        // the context is not stored: (b, a) -> a, and u unknown: (?, <s>) -> a; both are the bigram term, bit for bit
        assert_eq!(lm.word3(cfg, Some("b"), "a", "a", lp), lm.word(0.5, "a", "a", lp));
        assert_eq!(lm.word3(cfg, None, "<s>", "a", lp), lm.word(0.5, "<s>", "a", lp));
        assert_eq!(lm.word3(cfg, Some("zzz"), "<s>", "a", lp), lm.word(0.5, "<s>", "a", lp), "a word outside the vocabulary is unknown too");
        // the closing term: (a, b) -> </s> is kept, (<s>, a) -> </s> is not
        let back3 = 1.0 - (1.0 - d) / 2.0;
        assert_eq!(lm.eos3(cfg, Some("a"), "b"), 0.5 * ((1.0 - d) / 2.0 + back3 * lm.prob("b", "</s>", lm.p_eos)).log10());
        let back3 = 1.0 - (2.0 - d) / 4.0;
        assert_eq!(lm.eos3(cfg, Some("<s>"), "a"), 0.5 * (back3 * lm.prob("a", "</s>", lm.p_eos)).log10());
        assert_eq!(lm.eos3(cfg, None, "b"), lm.eos(0.5, "b"));
        // a model without the table, or a bare lambda, is the bigram
        let off = Lm::parse(&model).unwrap();
        assert_eq!(off.word3(cfg, Some("<s>"), "<s>", "a", lp), lm.word(0.5, "<s>", "a", lp));
        assert_eq!(lm.word3(Scoring::from(0.5), Some("<s>"), "<s>", "a", lp), lm.word(0.5, "<s>", "a", lp));
        assert_eq!(lm.eos3(Scoring::from(0.5), Some("a"), "b"), lm.eos(0.5, "b"));
    }

    /// Slice A2 (e), the floor: P3 = max(formula, 0.5 * P2). (<s>, <s>) keeps a 6 of 6, so back3 = 1 - (6 - 0.75) / 6 = 0.125: a word the context did not
    /// keep (b, and the closing term </s>) would get 0.125 * P2, and the floor lifts it to 0.5 * P2 (active); the kept word a gets 0.875 + 0.125 * P2, far above
    /// the floor (inactive, the formula is unchanged). The cases above (back3 0.58 to 0.88) are floor-inactive too. The literal 0.5 is on purpose (a changed
    /// constant must fail here).
    #[test]
    fn trigram_floor_lifts_only_what_falls_below_it() {
        let model = tiny();
        let mut lm = Lm::parse(&model).unwrap();
        lm.add_tri_for(Profile::Formal, tri_bytes(&model, 0.75, &[((0, 0), 6, &[(2, 6)])])).unwrap();
        let cfg = Scoring { lam: 0.5, profile: Some(Profile::Formal) };
        let (lp, d) = (-1.0, 0.75);
        let pb = pow10(lp);
        let back3 = 1.0 - (6.0 - d) / 6.0;
        // inactive: the kept word
        let formula = (6.0 - d) / 6.0 + back3 * lm.prob("<s>", "a", pb);
        assert!(formula > 0.5 * lm.prob("<s>", "a", pb), "premise: the floor is below the formula");
        assert_eq!(lm.word3(cfg, Some("<s>"), "<s>", "a", lp), word_term(0.5, formula, lp));
        // active: a word the context did not keep, and the closing term
        let below = back3 * lm.prob("<s>", "b", pb);
        assert!(below < 0.5 * lm.prob("<s>", "b", pb), "premise: the formula is below the floor");
        assert_eq!(lm.word3(cfg, Some("<s>"), "<s>", "b", lp), word_term(0.5, 0.5 * lm.prob("<s>", "b", pb), lp));
        assert_eq!(lm.eos3(cfg, Some("<s>"), "<s>"), 0.5 * (0.5 * lm.prob("<s>", "</s>", lm.p_eos)).log10());
        // context not stored: the bigram, bit for bit (no floor)
        assert_eq!(lm.word3(cfg, Some("a"), "<s>", "b", lp), lm.word(0.5, "<s>", "b", lp));
    }

    /// The setting each profile scores with: the profile's λ and the profile itself (which picks the Kneser-Ney β and the table), and its own
    /// table when it has one (formal `trigram.sjt3`, chat `trigram-chat.sjt3`). One profile's table never switches the other on.
    #[test]
    fn scoring_follows_the_profile() {
        let model = tiny();
        let mut lm = Lm::parse(&model).unwrap();
        let sc = |lam, p| Scoring { lam, profile: Some(p) };
        let on = |lm: &Lm, p| lm.uses_tri(lm.scoring(p));
        assert_eq!(lm.scoring(Profile::Formal), sc(LAMBDA_FORMAL, Profile::Formal));
        assert_eq!(lm.scoring(Profile::Chat), sc(LAMBDA_CHAT, Profile::Chat));
        assert!(!on(&lm, Profile::Formal) && !on(&lm, Profile::Chat), "no table");
        lm.add_tri_for(Profile::Formal, tiny_tri(&model)).unwrap();
        assert!(on(&lm, Profile::Formal) && !on(&lm, Profile::Chat), "the formal table does not switch chat on");
        lm.add_tri_for(Profile::Chat, tiny_tri(&model)).unwrap();
        assert!(on(&lm, Profile::Formal) && on(&lm, Profile::Chat));
        let mut chat_only = Lm::parse(&model).unwrap();
        chat_only.add_tri_for(Profile::Chat, tiny_tri(&model)).unwrap();
        assert!(!on(&chat_only, Profile::Formal) && on(&chat_only, Profile::Chat), "the chat table does not switch formal on");
        assert!(lm.tri_tag(Profile::Formal).unwrap().starts_with("+tri:") && lm.tri_tag(Profile::Formal).unwrap().len() == 13);
        assert_eq!(chat_only.tri_tag(Profile::Formal), None);
        assert_eq!(Scoring::from(0.5), Scoring { lam: 0.5, profile: None }, "a bare lambda: the bigram with the side file as loaded");
        assert!(!lm.uses_tri(Scoring::from(0.5)), "a bare lambda has no table");
    }

    /// Each profile scores with its own table: chat with a table that keeps (<s>,<s>) -> a and formal with one that keeps (<s>,<s>) -> b get
    /// different word terms for the same words, and each equals the model that has only that table. A swapped lookup fails all three.
    #[test]
    fn each_profile_scores_with_its_own_table() {
        let model = tiny();
        let (chat_t, formal_t) = (tri_bytes(&model, 0.75, &[((0, 0), 6, &[(2, 6)])]), tri_bytes(&model, 0.75, &[((0, 0), 6, &[(3, 6)])]));
        let mut both = Lm::parse(&model).unwrap();
        both.add_tri_for(Profile::Chat, chat_t.clone()).unwrap();
        both.add_tri_for(Profile::Formal, formal_t.clone()).unwrap();
        let (mut chat_only, mut formal_only) = (Lm::parse(&model).unwrap(), Lm::parse(&model).unwrap());
        chat_only.add_tri_for(Profile::Chat, chat_t).unwrap();
        formal_only.add_tri_for(Profile::Formal, formal_t).unwrap();
        let (c, f) = (both.scoring(Profile::Chat), both.scoring(Profile::Formal));
        let term = |lm: &Lm, cfg, w| lm.word3(cfg, Some("<s>"), "<s>", w, -1.0).to_bits();
        for w in ["a", "b"] {
            assert_eq!(term(&both, c, w), term(&chat_only, chat_only.scoring(Profile::Chat), w), "chat {w}");
            assert_eq!(term(&both, f, w), term(&formal_only, formal_only.scoring(Profile::Formal), w), "formal {w}");
        }
        assert_ne!(term(&both, c, "a"), term(&both, Scoring { lam: LAMBDA_CHAT, ..f }, "a"), "the two tables score a differently");
        assert_ne!(term(&both, c, "b"), term(&both, Scoring { lam: LAMBDA_CHAT, ..f }, "b"));
    }

    /// A table that is not exactly what the format and the model allow is `TriTable`, never read.
    #[test]
    fn bad_trigram_tables_are_refused() {
        let model = tiny();
        let good = tiny_tri(&model);
        assert!(Lm::parse(&model).unwrap().add_tri_for(Profile::Formal, good.clone()).is_ok());
        let patch = |at: usize, with: &[u8]| {
            let mut b = good.clone();
            b[at..at + with.len()].copy_from_slice(with);
            b
        };
        // Layout: head 60, key u64[3] at 60, total u64[3] at 84, off u32[4] at 108, next u32[4] at 124, count u32[4] at 140.
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("magic", patch(7, b"2")),
            ("V", patch(8, &5u32.to_le_bytes())),
            ("model hash", patch(20, &[0xAB])),
            ("D above 1", patch(12, &1.5f64.to_le_bytes())),
            ("D negative", patch(12, &(-0.1f64).to_le_bytes())),
            ("D NaN", patch(12, &f64::NAN.to_le_bytes())),
            ("D 0.5", patch(12, &0.5f64.to_le_bytes())),
            ("D 0.76", patch(12, &0.76f64.to_le_bytes())),
            ("short", good[..good.len() - 4].to_vec()),
            ("trailing byte", [good.as_slice(), &[0]].concat()),
            ("header only", good[..60].to_vec()),
            ("empty", vec![]),
            ("keys not ascending", patch(60, &9u64.to_le_bytes())),
            ("key out of range", patch(76, &16u64.to_le_bytes())),
            ("zero total", patch(84, &0u64.to_le_bytes())),
            ("counts above the total", patch(84, &3u64.to_le_bytes())), // context 0 keeps 3 + 1
            ("first offset", patch(108, &1u32.to_le_bytes())),
            ("last offset", patch(120, &3u32.to_le_bytes())),
            ("offsets decrease", patch(112, &4u32.to_le_bytes())),
            ("next id out of range", patch(124, &4u32.to_le_bytes())),
            ("next ids not ascending", patch(124, &3u32.to_le_bytes())),
        ];
        for (name, b) in cases {
            assert_eq!(Lm::parse(&model).unwrap().add_tri_for(Profile::Formal, b).err(), Some(LmError::TriTable), "{name}");
        }
        // Another model with the same V.
        let mut other = model.clone();
        other[20] ^= 1;
        assert_eq!(Lm::parse(&other).unwrap().add_tri_for(Profile::Formal, good).err(), Some(LmError::TriTable));
    }

    /// docs/spec/decoder.md §3.5: `load_opts` maps `trigram.sjt3` (the source kind is checked, not only the result), the mapped
    /// table scores exactly like the same bytes in memory, and a file that is empty, cut short or has a bad magic is `TriTable` through the mapping.
    #[test]
    fn load_opts_maps_the_trigram_table() {
        let dir = std::env::temp_dir().join(format!("shanjie-lm-mmap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (m, t) = (dir.join("tiny.sjlm"), dir.join("trigram.sjt3"));
        let model = tiny();
        let good = tiny_tri(&model);
        std::fs::write(&m, &model).unwrap();
        let _ = std::fs::remove_file(&t);
        assert_eq!(Lm::load_opts(&m, false, true, &[Profile::Formal]).unwrap().tri_is_mapped(Profile::Formal), None, "no file: no table");
        std::fs::write(&t, &good).unwrap();
        let mapped = Lm::load_opts(&m, false, true, &[Profile::Formal]).unwrap();
        assert_eq!(mapped.tri_is_mapped(Profile::Formal), Some(true), "load_opts must map the table, not read it");
        assert_eq!(Lm::load_opts(&m, false, true, &[]).unwrap().tri_is_mapped(Profile::Formal), None, "--no-tri: not read");
        assert_eq!(Lm::load_opts(&m, false, true, &[Profile::Chat]).unwrap().tri_is_mapped(Profile::Formal), None, "only the named profile's file is read");
        let tc = dir.join("trigram-chat.sjt3");
        std::fs::write(&tc, &good).unwrap();
        let chat = Lm::load_opts(&m, false, true, &[Profile::Chat]).unwrap();
        assert_eq!((chat.tri_is_mapped(Profile::Chat), chat.tri_is_mapped(Profile::Formal)), (Some(true), None), "chat maps trigram-chat.sjt3 only");
        drop(chat);
        std::fs::remove_file(&tc).unwrap();
        let mut mem = Lm::parse(&model).unwrap();
        mem.add_tri_for(Profile::Formal, good.clone()).unwrap();
        assert_eq!(mem.tri_is_mapped(Profile::Formal), Some(false));
        assert_eq!(mapped.tri_tag(Profile::Formal), mem.tri_tag(Profile::Formal));
        let cfg = Scoring { lam: 0.5, profile: Some(Profile::Formal) };
        for u in [None, Some("<s>"), Some("a"), Some("b")] {
            for v in ["<s>", "a", "b"] {
                for w in ["a", "b", "<s>"] {
                    assert_eq!(mapped.word3(cfg, u, v, w, -1.0).to_bits(), mem.word3(cfg, u, v, w, -1.0).to_bits(), "{u:?} {v} {w}");
                }
                assert_eq!(mapped.eos3(cfg, u, v).to_bits(), mem.eos3(cfg, u, v).to_bits(), "eos {u:?} {v}");
            }
        }
        drop(mapped); // the loop below rewrites the file in place: nothing may still map it
        let mut bad_magic = good.clone();
        bad_magic[7] = b'2';
        for (name, bytes) in [("empty", vec![]), ("truncated", good[..good.len() - 4].to_vec()), ("bad magic", bad_magic)] {
            std::fs::write(&t, &bytes).unwrap();
            assert_eq!(Lm::load_opts(&m, false, true, &[Profile::Formal]).err(), Some(LmError::TriTable), "{name}");
        }
        std::fs::remove_file(&t).unwrap();
        // The symlink steps are Unix only (docs/spec/windows-tip.md §2.6); the directory step below runs everywhere.
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("nowhere"), &t).unwrap();
        #[cfg(unix)]
        assert_eq!(Lm::load_opts(&m, false, true, &[Profile::Formal]).err(), Some(LmError::TriTable), "dangling symlink");
        #[cfg(unix)]
        std::fs::remove_file(&t).unwrap();
        std::fs::create_dir(&t).unwrap();
        assert_eq!(Lm::load_opts(&m, false, true, &[Profile::Formal]).err(), Some(LmError::TriTable), "directory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The words of the n-best of one typed syllable with their fuzzy markers: (word, delta, fuzzy), best path first.
    fn marked(lex_text: &str, demote: &str, syl: &str, flags: u32) -> Vec<(String, f64, bool)> {
        let lm = Lm::parse(&tiny()).unwrap();
        let lex = Arc::new(Lexicon::parse(lex_text).unwrap());
        let capped = CappedLexicon::new(lex, "", &lm, Some(&Demote::parse(demote).unwrap())).unwrap();
        decode_from_fuzzy_scored(&capped, &[syl.to_string()], &lm, Profile::Chat, 64, "<s>", true, flags, crate::fuzzy::DELTA_SOUND, None, None)
            .unwrap()
            .into_iter()
            .map(|(_, ws)| (ws[0].0.to_string(), ws[0].2, ws[0].4))
            .collect()
    }

    /// docs/spec/decoder.md §6.5, the marker. (a) A word of the typed reading is no fuzzy word whatever its demotion: here the demotion is
    /// exactly the sound penalty (2.5), so a marker inferred from the delta would take it for one. (c) The same word under the fuzzy-sound
    /// alternative reading is one (and carries that same delta).
    #[test]
    fn marker_a_typed_reading_word_with_the_sound_penalty_as_its_demotion_is_not_fuzzy_and_a_sound_alternative_is() {
        assert_eq!(crate::fuzzy::DELTA_SOUND, 2.5, "premise: the demotion below equals the sound penalty");
        let v = marked("ㄓ a -1.0\nㄗ b -1.0\n", "ㄓ\ta\t2.5\treading\tt\n", "ㄓ", 0b0010);
        let get = |w: &str| v.iter().find(|x| x.0 == w).unwrap_or_else(|| panic!("no path {w}: {v:?}")).clone();
        assert_eq!(get("a"), ("a".to_string(), 2.5, false), "(a) demoted, typed reading");
        assert_eq!(get("b"), ("b".to_string(), 2.5, true), "(c) the sound alternative");
    }

    /// docs/spec/decoder.md §6.5 (b): a word read through the adjacent-key alternative of a syllable the lexicon lacks (it too carries a penalty, 2) is
    /// no fuzzy word, with the sound pairs on or off.
    #[test]
    fn marker_an_adjacent_key_word_is_not_fuzzy() {
        for flags in [0b10000, 0b11111] {
            let v = marked("ㄉ b -1.0\n", "", "ㄅ", flags);
            assert_eq!(v, [("b".to_string(), crate::fuzzy::DELTA_ADJACENT, false)], "flags {flags}");
        }
    }

    /// The decoder's tolerant words (`CappedLexicon::sources`) and the candidate window's (`Lexicon::tolerant_words`) come
    /// from one function. Here fourteen words stand under the alternative ㄓ of the typed ㄗ (and one, the typed reading's own, under ㄗ):
    /// the window lists the fourteen, best first, and the decoder takes the same words in the same order up to its `PER_KEY` cap; the
    /// typed reading's word is in neither.
    #[test]
    fn the_decoder_and_the_window_list_the_same_tolerant_words() {
        let chars: Vec<char> = (0..14).map(|i| char::from_u32(0x4e00 + i).unwrap()).collect();
        let mut text: String = chars.iter().enumerate().map(|(i, c)| format!("ㄓ {c} -{}\n", 1.0 + i as f64 / 10.0)).collect();
        text.push_str("ㄗ 乙 -1.0\nㄓ 乙 -1.5\n");
        let lm = Lm::parse(&tiny()).unwrap();
        let lex = Arc::new(Lexicon::parse(&text).unwrap());
        let capped = CappedLexicon::new(lex.clone(), "", &lm, None).unwrap();
        let syls = vec!["ㄗ".to_string()];
        let window: Vec<&str> = lex.tolerant_words(&syls, 0b0010, &[]).into_iter().map(|(w, _)| w).collect();
        assert_eq!(window.len(), 14, "the window lists every tolerant word: {window:?}");
        assert!(!window.contains(&"乙"), "a word of the typed reading is not a tolerant one");
        let picked: Vec<&str> = capped
            .sources(&lex.ids(&syls), &syls, 0b0010, crate::fuzzy::DELTA_SOUND, None)
            .iter()
            .flat_map(|src| src.picked.iter().map(|&p| capped.word_of(capped.cent(p))))
            .collect();
        assert_eq!(picked, window[..PER_KEY], "the decoder takes the window's best PER_KEY, in the same order");
    }

    /// The pool rule on hand-made n-bests: a fuzzy first path is a skip; otherwise the first `topk` paths without a fuzzy word, in order.
    #[test]
    fn rerank_pool_takes_the_first_non_fuzzy_paths_and_skips_a_fuzzy_first() {
        let path = |f: bool| (0.0, vec![("x", 0.0, 0.0, 1, false, None, false), ("y", 0.0, 0.0, 1, f, None, false)]);
        let nb = |fz: &[bool]| fz.iter().map(|&f| path(f)).collect::<Vec<Scored>>();
        assert_eq!(rerank_pool(&nb(&[false, true, false, false, true, false]), 3), Some(vec![0, 2, 3]));
        assert_eq!(rerank_pool(&nb(&[false, true, false]), 8), Some(vec![0, 2]), "fewer than topk: all of them");
        assert_eq!(rerank_pool(&nb(&[true, false, false]), 8), None, "fuzzy first: no rerank");
        assert_eq!(rerank_pool(&nb(&[false, false, false, false]), 2), Some(vec![0, 1]));
        assert_eq!(rerank_pool(&[], 8), None);
        assert_eq!(rerank_pool(&nb(&[false, false]), 0), None, "topk 0: no rerank, not an empty pool");
    }

    fn tiny_kn(model: &[u8]) -> Vec<u8> {
        let mut b = KN_MAGIC.to_vec();
        b.extend(4u32.to_le_bytes());
        b.extend(crate::eval::sha256(model));
        b.extend(1u32.to_le_bytes()); // theta
        b.extend(0.5f64.to_le_bytes()); // beta
        b.extend(5u64.to_le_bytes()); // sum of N' for ids 2..4: (1 + 1) + (2 + 1) = 5
        for n in [0u32, 0, 1, 2] {
            b.extend(n.to_le_bytes());
        }
        b
    }

    #[test]
    fn load_opts_maps_all_ngram_files() {
        let dir = std::env::temp_dir().join(format!("shanjie-lm-all-mmap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m = dir.join("bigram.sjlm");
        let c = dir.join("classes.sjc");
        let k = dir.join("kn.sjkn");
        let tf = dir.join("trigram.sjt3");
        let tc = dir.join("trigram-chat.sjt3");

        let model = tiny();
        let classes = tiny_classes(&model);
        let kn = tiny_kn(&model);
        let tri_f = tiny_tri(&model);
        let tri_c = tri_bytes(&model, 0.75, &[((0, 0), 6, &[(3, 6)])]);

        std::fs::write(&m, &model).unwrap();
        std::fs::write(&c, &classes).unwrap();
        std::fs::write(&k, &kn).unwrap();
        std::fs::write(&tf, &tri_f).unwrap();
        std::fs::write(&tc, &tri_c).unwrap();

        let lm = Lm::load_opts(&m, true, true, &[Profile::Chat, Profile::Formal]).unwrap();
        assert!(lm.is_mapped(), "bigram.sjlm must be mapped");
        assert_eq!(lm.classes_is_mapped(), Some(true), "classes.sjc must be mapped");
        assert_eq!(lm.kn_is_mapped(), Some(true), "kn.sjkn must be mapped");
        assert_eq!(lm.tri_is_mapped(Profile::Formal), Some(true), "trigram.sjt3 must be mapped");
        assert_eq!(lm.tri_is_mapped(Profile::Chat), Some(true), "trigram-chat.sjt3 must be mapped");
        assert_eq!(lm.identity().1, 4 + 1, "identity().1 must stay V + 1");

        let mut mem = Lm::parse_with_classes(&model, &classes).unwrap();
        mem.add_kn(&kn).unwrap();
        mem.add_tri_for(Profile::Formal, tri_f).unwrap();
        mem.add_tri_for(Profile::Chat, tri_c).unwrap();
        assert!(!mem.is_mapped());
        assert_eq!(mem.classes_is_mapped(), Some(false));
        assert_eq!(mem.kn_is_mapped(), Some(false));
        assert_eq!(mem.tri_is_mapped(Profile::Formal), Some(false));
        assert_eq!(mem.tri_is_mapped(Profile::Chat), Some(false));

        assert_eq!(lm.sha256(), mem.sha256());
        assert_eq!(lm.identity(), mem.identity());
        assert_eq!(lm.kn_sha256(), mem.kn_sha256());
        assert_eq!(lm.kn_tag(Profile::Chat), mem.kn_tag(Profile::Chat));
        assert_eq!(lm.kn_tag(Profile::Formal), mem.kn_tag(Profile::Formal));
        assert_eq!(lm.tri_tag(Profile::Chat), mem.tri_tag(Profile::Chat));
        assert_eq!(lm.tri_tag(Profile::Formal), mem.tri_tag(Profile::Formal));
        for w in ["<s>", "</s>", "a", "b", "zzz"] {
            assert_eq!(lm.word_id(w), mem.word_id(w));
            assert_eq!(lm.count(w), mem.count(w));
            let s1: Vec<u32> = lm.successor_ids(w).iter().collect();
            let s2: Vec<u32> = mem.successor_ids(w).iter().collect();
            assert_eq!(s1, s2);
        }
        for profile in [Profile::Chat, Profile::Formal] {
            let cfg = lm.scoring(profile);
            for u in [None, Some("<s>"), Some("a"), Some("b")] {
                for v in ["<s>", "a", "b", "zzz"] {
                    for w in ["a", "b", "<s>", "</s>", "zzz"] {
                        assert_eq!(lm.has_bigram(v, w), mem.has_bigram(v, w));
                        assert_eq!(lm.prob(v, w, 0.1).to_bits(), mem.prob(v, w, 0.1).to_bits());
                        assert_eq!(lm.word(0.5, v, w, -1.0).to_bits(), mem.word(0.5, v, w, -1.0).to_bits());
                        assert_eq!(lm.word3(cfg, u, v, w, -1.0).to_bits(), mem.word3(cfg, u, v, w, -1.0).to_bits());
                    }
                    assert_eq!(lm.eos(0.5, v).to_bits(), mem.eos(0.5, v).to_bits());
                    assert_eq!(lm.eos3(cfg, u, v).to_bits(), mem.eos3(cfg, u, v).to_bits());
                }
            }
        }
        drop(lm);
        drop(mem);

        // Error priority checks: remove side files cleanly first.
        let _ = std::fs::remove_file(&tf);
        let _ = std::fs::remove_file(&tc);
        let _ = std::fs::remove_file(&k);

        // 0-byte .sjlm without classes -> Format; 0-byte .sjlm + classes == true + missing classes.sjc -> Io.
        std::fs::write(&m, []).unwrap();
        assert_eq!(Lm::load_opts(&m, false, false, &[]).err(), Some(LmError::Format), "0-byte model without classes");
        assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Format), "0-byte model with classes present");
        std::fs::remove_file(&c).unwrap();
        assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Io), "0-byte model + classes == true + missing classes.sjc");

        // Truncated and bad-magic .sjlm -> Format.
        std::fs::write(&m, &model[..model.len() - 1]).unwrap();
        assert_eq!(Lm::load_opts(&m, false, false, &[]).err(), Some(LmError::Format), "truncated model");
        let mut bad_magic = model.clone();
        bad_magic[7] = b'2';
        std::fs::write(&m, &bad_magic).unwrap();
        assert_eq!(Lm::load_opts(&m, false, false, &[]).err(), Some(LmError::Format), "bad magic model");

        // Restore valid .sjlm: missing classes.sjc -> Io, 0-byte classes.sjc -> Format.
        std::fs::write(&m, &model).unwrap();
        assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Io), "missing classes.sjc");
        std::fs::write(&c, []).unwrap();
        assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Format), "0-byte classes.sjc");

        // Restore valid classes.sjc: 0-byte kn.sjkn -> KnSide.
        std::fs::write(&c, &classes).unwrap();
        std::fs::write(&k, []).unwrap();
        assert_eq!(Lm::load_opts(&m, true, true, &[]).err(), Some(LmError::KnSide), "0-byte kn.sjkn");
        std::fs::remove_file(&k).unwrap();

        // Directory paths for kn.sjkn -> KnSide, classes.sjc -> Io, model -> Io.
        std::fs::create_dir(&k).unwrap();
        assert_eq!(Lm::load_opts(&m, true, true, &[]).err(), Some(LmError::KnSide), "directory kn.sjkn");
        std::fs::remove_dir(&k).unwrap();

        std::fs::remove_file(&c).unwrap();
        std::fs::create_dir(&c).unwrap();
        assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Io), "directory classes.sjc");
        std::fs::remove_dir(&c).unwrap();

        std::fs::remove_file(&m).unwrap();
        std::fs::create_dir(&m).unwrap();
        assert_eq!(Lm::load_opts(&m, false, false, &[]).err(), Some(LmError::Io), "directory model");
        std::fs::remove_dir(&m).unwrap();

        #[cfg(unix)]
        {
            let mkfifo = |p: &Path| {
                assert!(std::process::Command::new("mkfifo").arg(p).status().unwrap().success(), "mkfifo");
            };

            // Dangling symlink and FIFO for model -> Io.
            std::os::unix::fs::symlink(dir.join("missing.sjlm"), &m).unwrap();
            assert_eq!(Lm::load_opts(&m, false, false, &[]).err(), Some(LmError::Io), "dangling symlink model");
            std::fs::remove_file(&m).unwrap();
            mkfifo(&m);
            assert_eq!(Lm::load_opts(&m, false, false, &[]).err(), Some(LmError::Io), "FIFO model");
            std::fs::remove_file(&m).unwrap();

            // Dangling symlink and FIFO for classes.sjc -> Io.
            std::fs::write(&m, &model).unwrap();
            std::os::unix::fs::symlink(dir.join("missing.sjc"), &c).unwrap();
            assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Io), "dangling symlink classes.sjc");
            std::fs::remove_file(&c).unwrap();
            mkfifo(&c);
            assert_eq!(Lm::load_opts(&m, true, false, &[]).err(), Some(LmError::Io), "FIFO classes.sjc");
            std::fs::remove_file(&c).unwrap();

            // Dangling symlink and FIFO for kn.sjkn -> KnSide.
            std::fs::write(&c, &classes).unwrap();
            std::os::unix::fs::symlink(dir.join("missing.sjkn"), &k).unwrap();
            assert_eq!(Lm::load_opts(&m, true, true, &[]).err(), Some(LmError::KnSide), "dangling symlink kn.sjkn");
            std::fs::remove_file(&k).unwrap();
            mkfifo(&k);
            assert_eq!(Lm::load_opts(&m, true, true, &[]).err(), Some(LmError::KnSide), "FIFO kn.sjkn");
            std::fs::remove_file(&k).unwrap();
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn malformed_header_huge_vocab_returns_format_without_oom() {
        let mut buf = b"SJLM0001".to_vec();
        buf.extend(u32::MAX.to_le_bytes());
        buf.extend(1u64.to_le_bytes());
        buf.extend(0u64.to_le_bytes());
        buf.extend(0.75f64.to_le_bytes());
        assert_eq!(buf.len(), 36);
        assert_eq!(Lm::parse(&buf).err(), Some(LmError::Format));
    }

    #[test]
    fn le_u32_slice_bounds_and_search() {
        let empty = LeU32Slice(&[]);
        assert_eq!(empty.len(), 0);
        assert!(empty.is_empty());
        assert_eq!(empty.get(0), None);
        assert_eq!(empty.get(usize::MAX / 4), None);
        assert_eq!(empty.get(usize::MAX), None);
        assert_eq!(empty.binary_search(&10), Err(0));
        assert_eq!(empty.iter().collect::<Vec<_>>(), Vec::<u32>::new());

        let mut bytes = Vec::new();
        for x in [2u32, 5, 9, 14] {
            bytes.extend(x.to_le_bytes());
        }
        let s = LeU32Slice(&bytes);
        assert_eq!(s.len(), 4);
        assert!(!s.is_empty());
        assert_eq!(s.get(0), Some(2));
        assert_eq!(s.get(1), Some(5));
        assert_eq!(s.get(2), Some(9));
        assert_eq!(s.get(3), Some(14));
        assert_eq!(s.get(4), None);
        assert_eq!(s.get(usize::MAX / 4), None);
        assert_eq!(s.get(usize::MAX), None);
        assert_eq!(s.binary_search(&1), Err(0));
        assert_eq!(s.binary_search(&2), Ok(0));
        assert_eq!(s.binary_search(&6), Err(2));
        assert_eq!(s.binary_search(&9), Ok(2));
        assert_eq!(s.binary_search(&14), Ok(3));
        assert_eq!(s.binary_search(&20), Err(4));
        assert_eq!(s.iter().collect::<Vec<_>>(), vec![2, 5, 9, 14]);
    }
    // ---- ITEM-F4 / ITEM-G1: the engine's capped lexicon (a capped core from the files' words as bits, the pack layer capped over it) against `with_packs` (the text) ----

    fn ones(bits: &[u64]) -> u32 {
        bits.iter().map(|b| b.count_ones()).sum()
    }

    /// What the two capped lexicons answer, the scores bit for bit: every reading's capped entries and each word's demotion and forced mark, the colloquial
    /// readings' words with the switch on, the lists `readings` gives, the forced words and `is_overlay_only` of every word. The two are laid out differently
    /// (the layered one keeps its pack entries apart from the core's), so entry positions are not compared, only what is asked of them.
    fn assert_same_capped(a: &CappedLexicon, b: &CappedLexicon, lm: &Lm, what: &str) {
        let keys: Vec<Vec<String>> = (0..a.base().reading_count()).map(|r| a.base().reading_syllables(r).into_iter().map(String::from).collect()).collect();
        let mut words: HashSet<String> = HashSet::new();
        for k in &keys {
            let bits = |c: &CappedLexicon| c.entries(k).into_iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>();
            assert_eq!(bits(a), bits(b), "{what}: capped entries of {k:?}");
            for (w, _) in a.entries(k) {
                let d = |c: &CappedLexicon| c.best_lp_delta(k, w).map(|(s, d)| (s.to_bits(), d.to_bits()));
                assert_eq!((d(a), a.is_pack(w)), (d(b), b.is_pack(w)), "{what}: demotion or forced mark of {w} under {k:?}");
                words.insert(w.to_string());
            }
        }
        // The colloquial rows are capped like any other word: asked for with the switch on, under every reading that has one.
        for k in &keys {
            for (w, _) in a.base().entries_with(k, true) {
                let d = |c: &CappedLexicon| c.best_lp_delta_with(k, w, true).map(|(s, d)| (s.to_bits(), d.to_bits()));
                assert_eq!(d(a), d(b), "{what}: colloquial-switch score of {w} under {k:?}");
                words.insert(w.to_string());
            }
        }
        assert_eq!(a.packs.iter().map(|&(o, l)| a.base().str_at(o, l)).collect::<Vec<_>>(), b.packs.iter().map(|&(o, l)| b.base().str_at(o, l)).collect::<Vec<_>>(), "{what}: forced words");
        for w in &words {
            assert_eq!(a.base().is_overlay_only(w), b.base().is_overlay_only(w), "{what}: is_overlay_only of {w}");
        }
        let list = |c: &CappedLexicon| c.readings(lm).map(|(k, v)| (k.join("-"), v.into_iter().map(|(w, s)| (w.to_string(), s.to_bits())).collect::<Vec<_>>())).collect::<HashMap<_, _>>();
        assert_eq!(list(a), list(b), "{what}: readings()");
    }

    /// A small lexicon with the cases the shipped data has none of: a word only a colloquial row has (no index), a pack word the model never saw, a word of the
    /// core that a pack row has too, and overlay files with `\r\n` line ends and a two-field row whose word is its last field (so a `\r` left on it would hide
    /// the word). The one-text lexicon with the packs' rows in it (`with_packs`) and the core's lexicon with the packs' rows as a layer, capped from the files'
    /// words as bits (`capped_core_streamed`) and by `layered`, answer alike. (The packs may not hold a colloquial row: `pack_layer.rs`.)
    #[test]
    fn word_masks_equal_the_text_on_colloquial_words_and_crlf_files() {
        let c = crate::tone3::COLLOQ_TAG;
        let base = "x a -0.1\ny b -0.1\nx-y ab -0.2\nz c -0.1\n";
        let overlay = vec![format!("y-x\tab\t-0.1\t0"), format!("x\t只\t-0.1\t{c}"), format!("y\ta\t-0.3\t{c}")];
        let names = vec!["x\t名\t-0.5\t0".to_string(), "z\tc".to_string()];
        let oov = vec!["x\t占\t-0.5\tacg-oov".to_string(), "y\t站\t-0.5\tacg".to_string()];
        let other = vec!["y\t甲\t-0.5\t0".to_string(), "x\tb\t-0.05\t0".to_string()];
        let text = |ls: &[String]| ls.iter().map(|l| format!("{l}\n")).collect::<String>();
        // The lexicon takes the rows (a two-field line is no overlay row); the capping reads the files.
        let rows = |ls: &[String]| text(&ls.iter().filter(|l| l.split('\t').count() == 4).cloned().collect::<Vec<_>>());
        let core_builder = || {
            let mut b = crate::Builder::default();
            b.feed_base(base);
            b.feed_overlay(&rows(&overlay), crate::OverlayLayer::Overlay);
            b.feed_overlay(&rows(&names), crate::OverlayLayer::Names);
            b
        };
        let mut one = core_builder();
        one.feed_overlay(&text(&oov), crate::OverlayLayer::PackOov);
        one.feed_overlay(&text(&other), crate::OverlayLayer::PackOther);
        let one = Arc::new(one.finish(None, crate::apply_variant_order).unwrap());
        let core = core_builder().finish(None, crate::apply_variant_order).unwrap();
        let (pack_rows, oov_rows) = (text(&oov) + &text(&other), text(&oov));
        let layered = Arc::new(core.with_layer_exempt(&pack_rows, oov_rows.len()).unwrap());
        assert!(layered.find_wix("只").is_none() && layered.find_wix("占").is_some(), "premise: a colloquial-only word has no index, a pack word has one");

        let lm = Lm::parse(&tiny()).unwrap();
        let overlay_text = text(&overlay) + &text(&names) + &pack_rows;
        let old = CappedLexicon::with_packs(one.clone(), &overlay_text, &oov_rows, &lm, None).unwrap();
        let dir = std::env::temp_dir().join(format!("shanjie-wordmasks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let crlf = |ls: &[String]| ls.iter().map(|l| format!("{l}\r\n")).collect::<String>();
        std::fs::write(dir.join("overlay-add.tsv"), crlf(&overlay)).unwrap();
        std::fs::write(dir.join("names-add.tsv"), crlf(&names)).unwrap();
        let capped_core = crate::engine::capped_core_streamed(&core, &dir, &lm, None);
        let _ = std::fs::remove_dir_all(&dir);
        let new = CappedLexicon::layered(layered.clone(), Arc::new(capped_core.unwrap()), &lm, None).unwrap();
        assert_same_capped(&old, &new, &lm, "colloquial words, crlf");
        // the cases are in play: the capping changed scores; the forced word is kept apart and the unseen pack word is not capped
        assert_ne!(old.core.ents.iter().map(|e| e.score.to_bits()).collect::<Vec<_>>(), (0..one.core_ents()).map(|p| one.core_ent(p).score.to_bits()).collect::<Vec<_>>(), "capped");
        // measured: the overlay words at entry positions (the words of the overlay, names and pack files, over every entry that holds one; the colloquial rows included)
        assert!(ones(&old.core.overlay_bits) == 12 && ones(&old.core.pack_bits) == 2, "overlay {} pack {}", ones(&old.core.overlay_bits), ones(&old.core.pack_bits));
        assert!(old.is_pack("占") && !old.is_pack("站") && new.is_pack("占") && !new.is_pack("站"));
        let rows_c = old.base.colloq_ranges().flatten().count();
        assert_eq!(rows_c, 2, "the colloquial entries: 只, a");
        // what the layer remembers of its rows: two words of the exempt packs (占, 站), four pack words in all (and 甲, b of the other pack), one forced
        let l = layered.layer.as_ref().unwrap();
        let flagged = |bit: u8| l.ents.iter().zip(&l.src).zip(&l.flags).filter(|((_, s), f)| **s == u32::MAX && **f & bit != 0).map(|((e, _), _)| layered.str_at(e.off, e.len)).collect::<HashSet<_>>().len();
        assert_eq!((flagged(crate::ROW_EXEMPT), flagged(crate::ROW_PACK), flagged(crate::ROW_FORCED)), (2, 4, 1));
        // a missing file is a failed load, not an empty set
        assert!(crate::engine::stream_capping_word_bits(&core, &dir).is_err());
    }
}
