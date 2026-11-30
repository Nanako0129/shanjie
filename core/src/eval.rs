//! Port of reference/proto/eval.py: rows, metrics, learning simulation, Python-compatible formatting.

use crate::*;

pub struct Row {
    pub ctx: String,
    pub sent: String,
    /// Confirmed reading (third column), used instead of to_syllables when present.
    pub reading: Option<Syls>,
}

/// `前文|句子[|讀音]` lines; blank and `#` lines skipped.
pub fn parse_rows(text: &str) -> Result<Vec<Row>, Error> {
    let mut rows = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (ctx, rest) = line
            .split_once('|')
            .ok_or(Error::MissingSeparator { line_len: line.chars().count() })?;
        let (sent, reading) = match rest.split_once('|') {
            Some((s, r)) => (s, Some(r.split_whitespace().map(String::from).collect())),
            None => (rest, None),
        };
        rows.push(Row { ctx: ctx.into(), sent: sent.into(), reading });
    }
    Ok(rows)
}

/// moedict: whitespace-separated sentences, empty context.
pub fn parse_moedict(text: &str) -> Vec<Row> {
    text.split_whitespace()
        .map(|s| Row { ctx: String::new(), sent: s.into(), reading: None })
        .collect()
}

/// Rows whose reading is unavailable are dropped (confirmed-reading rows always stay).
pub fn usable(lex: &Lexicon, rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter().filter(|r| r.reading.is_some() || lex.to_syllables(&r.sent).is_some()).collect()
}

/// The S0 char map. Lenient comparison applies it first, then the MOE variant table (`Lenient`).
pub fn char_map(s: &str) -> String {
    const FROM: &str = "她妳它牠嘗周臺裏";
    const TO: &str = "他你他他嚐週台裡";
    s.chars()
        .map(|c| FROM.chars().position(|f| f == c).map_or(c, |p| TO.chars().nth(p).unwrap()))
        .collect()
}

/// Lenient comparison (docs/spec/evaluation.md §1.3): `char_map`, then greedy left-to-right longest match over
/// eval/variants.tsv, replacing each variant with its canonical form. The table is already normalized
/// by tools/build_variants.py; loading does no conversion and rejects bad or duplicate lines.
pub struct Lenient {
    table: HashMap<String, String>,
    longest: usize,
}

impl Lenient {
    pub fn parse(text: &str) -> Result<Lenient, Error> {
        let mut table = HashMap::new();
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') {
                continue;
            }
            let bad = Error::BadVariants { line: i + 1 };
            let mut it = line.split('\t');
            let (Some(v), Some(c), None) = (it.next(), it.next(), it.next()) else { return Err(bad) };
            if v.is_empty() || c.is_empty() || table.insert(v.to_string(), c.to_string()).is_some() {
                return Err(bad);
            }
        }
        let longest = table.keys().map(|k| k.chars().count()).max().unwrap_or(0);
        Ok(Lenient { table, longest })
    }

    pub fn apply(&self, s: &str) -> String {
        let cs: Vec<char> = char_map(s).chars().collect();
        replace_longest(&self.table, self.longest, &cs).into_iter().collect()
    }
}

