"""Compares two digits goldens (eval/golden/digits-score.txt, digits-reorder.txt, digits-pred.txt) written by golden_digits.py: the old one and the one
remade after a change of how `lp_z` is added (contract slowkey-1 §3 item 2). Every field that is not a score must be the same text; every score
(`splits=m,t,score;...` and `s_z=`, `s_d=` of the `L` rows) may differ by at most `--tol` (log10, default 1e-9). Prints one line of counts and the
largest difference; exits 1 on the first row that breaks the rule.

  python3 reference/proto/compare_digits_golden.py OLD NEW [--tol 1e-9]
"""
import argparse
import math
import sys

NEG_INF = {"-inf", "inf", "nan"}


def num(x):
    return float(x)


def same_score(a, b, tol):
    """(ok, difference): both infinite alike, or finite and within tol."""
    if a in NEG_INF or b in NEG_INF:
        return a == b, 0.0
    d = abs(num(a) - num(b))
    return d <= tol, d


def compare_line(old, new, tol):
    """-> (ok, largest score difference, number of scores) for one line."""
    if old == new:
        return True, 0.0, 0
    fo, fn = old.split("\t"), new.split("\t")
    if len(fo) != len(fn):
        return False, 0.0, 0
    worst, n = 0.0, 0
    for a, b in zip(fo, fn):
        if a == b:
            continue
        if a.startswith("splits=") and b.startswith("splits="):
            so, sn = a[7:].split(";"), b[7:].split(";")
            if len(so) != len(sn):
                return False, worst, n
            for x, y in zip(so, sn):
                (mo, to, vo), (mn, tn, vn) = x.split(",", 2), y.split(",", 2)
                if (mo, to) != (mn, tn):
                    return False, worst, n
                ok, d = same_score(vo, vn, tol)
                n += 1
                worst = max(worst, d)
                if not ok:
                    return False, worst, n
        elif a[:4] in ("s_z=", "s_d=") and b[:4] == a[:4]:
            ok, d = same_score(a[4:], b[4:], tol) if "∅" not in (a[4:], b[4:]) else (a == b, 0.0)
            n += 1
            worst = max(worst, d)
            if not ok:
                return False, worst, n
        else:
            return False, worst, n
    return True, worst, n


def compare(old_text, new_text, tol=1e-9):
    """-> (rows, changed rows, scores compared, largest difference); raises ValueError naming the first line that differs beyond the rule."""
    lo, ln = old_text.split("\n"), new_text.split("\n")
    if len(lo) != len(ln):
        raise ValueError(f"{len(lo)} lines against {len(ln)}")
    changed, scores, worst = 0, 0, 0.0
    for i, (a, b) in enumerate(zip(lo, ln), 1):
        ok, d, n = compare_line(a, b, tol)
        if not ok:
            raise ValueError(f"line {i} differs beyond a score within {tol}: {a[:120]!r} against {b[:120]!r}")
        changed += a != b
        scores += n
        worst = max(worst, d)
    return len(lo), changed, scores, worst


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("old")
    ap.add_argument("new")
    ap.add_argument("--tol", type=float, default=1e-9)
    a = ap.parse_args()
    try:
        rows, changed, scores, worst = compare(open(a.old, encoding="utf-8").read(), open(a.new, encoding="utf-8").read(), a.tol)
    except ValueError as e:
        sys.exit(f"{a.old} vs {a.new}: {e}")
    print(f"{a.new}: {rows} lines, {changed} with a different score, {scores} scores differ, all other fields identical, largest score difference {worst:.3e} (limit {a.tol})")
