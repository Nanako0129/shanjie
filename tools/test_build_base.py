"""Unit tests for tools/build_base.py (docs/contracts/base-audit-1.md §1.1) on a tiny synthetic base, plus the real upstream file.
Run: python3 -m unittest tools/test_build_base.py"""
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import build_base as bb  # noqa: E402

BASE = (
    "# format org.openvanilla.mcbopomofo.sorted\n"
    "_ctrl_punctuation_! ！ 0.0\n"
    "ㄧ 一 -1.0\n"
    "ㄧˋ 億 -2.0\n"
    "ㄧˋ 意 -3.0\n"
    "ㄧ-ㄧˋ 一意 -4.0\n"
    "ㄧˋ-ㄧ 意一 -5.0\n"
    "ㄧ-ㄧˋ 一億 -6.0\n"
    "_kana_bya びゃ 0.0\n"
)
HEAD = "# header\n\n"


def p(reading, word, action, new="-", cat="ocr", why="x"):
    return "\t".join((reading, word, action, new, cat, why)) + "\n"


class BuildBase(unittest.TestCase):
    def build(self, *rows, base=BASE):
        return bb.build(base, HEAD + "".join(rows))

    def fails(self, *rows, base=BASE, msg=""):
        with self.assertRaises(bb.BaseError) as cm:
            self.build(*rows, base=base)
        self.assertIn(msg, str(cm.exception))

    def test_empty_patch_is_byte_identical(self):
        self.assertEqual(self.build(), BASE)
        self.assertEqual(bb.build(BASE.rstrip("\n"), HEAD), BASE.rstrip("\n"))  # no trailing newline either

    def test_drop(self):
        self.assertEqual(self.build(p("ㄧˋ", "意", "drop")), BASE.replace("ㄧˋ 意 -3.0\n", ""))

    def test_reading_keeps_place_and_score(self):
        self.assertEqual(self.build(p("ㄧ-ㄧˋ", "一億", "reading", "ㄧˋ-ㄧˋ")), BASE.replace("ㄧ-ㄧˋ 一億 -6.0", "ㄧˋ-ㄧˋ 一億 -6.0"))

    def test_word_keeps_place_and_score(self):
        self.assertEqual(self.build(p("ㄧˋ", "億", "word", "艺")),
                         BASE.replace("ㄧˋ 億 -2.0", "ㄧˋ 艺 -2.0"))

    def test_no_match_aborts(self):
        self.fails(p("ㄧˋ", "憶", "drop"), msg="matches no upstream row")
        self.fails(p("ㄧˋ", "一", "drop"), msg="matches no upstream row")  # right word, wrong reading
        self.fails(p("_kana_bya", "びゃ", "drop"), msg="matches no upstream row")  # rows the loader skips are not addressable

    def test_two_actions_on_one_row_abort(self):
        self.fails(p("ㄧˋ", "意", "drop"), p("ㄧˋ", "意", "word", "艺"), msg="already has an action")

    def test_reading_with_wrong_syllable_count_aborts(self):
        self.fails(p("ㄧ-ㄧˋ", "一意", "reading", "ㄧ"), msg="1 syllables for 2 characters")

    def test_reading_with_unknown_syllable_aborts(self):
        self.fails(p("ㄧˋ", "意", "reading", "ㄅㄚ"), msg="not in the upstream base")

    def test_word_creating_duplicate_aborts(self):
        self.fails(p("ㄧˋ", "億", "word", "意"), msg="would occur 2 times")

    def test_reading_creating_duplicate_aborts(self):
        base = BASE + "ㄧˋ-ㄧˋ 一億 -7.0\n"
        self.fails(p("ㄧ-ㄧˋ", "一億", "reading", "ㄧˋ-ㄧˋ"), base=base, msg="would occur 2 times")

    def test_upstream_duplicate_matched_by_patch_aborts(self):
        base = BASE + "ㄧˋ 億 -9.0\n"
        self.fails(p("ㄧˋ", "億", "drop"), base=base, msg="matches 2 upstream rows")
        self.assertEqual(bb.build(base, HEAD), base)  # unmatched duplicates are left alone

    def test_malformed_patch_aborts(self):
        self.fails("ㄧˋ\t意\tdrop\n", msg="6 tab-separated")
        self.fails(p("ㄧˋ", "意", "delete"), msg="unknown action")
        self.fails(p("ㄧˋ", "意", "word", "-"), msg="needs a new value")

    def test_unpatched_upstream_oddities_do_not_abort(self):
        odd = BASE + "ㄅㄚ 8️⃣ 0.0\nfoo bar\n"  # skipped by the loader (syllable count, field count)
        self.assertEqual(bb.build(odd, HEAD + p("ㄧˋ", "意", "drop")), odd.replace("ㄧˋ 意 -3.0\n", ""))


class RealUpstream(unittest.TestCase):
    def test_empty_patch_and_one_real_reading_patch(self):
        up = bb.read(bb.UPSTREAM)
        self.assertEqual(bb.build(up, HEAD), up)
        # a real `reading` patch on one multi-character row, ran over the whole file: the checks look at that row only
        reading, word, _ = next(x for x in map(bb.row, up.split("\n")) if x and len(set(x[0].split("-"))) > 1)
        new = "-".join(reversed(reading.split("-")))
        out = bb.build(up, HEAD + p(reading, word, "reading", new))
        self.assertEqual(len(out.split("\n")), len(up.split("\n")))
        self.assertEqual(sum(a != b for a, b in zip(up.split("\n"), out.split("\n"))), 1)

    def test_committed_output_matches(self):
        self.assertEqual(bb.build(bb.read(bb.UPSTREAM), bb.read(bb.PATCH)), bb.read(bb.OUT))


if __name__ == "__main__":
    unittest.main()
