#!/usr/bin/env python3
"""Build data/lexicon/mcbpmf-data.txt (the McBopomofo base) from the untouched upstream file plus a patch (docs/contracts/base-audit-1.md §1.1).

  data/upstream/mcbpmf-3.1.1-data.txt  +  data/upstream/base-patch.tsv  ->  data/lexicon/mcbpmf-data.txt

Patch rows (tab separated, `#` and blank lines skipped): reading, word, action, new value or `-`, category, evidence. The key is (reading, word),
never a line number, and must match exactly one upstream row. Actions: `drop` (delete the row), `reading` (new reading), `word` (new word); the
changed row keeps its place and score. With an empty patch the output is byte-identical to the upstream file.

After the patch, only the rows it touched are checked (the loader, core/src/lib.rs `feed_base_line`, silently skips bad rows, so they are refused
here; the upstream's own skipped rows are not checked): syllables == characters, every syllable occurs in the upstream's loadable rows, and the
(reading, word) pair occurs once in the output.

Run: python3 tools/build_base.py [--check]      (--check compares with the current output file and writes nothing)"""
import argparse
import os
import sys
from collections import Counter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
UPSTREAM = os.path.join(ROOT, "data/upstream/mcbpmf-3.1.1-data.txt")
PATCH = os.path.join(ROOT, "data/upstream/base-patch.tsv")
OUT = os.path.join(ROOT, "data/lexicon/mcbpmf-data.txt")
ACTIONS = ("drop", "reading", "word")


class BaseError(Exception):
    pass


def row(line):
    """(reading, word, score) of a line the loader would take, else None (same skips as feed_base_line, minus the score value)."""
    if line[:1] in ("#", "_"):
        return None
    f = line.split()
    if len(f) != 3 or len(f[1]) != len(f[0].split("-")):
        return None
    return f[0], f[1], f[2]


def parse_patch(text):
    patch = {}
    for n, line in enumerate(text.split("\n"), 1):
        if not line.strip() or line.startswith("#"):
            continue
        f = line.split("\t")
        if len(f) != 6:
            raise BaseError(f"patch line {n}: expected 6 tab-separated columns, got {len(f)}")
        reading, word, action, new = f[:4]
        if action not in ACTIONS:
            raise BaseError(f"patch line {n}: unknown action {action!r}")
        if action != "drop" and (new in ("", "-") or any(c.isspace() for c in new)):
            raise BaseError(f"patch line {n}: {action} needs a new value")
        if (reading, word) in patch:
            raise BaseError(f"patch line {n}: ({reading}, {word}) already has an action on line {patch[(reading, word)][0]}")
        patch[(reading, word)] = (n, action, new)
    return patch


def build(upstream, patch_text):
    patch = parse_patch(patch_text)
    lines = upstream.split("\n")
    parsed = [row(l) for l in lines]
    where = {}  # (reading, word) -> upstream line indexes
    for i, r in enumerate(parsed):
        if r:
            where.setdefault(r[:2], []).append(i)
    for key, (n, _, _) in patch.items():
        hits = where.get(key, [])
        if len(hits) != 1:
            why = "matches no upstream row" if not hits else f"matches {len(hits)} upstream rows (lines {[i + 1 for i in hits]})"
            raise BaseError(f"patch line {n}: ({key[0]}, {key[1]}) {why}")
    syllables = {s for r in parsed if r for s in r[0].split("-")}
    out, touched = [], []  # touched: (patch line, output (reading, word))
    for i, line in enumerate(lines):
        r = parsed[i]
        hit = patch.get(r[:2]) if r else None
        if not hit:
            out.append(line)
        elif hit[1] == "drop":
            continue
        else:
            reading, word = (hit[2], r[1]) if hit[1] == "reading" else (r[0], hit[2])
            out.append(f"{reading} {word} {r[2]}")
            touched.append((hit[0], (reading, word)))
    count = Counter(r[:2] for r in map(row, out) if r)
    for n, (reading, word) in touched:
        sy = reading.split("-")
        if len(sy) != len(word):
            raise BaseError(f"patch line {n}: ({reading}, {word}) has {len(sy)} syllables for {len(word)} characters")
        bad = [s for s in sy if s not in syllables]
        if bad:
            raise BaseError(f"patch line {n}: ({reading}, {word}) has syllables not in the upstream base: {bad}")
        if count[(reading, word)] != 1:
            raise BaseError(f"patch line {n}: ({reading}, {word}) would occur {count[(reading, word)]} times in the output")
    return "\n".join(out)


def read(path):
    with open(path, encoding="utf-8", newline="") as f:
        return f.read()


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--check", action="store_true", help="build and compare with the current output file; write nothing")
    a = ap.parse_args()
    try:
        text = build(read(UPSTREAM), read(PATCH))
    except BaseError as e:
        sys.exit(f"build_base: {e}")
    if a.check:
        if not os.path.exists(OUT) or read(OUT) != text:
            sys.exit("build_base: data/lexicon/mcbpmf-data.txt differs from upstream + patch")
        print("mcbpmf-data.txt: up to date", file=sys.stderr)
        return
    with open(OUT, "w", encoding="utf-8", newline="") as f:
        f.write(text)


if __name__ == "__main__":
    main()