/// Greedy left-to-right longest match over `table` (keys up to `longest` chars), replacing each match with its value; the one
/// routine of `Lenient::apply` and `Forms::apply_checked`.
fn replace_longest(table: &HashMap<String, String>, longest: usize, cs: &[char]) -> Vec<char> {
    let (mut out, mut i) = (Vec::new(), 0);
    'outer: while i < cs.len() {
        for n in (1..=longest.min(cs.len() - i)).rev() {
            let key: String = cs[i..i + n].iter().collect();
            if let Some(c) = table.get(&key) {
                out.extend(c.chars());
                i += n;
                continue 'outer;
            }
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

/// The forms score's table (docs/spec/evaluation.md §3): dictionary-attested spellings, loaded only for `--forms-rowstats`
/// and kept apart from `Lenient` (never merged into it). `apply` runs after `Lenient::apply`: first the word pairs (greedy
/// longest match), then the single-character pairs, each only where that position's row syllable is in the pair's reading
/// condition. Every replacement has the same length, so positions never move. The table is normalized by tools/build_forms.py.
pub struct Forms {
    words: HashMap<String, String>,
    longest: usize,
    chars: HashMap<char, (char, Vec<String>)>,
}

impl Forms {
    pub fn parse(text: &str) -> Result<Forms, Error> {
        let (mut words, mut chars) = (HashMap::new(), HashMap::new());
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') {
                continue;
            }
            let bad = Error::BadForms { line: i + 1 };
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["word", v, c] if !v.is_empty() && v.chars().count() == c.chars().count() => {
                    if words.insert(v.to_string(), c.to_string()).is_some() {
                        return Err(bad);
                    }
                }
                ["char", x, y, conds] => {
                    let (mut xs, mut ys) = (x.chars(), y.chars());
                    let (Some(x), None, Some(y), None) = (xs.next(), xs.next(), ys.next(), ys.next()) else { return Err(bad) };
                    let conds: Vec<String> = conds.split(',').map(String::from).collect();
                    if conds.iter().any(|c| c.is_empty()) || chars.insert(x, (y, conds)).is_some() {
                        return Err(bad);
                    }
                }
                _ => return Err(bad),
            }
        }
        let longest = words.keys().map(|k| k.chars().count()).max().unwrap_or(0);
        Ok(Forms { words, longest, chars })
    }

    fn apply_chars(&self, cs: &[char], syls: &[String]) -> Vec<char> {
        cs.iter()
            .zip(syls)
            .map(|(c, s)| match self.chars.get(c) {
                Some((y, conds)) if conds.contains(s) => *y,
                _ => *c,
            })
            .collect()
    }

    /// `s` is already `Lenient::apply`'d. `syls` is the row's reading; when its length differs from `s`'s the single-character
    /// step is skipped (the word pairs still apply).
    pub fn apply(&self, s: &str, syls: &[String]) -> String {
        self.apply_checked(s, syls).0
    }

    /// `apply`, and whether the single-character step ran (it is skipped when the syllable count differs from the length).
    pub fn apply_checked(&self, s: &str, syls: &[String]) -> (String, bool) {
        let cs = replace_longest(&self.words, self.longest, &s.chars().collect::<Vec<_>>());
        let ran = cs.len() == syls.len();
        let cs = if ran { self.apply_chars(&cs, syls) } else { cs };
        (cs.into_iter().collect(), ran)
    }
}

impl Forms {
    /// forms-v2 (docs/spec/evaluation.md §3.6): adds the word pairs of `eval/forms-extra.tsv` to this table's. The two tables' pairs are one set,
    /// so the one longest-match pass sees both; the single-character pairs stay those of forms.tsv. A line is `word`, spelling, canonical
    /// form, reading, `a/b` counts and basis (six fields, spelling and canonical form of the same length); a spelling already in either table is an error
    /// (only the line number is reported).
    pub fn with_extra(mut self, text: &str) -> Result<Forms, Error> {
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') {
                continue;
            }
            let bad = Error::BadFormsExtra { line: i + 1 };
            let f: Vec<&str> = line.split('\t').collect();
            let counts_ok = |c: &str| c.split_once('/').is_some_and(|(a, b)| [a, b].iter().all(|x| !x.is_empty() && x.bytes().all(|d| d.is_ascii_digit())));
            match f.as_slice() {
                ["word", v, c, reading, counts, basis]
                    if !v.is_empty() && v.chars().count() == c.chars().count() && !reading.is_empty() && counts_ok(counts) && !basis.is_empty() =>
                {
                    if self.words.insert(v.to_string(), c.to_string()).is_some() {
                        return Err(bad);
                    }
                }
                _ => return Err(bad),
            }
        }
        self.longest = self.words.keys().map(|k| k.chars().count()).max().unwrap_or(0);
        Ok(self)
    }
}

/// The acceptable whole sentences of some rows (docs/spec/evaluation.md §3.7): `row TAB row-sha256 TAB sentence TAB basis`, a row may have several lines.
/// `check` ties the file to the rows it was written for.
pub struct Accept {
    rows: std::collections::BTreeMap<usize, (String, Vec<String>)>,
}

