//! Helpers `shanjie-eval` and `shanjie-replay` share: the repo root, the lenient table and the rowstats writer
//! (docs/spec/evaluation.md §2.1). Moved out of cli/src/main.rs unchanged, so the eval output bytes stay what they were.
use core::eval::{sha256_hex, Accept, Forms, Lenient};
use core::Syls;
use std::fs;
use std::path::{Path, PathBuf};

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// S2v lenient table: SHANJIE_VARIANTS if set, else the repo's eval/variants.tsv; missing or bad is an error.
/// The summary-line mark of the checkout's word-boost table at the default value (`+wb:<first 8 hex of data/lexicon/word-boost.tsv>`,
/// docs/spec/decoder.md §4.8), "" without the file: the tests that pin a default tag build it with this, so a new row in the table moves no pin.
pub fn word_boost_mark() -> String {
    fs::read(root().join("data/lexicon/word-boost.tsv")).map_or(String::new(), |b| format!("+wb:{}", &sha256_hex(&b)[..8]))
}

pub fn load_lenient() -> Result<Lenient, String> {
    // An empty value counts as unset, same as the Python reference (`os.environ.get(...) or default`).
    let p = std::env::var_os("SHANJIE_VARIANTS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("eval/variants.tsv"));
    let text = fs::read_to_string(p).map_err(|e| format!("cannot read variants table ({:?})", e.kind()))?;
    Lenient::parse(&text).map_err(|e| e.to_string())
}

/// docs/spec/evaluation.md §3.3: SHANJIE_FORMS if set, else the repo's eval/forms.tsv. Only `--forms-rowstats` calls this;
/// a missing or bad file is an error there, and nothing reads the table without the flag.
pub fn load_forms() -> Result<Forms, String> {
    let p = std::env::var_os("SHANJIE_FORMS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("eval/forms.tsv"));
    let text = fs::read_to_string(p).map_err(|e| format!("cannot read forms table ({:?})", e.kind()))?;
    Forms::parse(&text).map_err(|e| e.to_string())
}

/// docs/spec/evaluation.md §3.6: the forms-v2 table of `--judge v2`: forms.tsv (SHANJIE_FORMS, else the repo's) plus forms-extra.tsv
/// (SHANJIE_FORMS_EXTRA, else the repo's `eval/forms-extra.tsv`). Returns the table and the first 8 hex of the SHA-256 of each file as read, the
/// `+jv2:` tag's A and B. A missing or bad file is an error.
pub fn load_forms_v2() -> Result<(Forms, String, String), String> {
    let read = |var: &str, default: &str, what: &str| -> Result<(String, String), String> {
        let p = std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| root().join(default));
        let bytes = fs::read(p).map_err(|e| format!("cannot read {what} table ({:?})", e.kind()))?;
        let sha8 = sha256_hex(&bytes)[..8].to_string();
        Ok((String::from_utf8(bytes).map_err(|_| format!("{what} table is not UTF-8"))?, sha8))
    };
    let (forms, a) = read("SHANJIE_FORMS", "eval/forms.tsv", "forms")?;
    let (extra, b) = read("SHANJIE_FORMS_EXTRA", "eval/forms-extra.tsv", "forms-extra")?;
    Ok((Forms::parse(&forms).and_then(|f| f.with_extra(&extra)).map_err(|e| e.to_string())?, a, b))
}

/// `--accept FILE` (docs/spec/evaluation.md §3.7): the file parsed and tied to `rows` (their original text, one per row), and the first 8 hex of its SHA-256 (the tag's C).
pub fn load_accept(path: &str, rows: &[String]) -> Result<(Accept, String), String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read accept file ({:?})", e.kind()))?;
    let text = String::from_utf8(bytes.clone()).map_err(|_| "accept file is not UTF-8".to_string())?;
    let acc = Accept::parse(&text).map_err(|e| e.to_string())?;
    acc.check(rows).map_err(|e| e.to_string())?;
    Ok((acc, sha256_hex(&bytes)[..8].to_string()))
}

/// lm_eval.py `rows_of`: only lines with exactly three `|` fields (context|sentence|reading).
/// Each row is (sentence, reading, context text).
pub fn three_field_rows(text: &str) -> Vec<(String, Syls, String)> {
    text.lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.split('|').collect();
            (p.len() == 3).then(|| (p[1].to_string(), p[2].split_whitespace().map(String::from).collect(), p[0].to_string()))
        })
        .collect()
}