impl Accept {
    pub fn parse(text: &str) -> Result<Accept, Error> {
        let mut rows: std::collections::BTreeMap<usize, (String, Vec<String>)> = Default::default();
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') {
                continue;
            }
            let bad = Error::BadAccept { line: i + 1 };
            let f: Vec<&str> = line.split('\t').collect();
            let [row, sha, sent, basis] = f.as_slice() else { return Err(bad) };
            // Plain decimal digits, no sign and no leading zero, from 1.
            let row = (row.bytes().all(|b| b.is_ascii_digit()) && !row.starts_with('0')).then(|| row.parse::<usize>().ok()).flatten().ok_or(bad.clone())?;
            if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) || sent.is_empty() || basis.is_empty() {
                return Err(bad);
            }
            let e = rows.entry(row).or_insert_with(|| (sha.to_string(), Vec::new()));
            if e.0 != *sha || e.1.iter().any(|s| s == sent) {
                return Err(bad);
            }
            e.1.push(sent.to_string());
        }
        Ok(Accept { rows })
    }

    /// Every listed row exists in `rows` (the rows' original text, one per row) and hashes to the recorded SHA-256; otherwise the set changed.
    pub fn check(&self, rows: &[String]) -> Result<(), Error> {
        for (&row, (sha, _)) in &self.rows {
            if rows.get(row - 1).map(|r| sha256_hex(r.as_bytes())).as_deref() != Some(sha.as_str()) {
                return Err(Error::AcceptMismatch { row });
            }
        }
        Ok(())
    }

    /// The acceptable sentences of row `i` (0-based); empty for a row the file does not list.
    pub fn get(&self, i: usize) -> &[String] {
        self.rows.get(&(i + 1)).map_or(&[], |(_, s)| s.as_slice())
    }
}

/// judge-v2 for one row (docs/spec/evaluation.md §3.5): a candidate is right when, after the lenient comparison (L1) and the forms-v2 table (L2),
/// it equals the gold sentence or one of the row's acceptable sentences (L3), each put through the same L1 and L2 with the row's reading.
/// L1 alone is the first step of that chain: two sentences equal after L1 are equal after L2 too, so one comparison covers the three layers.
pub struct Judge2<'a> {
    forms: &'a Forms,
    len: &'a Lenient,
    syls: &'a [String],
    gold: String,
    accepted: Vec<String>,
}

impl<'a> Judge2<'a> {
    pub fn new(forms: &'a Forms, len: &'a Lenient, gold: &str, syls: &'a [String], accept: &[String]) -> Judge2<'a> {
        let l2 = |s: &str| forms.apply(&len.apply(s), syls);
        Judge2 { forms, len, syls, gold: l2(gold), accepted: accept.iter().map(|a| l2(a)).collect() }
    }

    pub fn ok(&self, cand: &str) -> bool {
        let c = self.forms.apply(&self.len.apply(cand), self.syls);
        c == self.gold || self.accepted.contains(&c)
    }
}

/// Python round(x, k) then repr(): exact decimal rounding, shortest round-trip, `1.0` not `1`.
pub fn pyround(x: f64, k: usize) -> String {
    let r: f64 = format!("{x:.k$}").parse().unwrap();
    let s = format!("{r}");
    if s.contains('.') { s } else { format!("{s}.0") }
}

pub struct Metrics {
    pub n: usize,
    pub sent_acc: f64,
    pub lenient_acc: f64,
    pub char_acc: f64,
    pub oracle: f64,
}

impl Metrics {
    /// repr() of the Python dict.
    pub fn repr(&self) -> String {
        format!(
            "{{'n': {}, 'sent_acc': {}, 'lenient_acc': {}, 'char_acc': {}, 'oracle@{BEAM}': {}}}",
            self.n,
            pyround(self.sent_acc, 3),
            pyround(self.lenient_acc, 3),
            pyround(self.char_acc, 4),
            pyround(self.oracle, 3)
        )
    }
}

pub fn row_syllables(lex: &Lexicon, r: &Row) -> Result<Syls, Error> {
    match &r.reading {
        Some(s) => Ok(s.clone()),
        None => lex.to_syllables(&r.sent).ok_or(Error::NoPath { len: r.sent.chars().count() }),
    }
}

/// Returns metrics and misses (truth, output). `on_decode` receives each decode duration.
pub fn evaluate(
    lex: &Lexicon,
    len: &Lenient,
    rows: &[Row],
    mut on_decode: impl FnMut(std::time::Duration),
) -> Result<(Metrics, Vec<(String, String)>), Error> {
    let (mut sent_ok, mut char_ok, mut chars, mut oracle, mut len_ok) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut misses = Vec::new();
    for r in rows {
        let syls = row_syllables(lex, r)?;
        let t = std::time::Instant::now();
        let nbest = decode(lex, &syls, &mut NoLearning)?;
        on_decode(t.elapsed());
        let texts: Vec<String> = nbest.iter().map(|(_, w)| w.concat()).collect();
        oracle += texts.contains(&r.sent) as usize;
        let out = &texts[0];
        sent_ok += (out == &r.sent) as usize;
        len_ok += (len.apply(out) == len.apply(&r.sent)) as usize;
        char_ok += out.chars().zip(r.sent.chars()).filter(|(a, b)| a == b).count();
        chars += r.sent.chars().count();
        if out != &r.sent {
            misses.push((r.sent.clone(), out.clone()));
        }
    }
    let n = rows.len();
    let f = |a: usize, b: usize| a as f64 / b as f64;
    Ok((
        Metrics { n, sent_acc: f(sent_ok, n), lenient_acc: f(len_ok, n), char_acc: f(char_ok, chars), oracle: f(oracle, n) },
        misses,
    ))
}

/// S1 path (beam 64): the `extra` line payload and the 1-based rows missed at @64.
pub fn s1_extra(lex: &Lexicon, rows: &[Row], oov_words: &[String]) -> Result<(String, String, Vec<usize>), Error> {
    let (mut o16, mut o64, mut oov_n, mut oov_ok, mut oov_o64) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut misses = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let nbest = decode_beam(lex, &row_syllables(lex, r)?, &mut NoLearning, BEAM_S1)?;
        let texts: Vec<String> = nbest.iter().map(|(_, w)| w.concat()).collect();
        let (h16, h64) = (texts.iter().take(16).any(|t| *t == r.sent), texts.contains(&r.sent));
        o16 += h16 as usize;
        o64 += h64 as usize;
        if !h64 {
            misses.push(i + 1);
        }
        if oov_words.iter().any(|w| r.sent.contains(w.as_str())) {
            oov_n += 1;
            oov_ok += (texts[0] == r.sent) as usize;
            oov_o64 += h64 as usize;
        }
    }
    let f = |a: usize, b: usize| if b == 0 { 0.0 } else { a as f64 / b as f64 };
    let n = rows.len();
    Ok((
        format!(
            "{{'oracle@16': {}, 'oracle@64': {}, 'oov_n': {oov_n}, 'oov_sent_acc': {}, 'oov_oracle@64': {}}}",
            pyround(f(o16, n), 3),
            pyround(f(o64, n), 3),
            pyround(f(oov_ok, oov_n), 3),
            pyround(f(oov_o64, oov_n), 3)
        ),
        format!("   counts: oracle@16 {o16}/{n}, oracle@64 {o64}/{n}, oov_sent_acc {oov_ok}/{oov_n}, oov_oracle@64 {oov_o64}/{oov_n}"),
        misses,
    ))
}

/// `## 讀音檢查` payload: (rows with a confirmed reading, rows where to_syllables disagrees).
pub fn check_readings(lex: &Lexicon, rows: &[Row]) -> (usize, usize) {
    let with: Vec<&Row> = rows.iter().filter(|r| r.reading.is_some()).collect();
    let bad = with.iter().filter(|r| lex.to_syllables(&r.sent) != r.reading).count();
    (with.len(), bad)
}

const LEARN_CASES: [(&str, &[&str], &[&str]); 3] = [
    ("蛋糕你嚐嚐看", &["輸入法常常選錯字", "他常常遲到", "我們常常見面"], &["蛋糕你嚐嚐", "湯你嚐嚐"]),
    ("下週是期中考", &["其中一個沒來", "我們在其中找到答案"], &["期中報告明天交", "下週是期中考"]),
    ("大家有異議嗎", &["這件事很有意義", "人生的意義"], &["你有異議嗎", "大家有異議嗎"]),
];