/// The rows of `--rows FILE`, as the `lm` mode of `shanjie-eval` reads them (and `shanjie-replay`).
pub fn read_rows(path: &str) -> Result<Vec<(String, Syls, String)>, String> {
    let text = fs::read_to_string(Path::new(path)).map_err(|e| format!("cannot read file ({:?})", e.kind()))?;
    Ok(three_field_rows(&text))
}

/// The texts of the files `--dev` reads: eval/dev/*.txt (top level only), in name order.
fn dev_texts() -> Result<Vec<String>, String> {
    let mut files: Vec<PathBuf> = fs::read_dir(root().join("eval/dev"))
        .map_err(|e| format!("cannot read directory ({:?})", e.kind()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    files.sort();
    files.iter().map(|f| fs::read_to_string(f).map_err(|e| format!("cannot read file ({:?})", e.kind()))).collect()
}

/// The rows of `--dev N`: the first N three-field rows of eval/dev/*.txt, files in name order.
pub fn dev_rows(n: usize) -> Result<Vec<(String, Syls, String)>, String> {
    let mut rows = Vec::new();
    for text in dev_texts()? {
        rows.extend(three_field_rows(&text));
    }
    rows.truncate(n);
    Ok(rows)
}

/// The original text of each three-field row (the lines `three_field_rows` keeps, without the line break), the input of an accept file's row SHA-256.
fn three_field_lines(text: &str) -> Vec<String> {
    text.lines().filter(|l| l.split('|').count() == 3).map(String::from).collect()
}

/// `read_rows`' rows as original text, for `--accept`'s row check; `limit` is `--limit`.
pub fn read_rows_raw(path: &str, limit: Option<usize>) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(Path::new(path)).map_err(|e| format!("cannot read file ({:?})", e.kind()))?;
    let mut rows = three_field_lines(&text);
    if let Some(n) = limit.filter(|&n| n != 0) {
        rows.truncate(n);
    }
    Ok(rows)
}

/// `dev_rows`' rows as original text.
pub fn dev_rows_raw(n: usize) -> Result<Vec<String>, String> {
    let mut rows = Vec::new();
    for text in dev_texts()? {
        rows.extend(three_field_lines(&text));
    }
    rows.truncate(n);
    Ok(rows)
}

/// Levenshtein distance over Unicode scalar values.
pub fn levenshtein(a: &str, b: &str) -> u32 {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<u32> = (0..=b.len() as u32).collect();
    for (i, x) in a.chars().enumerate() {
        let mut cur = vec![i as u32 + 1];
        for (j, y) in b.iter().enumerate() {
            cur.push((prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + (x != *y) as u32));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// (errors, gold length) of one row (docs/spec/evaluation.md §2.1). `ok` is the lenient top-1 judgment made by the
/// caller; a row that is ok has 0 errors even when the first candidate differs from the gold text.
pub fn row_stats(top1: &str, gold: &str, ok: bool) -> (u32, u32) {
    (if ok { 0 } else { levenshtein(top1, gold) }, gold.chars().count() as u32)
}

/// The one writer of a rowstats file: `row\tok\terrors\tgold_len` per row, rows counted from 1. Digits only.
pub fn format_rowstats(rows: &[(bool, String, String)]) -> String {
    let mut out = String::new();
    for (i, (ok, top1, gold)) in rows.iter().enumerate() {
        let (e, n) = row_stats(top1, gold, *ok);
        out += &format!("{}\t{}\t{e}\t{n}\n", i + 1, *ok as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_stats_zero_for_ok_rows() {
        assert_eq!(row_stats("他很好", "她很好", true), (0, 3));
        assert_eq!(row_stats("他很好", "她很好", false), (1, 3));
        assert_eq!(row_stats("", "𠮷野家", false), (3, 3));
    }

    #[test]
    fn rowstats_rows_count_from_one() {
        assert_eq!(format_rowstats(&[(true, "a".into(), "a".into()), (false, "ab".into(), "ac".into())]), "1\t1\t0\t1\n2\t0\t1\t2\n");
    }
}