fn pad_right(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(s.chars().count())))
}
fn pad_left(s: &str, w: usize) -> String {
    format!("{}{s}", " ".repeat(w.saturating_sub(s.chars().count())))
}

fn top_text(lex: &Lexicon, s: &str, l: &mut dyn Learner) -> Result<Vec<String>, Error> {
    let syls = lex.to_syllables(s).ok_or(Error::NoPath { len: s.chars().count() })?;
    Ok(decode(lex, &syls, l)?.swap_remove(0).1)
}

pub fn simulate(lex: &Lexicon) -> Result<String, Error> {
    let mut o = String::from("\n## 學習模擬：在情境 A 改選冷門詞一次（或三次）後，其他句子的正確率\n");
    o += &format!("{}{}{}{}\n", pad_right("策略", 14), pad_left("改選次數", 6), pad_left("常用詞句", 10), pad_left("冷門詞句", 10));
    for times in [1, 3] {
        for name in ["NoLearning", "GlobalBoost", "ContextKeyed", "Promotion"] {
            let (mut good, mut bad, mut good_n, mut bad_n) = (0, 0, 0, 0);
            for (teach, commons, rares) in LEARN_CASES {
                let mut l: Box<dyn Learner + '_> = match name {
                    "NoLearning" => Box::new(NoLearning),
                    "GlobalBoost" => Box::new(GlobalBoost::new(lex)),
                    "ContextKeyed" => Box::new(ContextKeyed::new(lex)),
                    _ => Box::new(Promotion::new(lex)),
                };
                let words = lex.segment_words(teach).ok_or(Error::NoPath { len: teach.chars().count() })?;
                for _ in 0..times {
                    let out_words = top_text(lex, teach, l.as_mut())?;
                    for (i, (w, syls)) in words.iter().enumerate() {
                        if !out_words.contains(w) {
                            let prev = if i > 0 { words[i - 1].0.as_str() } else { "<s>" };
                            l.observe(prev, syls, w);
                        }
                    }
                }
                for s in commons {
                    good += (top_text(lex, s, l.as_mut())?.concat() == *s) as usize;
                    good_n += 1;
                }
                for s in rares {
                    bad += (top_text(lex, s, l.as_mut())?.concat() == *s) as usize;
                    bad_n += 1;
                }
            }
            o += &format!(
                "{}{}{}{}\n",
                pad_right(name, 14),
                pad_left(&times.to_string(), 6),
                format!("{}/{}", pad_left(&good.to_string(), 7), pad_right(&good_n.to_string(), 4)),
                format!("{}/{}", pad_left(&bad.to_string(), 7), pad_right(&bad_n.to_string(), 4)),
            );
        }
    }
    Ok(o)
}

/// SHA-256 as lowercase hex (FIPS 180-4); the workspace has no hashing crate.
pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (FIPS 180-4), the 32 bytes.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    sha256_zeroed(data, 0..0)
}

/// SHA-256 of `data` with the bytes at `zero` read as zeros, without copying `data`: the content hash of a `lexicon-core.sjlx` (its hash
/// field zeroed; docs/spec/lexicon-binary.md §3).
pub(crate) fn sha256_zeroed(data: &[u8], zero: std::ops::Range<usize>) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    // Whole blocks are read in place (the language model is 80 MB: no copy); only the padded tail is built.
    let full = data.len() / 64 * 64;
    let mut tail = data[full..].to_vec();
    if zero.start < data.len() && full < zero.end {
        tail[zero.start.max(full) - full..zero.end.min(data.len()) - full].fill(0);
    }
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    let mut copy = [0u8; 64];
    for (bi, block) in data[..full].chunks_exact(64).chain(tail.chunks_exact(64)).enumerate() {
        // A whole block that overlaps `zero` is hashed from a copy with those bytes cleared (the tail's bytes were cleared above).
        let (at, end) = (bi * 64, bi * 64 + 64);
        let block = if bi * 64 < full && zero.start < end && at < zero.end {
            copy.copy_from_slice(block);
            copy[zero.start.max(at) - at..zero.end.min(end) - at].fill(0);
            &copy[..]
        } else {
            block
        };
        let mut w = [0u32; 64];
        for (i, c) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let t2 = s0.wrapping_add((v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]));
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for (o, x) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&x.to_be_bytes());
    }
    out
}
