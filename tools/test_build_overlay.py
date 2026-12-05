"""Tests for tools/build_overlay.py manual words (data/lexicon/overlay-manual.tsv) and their tail of overlay-add.tsv.
Synthetic files except the last test, which reads the committed lexicon files; no dumps, no network.
Run: python3 -m unittest tools/test_build_overlay.py   (from the repo root)."""
import collections, contextlib, gzip, io, itertools, os, sys, tempfile, unittest, zipfile
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import build_overlay as B  # noqa: E402
import ime  # noqa: E402
import readings  # noqa: E402
import build_counts as bc  # noqa: E402

SCORES = {2: -7.0, 3: -7.04116568, 4: -6.6, 5: -6.17843815}
SYLLABLES = {"ㄐㄧㄚˇ", "ㄧˇ", "ㄅㄧㄥˇ", "ㄉㄧㄥ", "ㄨˋ", "ㄧ", "ㄧˋ", "ㄒㄧㄡ", "ㄍㄜ"}


def manual(text, taken=frozenset(), encoding="utf-8", tag="manual", refill=None, fixed=frozenset()):
    with tempfile.TemporaryDirectory() as d:
        p = os.path.join(d, "m.tsv")
        with open(p, "w", encoding=encoding) as f:
            f.write(text)
        return B.manual_rows(set(taken), SCORES, SYLLABLES, p, tag, refill=refill, fixed=fixed)


class ManualRefill(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §2.9: a manual row may name a base word (refill) only with readings that neither the base nor
    sandhi-add.tsv has, the sandhi row overlay_rows adds included; slang rows never take a base word."""
    BASE = {("ㄐㄧㄚˇ-ㄧˇ", "甲乙"): -9.0}   # a base score under the manual score, so the manual score stands

    def test_a_base_word_takes_a_reading_the_base_lacks(self):
        self.assertEqual(manual("甲乙\tㄐㄧㄚˇ ㄧˋ\tx\n", taken={"甲乙"}, refill={"甲乙": -9.0}, fixed=self.BASE),
                         [f"ㄐㄧㄚˇ-ㄧˋ\t甲乙\t{round(SCORES[2] + B.MANUAL_BONUS, 8)!r}\tmanual\n"])

    def test_a_refill_takes_the_base_score_when_it_is_higher(self):
        # the same word under another reading: as common as under the base reading, so the manual score does not pull it down
        self.assertEqual(manual("甲乙\tㄐㄧㄚˇ ㄧˋ\tx\n", taken={"甲乙"}, refill={"甲乙": -5.0}, fixed=self.BASE),
                         ["ㄐㄧㄚˇ-ㄧˋ\t甲乙\t-5.0\tmanual\n"])
        with tempfile.TemporaryDirectory() as d:
            m = os.path.join(d, "m.tsv")
            with open(m, "w", encoding="utf-8") as f:
                f.write("甲乙\tㄐㄧㄚˇ ㄧˋ\tx\n")
            high = {("ㄐㄧㄚˇ-ㄧˇ", "甲乙"): -5.5, ("ㄐㄧㄚˇ-ㄧˇ-x", "甲乙"): -5.0}   # the word's highest score over its rows
            self.assertEqual(B.tail_rows({"甲乙"}, SCORES, SYLLABLES, manual=m, slang=os.path.join(d, "absent.tsv"), fixed=high),
                             ["ㄐㄧㄚˇ-ㄧˋ\t甲乙\t-5.0\tmanual\n"])

    def test_a_reading_the_base_has_stops_the_build_with_the_line(self):
        with self.assertRaisesRegex(SystemExit, r"m\.tsv:2: '甲乙' already has the reading ㄐㄧㄚˇ-ㄧˇ"):
            manual("# c\n甲乙\tㄐㄧㄚˇ ㄧˇ\tx\n", taken={"甲乙"}, refill={"甲乙": -9.0}, fixed=self.BASE)

    def test_a_pair_in_sandhi_add_stops_the_build_main_row_or_sandhi_row(self):
        # 一 before a first tone gets the sandhi row ㄧˋ: either row colliding with sandhi-add.tsv stops the build
        for pair in (("ㄧ-ㄒㄧㄡ-ㄍㄜ", "一休哥"), ("ㄧˋ-ㄒㄧㄡ-ㄍㄜ", "一休哥")):
            with self.assertRaisesRegex(SystemExit, r"m\.tsv:1: .*sandhi-add\.tsv", msg=pair[0]):
                manual("一休哥\tㄧ ㄒㄧㄡ ㄍㄜ\tx\n", taken={"一休哥"}, refill={"一休哥": -9.0}, fixed={("ㄐㄧㄚˇ-ㄧˇ", "一休哥"), pair})

    def test_a_word_outside_refill_still_stops_the_build(self):
        with self.assertRaises(SystemExit):     # in a pack, a name layer or the overlay: taken but not refill
            manual("甲乙\tㄐㄧㄚˇ ㄧˋ\tx\n", taken={"甲乙"}, fixed=self.BASE)

    def test_slang_never_takes_a_base_word(self):
        with tempfile.TemporaryDirectory() as d:
            m, sl = os.path.join(d, "m.tsv"), os.path.join(d, "s.tsv")
            with open(m, "w", encoding="utf-8") as f:
                f.write("")
            with open(sl, "w", encoding="utf-8") as f:
                f.write("甲乙\tㄐㄧㄚˇ ㄧˋ\tx\n")
            with self.assertRaisesRegex(SystemExit, r"s\.tsv:1: bad manual row"):
                B.tail_rows({"甲乙"}, SCORES, SYLLABLES, manual=m, slang=sl, fixed=self.BASE)

    def test_a_base_word_in_a_pack_or_the_names_layer_is_no_refill(self):
        with tempfile.TemporaryDirectory() as d:
            m, sl = os.path.join(d, "m.tsv"), os.path.join(d, "absent.tsv")
            with open(m, "w", encoding="utf-8") as f:
                f.write("甲乙\tㄐㄧㄚˇ ㄧˋ\tx\n")
            with mock.patch.object(B, "other_layers", lambda: set()):
                self.assertEqual(len(B.tail_rows({"甲乙"}, SCORES, SYLLABLES, manual=m, slang=sl, fixed=self.BASE)), 1)
            with mock.patch.object(B, "other_layers", lambda: {"甲乙"}), self.assertRaisesRegex(SystemExit, r"m\.tsv:1: bad manual row"):
                B.tail_rows({"甲乙"}, SCORES, SYLLABLES, manual=m, slang=sl, fixed=self.BASE)

    def test_fixed_pairs_has_the_base_and_every_sandhi_add_row(self):
        base = ime.Lexicon(B.BASE)
        fixed = B.fixed_pairs(base)
        with open(B.SANDHI_ADD, encoding="utf-8") as f:
            sandhi = [tuple(l.split("\t")[:2]) for l in f]
        self.assertTrue(sandhi and set(sandhi) <= fixed.keys())
        self.assertIn(("ㄨㄟˊ-ㄕㄚˊ", "為啥"), fixed)


class ManualRows(unittest.TestCase):
    def test_rows_in_file_order_with_the_bonus_and_the_manual_tag(self):
        rows = manual("# comment\n\n甲乙丙\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ\tnote\n甲乙丙丁戊\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ ㄉㄧㄥ ㄨˋ\tfive characters\n")
        self.assertEqual(rows, [f"ㄐㄧㄚˇ-ㄧˇ-ㄅㄧㄥˇ\t甲乙丙\t{round(SCORES[3] + B.MANUAL_BONUS, 8)!r}\tmanual\n",
                                f"ㄐㄧㄚˇ-ㄧˇ-ㄅㄧㄥˇ-ㄉㄧㄥ-ㄨˋ\t甲乙丙丁戊\t{round(SCORES[5] + B.MANUAL_BONUS, 8)!r}\tmanual\n"])

    def test_a_fourth_column_adds_to_the_score_of_slang_rows_only(self):
        self.assertEqual(manual("甲乙\tㄐㄧㄚˇ ㄧˇ\tx\t1.5\n", tag="slang"), [f"ㄐㄧㄚˇ-ㄧˇ\t甲乙\t{round(SCORES[2] + B.MANUAL_BONUS + 1.5, 8)!r}\tslang\n"])
        for bad in ("more", "nan", "inf", "-0.5", "0", "0.3", "3.5", "15"):        # 0.5 steps, 0 < boost <= 3
            with self.assertRaises(SystemExit, msg=bad):
                manual(f"甲乙\tㄐㄧㄚˇ ㄧˇ\tx\t{bad}\n", tag="slang")
        with self.assertRaises(SystemExit):                                   # manual words take no boost
            manual("甲乙\tㄐㄧㄚˇ ㄧˇ\tx\t1.5\n")

    def test_a_boost_only_goes_on_the_first_slang_word_of_a_reading(self):
        rows = manual("甲乙\tㄐㄧㄚˇ ㄧˇ\tx\n假以\tㄐㄧㄚˇ ㄧˇ\ty\t1.0\n", tag="slang")
        with self.assertRaises(SystemExit):
            B.slang_behind(rows, {"假以"})
        first = B.slang_behind(manual("甲乙\tㄐㄧㄚˇ ㄧˇ\tx\t1.0\n假以\tㄐㄧㄚˇ ㄧˇ\ty\n", tag="slang"), {"甲乙"})
        self.assertGreater(float(first[0].split("\t")[2]), float(first[1].split("\t")[2]))   # the first stays first

    def test_a_bom_is_not_part_of_the_first_line(self):
        self.assertEqual(len(manual("# comment\n甲乙\tㄐㄧㄚˇ ㄧˇ\tx\n", encoding="utf-8-sig")), 1)

    def test_bad_rows_stop_the_build(self):
        bad = {
            "a word already in the lexicon": ("甲乙\tㄐㄧㄚˇ ㄧˇ\tx\n", {"甲乙"}),
            "syllable count": ("甲乙\tㄐㄧㄚˇ\tx\n", ()),
            "unknown syllable": ("甲乙\tjia3 ㄧˇ\tx\n", ()),
            "not Han": ("ab\tㄐㄧㄚˇ ㄧˇ\tx\n", ()),
            "one character": ("甲\tㄐㄧㄚˇ\tx\n", ()),
            "two fields": ("甲乙\tㄐㄧㄚˇ ㄧˇ\n", ()),
            "the same row twice": ("甲乙\tㄐㄧㄚˇ ㄧˇ\tx\n甲乙\tㄐㄧㄚˇ ㄧˇ\ty\n", ()),
            # 一 before a first tone gets a sandhi row ㄧˋ automatically, so writing ㄧˋ by hand repeats it
            "a reading the sandhi row already gives": ("一休哥\tㄧ ㄒㄧㄡ ㄍㄜ\tx\n一休哥\tㄧˋ ㄒㄧㄡ ㄍㄜ\ty\n", ()),
        }
        for why, (text, taken) in bad.items():
            with self.assertRaises(SystemExit, msg=why):
                manual(text, taken)


class ColloqRows(unittest.TestCase):
    """docs/spec/decoder.md §8.7: the overlay's own rows of a listed word get a `colloq` row each (the rule and the penalty are tools/build_sandhi.py's)."""
    TABLE = {"毛毛騰騰": [(2, "level"), (3, "level")]}

    def test_a_row_per_reading_with_the_penalty_and_existing_ones_not_written(self):
        rows = ["ㄇㄠˊ-ㄇㄠˊ-ㄊㄥˊ-ㄊㄥˊ\t毛毛騰騰\t-6.6\twikt\n", "ㄇㄠˊ-ㄇㄠˊ-ㄊㄥˇ-ㄊㄥˇ\t毛毛騰騰\t-7.1\twikt\n", "ㄅㄧㄥˇ-ㄉㄧㄥ\t丙丁\t-7.0\twikt\n"]
        self.assertEqual(B.colloq_rows(rows, self.TABLE, 4.0), ["ㄇㄠˊ-ㄇㄠˊ-ㄊㄥ-ㄊㄥ\t毛毛騰騰\t-10.6\tcolloq\n"], "one new reading: the higher score")
        self.assertEqual(B.colloq_rows(rows + ["ㄇㄠˊ-ㄇㄠˊ-ㄊㄥ-ㄊㄥ\t毛毛騰騰\t-9.0\twikt\n"], self.TABLE, 4.0), [])
        self.assertEqual(B.colloq_rows(rows[2:], self.TABLE, 4.0), [])

    def test_the_shipped_overlay_has_the_rows_before_its_manual_tail(self):
        with open(B.OUT, encoding="utf-8") as f:
            lines = f.readlines()
        tags = [l.rstrip("\n").split("\t")[3] for l in lines]
        at = [i for i, t in enumerate(tags) if t == "colloq"]
        self.assertTrue(at and at == list(range(at[0], at[-1] + 1)) and all(t in ("manual", "slang") for t in tags[at[-1] + 1:]))
        self.assertEqual([lines[i] for i in at], B.colloq_rows(lines[:at[0]]))


class LexgapRows(unittest.TestCase):
    """--lexgap: a word list in overlay format, appended with the tag lexgap after the generated rows and before the manual tail."""
    FOLD = {"臺": "台"}
    fold_w = staticmethod(lambda t: "".join(LexgapRows.FOLD.get(c, c) for c in t))

    def rows(self, text, taken=(), by_reading=None, earlier=(), encoding="utf-8"):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "lexgap-add.tsv")
            with open(p, "w", encoding=encoding) as f:
                f.write(text)
            return B.lexgap_rows(p, set(taken), SCORES, SYLLABLES, by_reading or {}, self.fold_w, list(earlier))

    def test_reading_as_given_score_is_length_scores_without_the_manual_bonus_and_the_tag_is_lexgap(self):
        rows = self.rows("# note\n\nㄐㄧㄚˇ-ㄧˇ\t甲乙\t-99.0\tlexgap\nㄐㄧㄚˇ-ㄧˇ-ㄅㄧㄥˇ\t甲乙丙\t-1.0\tlexgap\n")
        self.assertEqual(rows, [f"ㄐㄧㄚˇ-ㄧˇ\t甲乙\t{SCORES[2]!r}\tlexgap\n", f"ㄐㄧㄚˇ-ㄧˇ-ㄅㄧㄥˇ\t甲乙丙\t{SCORES[3]!r}\tlexgap\n"])   # the file's own score is not used

    def test_the_sandhi_row_is_written_once_whether_or_not_the_list_has_it(self):
        main, var = "ㄧ-ㄒㄧㄡ-ㄍㄜ", "ㄧˋ-ㄒㄧㄡ-ㄍㄜ"
        want = [f"{main}\t一休哥\t{SCORES[3]!r}\tlexgap\n", f"{var}\t一休哥\t{round(SCORES[3] - B.VARIANT_PENALTY, 8)!r}\tlexgap\n"]
        self.assertEqual(self.rows(f"{main}\t一休哥\t-1.0\tlexgap\n"), want)
        self.assertEqual(self.rows(f"{main}\t一休哥\t-1.0\tlexgap\n{var}\t一休哥\t-1.5\tlexgap\n"), want)

    def test_a_word_with_two_main_readings_keeps_both_in_file_order(self):
        rows = self.rows("ㄐㄧㄚˇ-ㄧˇ\t甲乙\t0\tlexgap\nㄧˇ-ㄐㄧㄚˇ\t甲乙\t0\tlexgap\n")
        self.assertEqual([r.split("\t")[0] for r in rows], ["ㄐㄧㄚˇ-ㄧˇ", "ㄧˇ-ㄐㄧㄚˇ"])

    def test_a_bom_is_not_part_of_the_first_line(self):
        self.assertEqual(len(self.rows("ㄐㄧㄚˇ-ㄧˇ\t甲乙\t0\tlexgap\n", encoding="utf-8-sig")), 1)

    def test_bad_rows_stop_the_build(self):
        ok = "ㄐㄧㄚˇ-ㄧˇ\t甲乙\t0\tlexgap\n"
        bad = {
            "a word already in the base, a layer or a pack": (ok, {"taken": {"甲乙"}}),
            "another tag": ("ㄐㄧㄚˇ-ㄧˇ\t甲乙\t0\tzhwiki\n", {}),
            "three columns": ("ㄐㄧㄚˇ-ㄧˇ\t甲乙\t0\n", {}),
            "syllable count": ("ㄐㄧㄚˇ\t甲乙\t0\tlexgap\n", {}),
            "unknown syllable": ("jia3-ㄧˇ\t甲乙\t0\tlexgap\n", {}),
            "not Han": ("ㄐㄧㄚˇ-ㄧˇ\tab\t0\tlexgap\n", {}),
            "a length without a score": ("-".join(["ㄧˇ"] * 11) + "\t" + "甲" * 11 + "\t0\tlexgap\n", {}),
            "a variant of a base word on the same reading": ("ㄐㄧㄚˇ-ㄧˇ\t臺乙\t0\tlexgap\n", {"by_reading": {("ㄐㄧㄚˇ", "ㄧˇ"): [("台乙", -5.0)]}}),
            "a variant of an earlier row on the same reading": ("ㄐㄧㄚˇ-ㄧˇ\t臺乙\t0\tlexgap\n", {"earlier": [["ㄐㄧㄚˇ-ㄧˇ", "台乙"]]}),
            "a variant of an earlier row of this list": ("ㄐㄧㄚˇ-ㄧˇ\t台乙\t0\tlexgap\nㄐㄧㄚˇ-ㄧˇ\t臺乙\t0\tlexgap\n", {}),
        }
        for why, (text, kw) in bad.items():
            with self.assertRaises(SystemExit, msg=why):
                self.rows(text, **kw)
        with self.assertRaisesRegex(SystemExit, "repeats a reading"):                # the word is not reported as a variant of itself
            self.rows(ok + ok)
        self.assertEqual(len(self.rows("ㄐㄧㄚˇ-ㄧˇ\t臺乙\t0\tlexgap\n", by_reading={("ㄅㄧㄥˇ", "ㄧˇ"): [("台乙", -5.0)]})), 1)   # the same fold on another reading is no variant


class OtherLayersAndMoedictSupplement(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §2.7: the 萌典補詞 rows are fixed data; nothing builds them and --tails-only keeps them like the wikt and zhwiki rows."""

    def setUp(self):
        self.d = tempfile.TemporaryDirectory(); self.addCleanup(self.d.cleanup)

    def test_tails_only_keeps_the_moedict_rows_in_place(self):
        base = ime.Lexicon(B.BASE)
        chars = sorted(w for w in base.by_word if B.MANUAL_WORD.match(w) and len(w) == 1 and w not in "一不和")[:200]
        taken = B.other_layers() | B.manual_words()
        new = [a + b for a, b in itertools.product(chars, chars) if a + b not in base.by_word and a + b not in taken][:3]
        row = lambda w, tag: f"{'-'.join(B.normalize(w, base.to_syllables(w)))}\t{w}\t-7.0\t{tag}\n"
        old = os.path.join(self.d.name, "overlay-add.tsv")
        rows = [row(new[0], "wikt"), row(new[1], "萌典補詞"), row(new[2], "補詞")]
        open(old, "w", encoding="utf-8").writelines(rows)
        self.assertEqual([r for r in B.rebuild_tails(out=old) if r.split("\t")[1] in new], rows)      # kept, same order
        seen = []
        B.rebuild_tails(out=old, supplement=lambda committed: seen.append(committed) or [])
        self.assertEqual(seen[0], rows[:2])                                                           # the supplement sees the 萌典補詞 row as committed, not the old 補詞 one

    def test_a_dropped_moedict_word_can_be_a_manual_word(self):
        # 濕濕: the 萌典補詞 row is dropped by overlay-drop.tsv and the manual row of the same word is written (the manual tail reads the rows left after the drop)
        base = ime.Lexicon(B.BASE)
        chars = sorted(w for w in base.by_word if B.MANUAL_WORD.match(w) and len(w) == 1 and w not in "一不和")[:200]
        taken = B.other_layers() | B.manual_words()
        w = next(a + b for a, b in itertools.product(chars, chars) if a + b not in base.by_word and a + b not in taken)
        syls = B.normalize(w, base.to_syllables(w))
        d = self.d.name
        add, drop, manual, slang = (os.path.join(d, n) for n in ("overlay-add.tsv", "overlay-drop.tsv", "overlay-manual.tsv", "slang-add.tsv"))
        open(add, "w", encoding="utf-8").write(f"{'-'.join(syls)}\t{w}\t-7.0\t萌典補詞\n")
        open(drop, "w", encoding="utf-8").write(f"{w}\t-\t由手動詞取代\n")
        open(manual, "w", encoding="utf-8").write(f"{w}\t{' '.join(syls)}\t測試\n")
        tail = B.tail_rows   # its path defaults are bound at definition, so the test passes its own files
        with mock.patch.object(B, "DROP", drop), mock.patch.object(B, "tail_rows", lambda *a, **k: tail(*a, **{**k, "manual": manual, "slang": slang})):
            out = B.rebuild_tails(out=add)
        self.assertEqual([r.rstrip("\n").split("\t")[3] for r in out if r.split("\t")[1] == w], ["manual"])

    def test_the_supplement_flag_is_gone(self):
        with mock.patch.object(sys, "argv", ["build_overlay.py", "--moedict-supplement", "x.txt"]), contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit) as e:
            B.main()
        self.assertEqual(e.exception.code, 2)

    def test_names_and_every_pack_are_taken_layers(self):
        packs = os.path.join(self.d.name, "packs"); os.makedirs(packs)
        for n, w in (("acg-add.tsv", "甲乙"), ("it-add.tsv", "丙丁"), ("notes.tsv", "戊己")):
            open(os.path.join(packs, n), "w", encoding="utf-8").write(f"ㄅ\t{w}\t-7.0\tx\n")
        names = os.path.join(self.d.name, "names-add.tsv")
        open(names, "w", encoding="utf-8").write("ㄅ\t庚辛\t-7.0\tnames\n")
        with mock.patch.object(B, "PACKS", packs), mock.patch.object(B, "NAMES", names):
            self.assertEqual(B.other_layers(), {"甲乙", "丙丁", "庚辛"})                # *-add.tsv only, as the engine loads them


class Supplement(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §2.14 `補詞`: supplement() on synthetic title pools and counts over the committed base; the real dumps, CC-CEDICT and corpora are not read."""
    @classmethod
    def setUpClass(cls):
        cls.base = ime.Lexicon(B.BASE)
        cls.chars = sorted(w for w in cls.base.by_word if B.MANUAL_WORD.match(w) and len(w) == 1 and w not in "一不和" and w not in B.CANTO_CHARS)[:300]
        cls.taken = set(cls.base.by_word) | B.other_layers() | B.manual_words()
        assert "臺" in cls.base.by_word and "台" in cls.base.by_word
        cls.fresh_words = [a + b for a, b in itertools.product(cls.chars, cls.chars) if a + b not in cls.taken and a != b]

    def fresh(self, n=1, skip=()):
        out = [w for w in self.fresh_words if w not in skip][:n]
        return out[0] if n == 1 else out

    def pick(self, override=None):
        """the reader's role: the base reading (normalized), or the given one."""
        def pick(w):
            return B.Pick((override or {}).get(w) or B.normalize(w, self.base.to_syllables(w)), "readings.py", [], None, [])
        return pick

    def run_sup(self, cedict=(), wiki=(), use=None, default=(100, 100), committed=(), pick=None, jp=(), conv=None, simp=(), moe=(), patches=()):
        """use: {word: (count in the wiki text, count in the other corpora)}, default for the rest. moe: Moedict headwords the build must NOT consult."""
        use = use or {}
        count = lambda cand: tuple(collections.Counter({w: use.get(w, default)[i] for w in cand}) for i in (0, 1))
        with contextlib.ExitStack() as st:
            st.enter_context(mock.patch.object(bc, "TRAD_SIMP_ONLY", set(simp)))
            st.enter_context(mock.patch.object(B, "moe_titles", lambda: set(moe)))
            for p in patches:
                st.enter_context(p)
            return B.supplement(list(committed), set(cedict), set(wiki), count, self.base, pick or self.pick(), {}, set(jp), conv)

    def written(self, res):
        return {r.split("\t")[1] for r in res[0]}

    def test_a_plain_candidate_is_written_with_the_tag_the_length_score_and_the_base_reading(self):
        w = self.fresh()
        rows, removed, st = self.run_sup(cedict=[w])
        self.assertEqual(rows, [f"{'-'.join(B.normalize(w, self.base.to_syllables(w)))}\t{w}\t{B.length_scores(self.base)[2]!r}\t補詞\n"])
        self.assertEqual(st["words"], {w: ("cedict", "readings.py")})

    def test_rows_are_sorted_by_code_point_and_a_word_with_a_sandhi_row_writes_both(self):
        words = self.fresh(3)
        bu = next(w for w in ("不" + c for c in self.chars) if w not in self.taken and self.base.to_syllables(w) and B.sandhi_variant(w, B.normalize(w, self.base.to_syllables(w))))
        rows = self.run_sup(wiki=[words[2], bu, words[0], words[1]])[0]
        order = [r.split("\t")[1] for r in rows]
        self.assertEqual(sorted(order), order)
        self.assertEqual(order.count(bu), 2)                                        # the main row and its 一／不 sandhi row (overlay_rows)
        self.assertEqual({r.rstrip("\n").split("\t")[3] for r in rows}, {"補詞"})

    def test_each_filter_keeps_a_word_out(self):
        good = self.fresh()
        w_other = self.fresh(2)[1]
        in_overlay = self.fresh(3)[2]
        line = lambda w: f"{'-'.join(B.normalize(w, self.base.to_syllables(w)))}\t{w}\t-7.0\tmanual\n"
        odd = next(chr(i) for i in range(0x4E00, 0x9FFF) if chr(i) not in self.base.by_word)   # a Han character the base has no single-character entry for
        bad_char = odd + self.chars[0]
        simp = self.chars[-1] + self.chars[-2]                                       # its first character is declared Simplified-only below
        self.assertNotIn(simp, self.taken)
        one_char = self.chars[0]
        long = "".join(self.chars[:11])
        base_word = next(w for w in self.base.by_word if len(w) == 2)
        cjk_x = self.fresh(5)[4] + "a"                                                # not pure Han
        res = self.run_sup(cedict=[good, in_overlay, bad_char, simp, one_char, long, base_word, cjk_x], wiki=[w_other], committed=[line(in_overlay)], simp={simp[0]})
        self.assertEqual(self.written(res), {good, w_other})
        n = res[2]["drop"]
        self.assertEqual((n["1 taken"], n["1 char-not-base"], n["1 simp-only"], n["1 not-han-2-10"]), (2, 1, 1, 3))

    def test_a_word_with_a_cantonese_character_is_out(self):
        canto = next(c for c in B.CANTO_CHARS if c in self.base.by_word)
        w = canto + self.chars[0]
        self.assertNotIn(w, self.taken)
        self.assertEqual(self.written(self.run_sup(cedict=[w])), set())

    def test_the_japanese_form_step_is_a_character_level_exclusion(self):
        a, b = self.fresh(2)
        res = self.run_sup(cedict=[a, b], jp={a[0]})
        self.assertEqual(self.written(res), {x for x in (a, b) if a[0] not in x})
        self.assertIn(("3", a, a[0]), res[1])

    def test_the_usage_rules(self):
        c1, c2, c3, w1, w2, w3, both = self.fresh(7)
        use = {c1: (1, 1), c2: (1, 0), c3: (0, 2),                     # in CC-CEDICT: the count over all the corpora must be >= 2
               w1: (10 ** 6, 20), w2: (10 ** 6, 19), w3: (0, 500),       # only a wiki title: the other corpora must have it >= 20 times, the wiki text does not count
               both: (1, 1)}                                             # in both: the CC-CEDICT rule
        res = self.run_sup(cedict=[c1, c2, c3, both], wiki=[w1, w2, w3, both], use=use)
        self.assertEqual(self.written(res), {c1, c3, w1, w3, both})
        self.assertEqual(res[2]["drop"]["4"], 2)
        self.assertEqual(res[2]["words"][both][0], "both")

    def test_a_word_in_a_committed_moedict_row_is_taken_and_so_is_its_fold(self):
        # docs §2.7/§2.14: 萌典補詞 rows count as committed overlay rows: step 1 takes the word whatever its reading, step 6 takes a variant that folds onto it
        line = lambda w, r: f"{'-'.join(r)}\t{w}\t-7.0\t萌典補詞\n"
        w1, w2 = self.fresh(2)
        other = tuple(reversed(B.normalize(w1, self.base.to_syllables(w1))))
        res = self.run_sup(cedict=[w1, w2], committed=[line(w1, other)])
        self.assertEqual(self.written(res), {w2})                                  # w1 is taken although the candidate's reading differs from the row's
        self.assertEqual(res[2]["drop"]["1 taken"], 1)
        c = next(c for c in self.chars if "臺" + c not in self.taken and "台" + c not in self.taken
                 and self.base.to_syllables("臺" + c)[0] == self.base.to_syllables("台" + c)[0])
        a, f = "臺" + c, "台" + c
        res = self.run_sup(cedict=[a], committed=[line(f, B.normalize(f, self.base.to_syllables(f)))])
        self.assertEqual(self.written(res), set())
        self.assertIn(("6", a, f), res[1])

    def test_a_fold_target_that_the_usage_rule_removed_does_not_remove_the_word(self):
        # 臺X and 台X fold to the same string and share a reading; only the Taiwan-form target 台X being a kept candidate removes 臺X (docs §2.14 step 6)
        c = next(c for c in self.chars if "臺" + c not in self.taken and "台" + c not in self.taken
                 and self.base.to_syllables("臺" + c)[0] == self.base.to_syllables("台" + c)[0])
        a, f = "臺" + c, "台" + c
        both = self.run_sup(cedict=[a, f])
        self.assertEqual(self.written(both), {f})
        self.assertIn(("6", a, f), both[1])
        weak = self.run_sup(cedict=[a, f], use={f: (0, 0)})                   # the target lacks the usage: it is no target, the original stays
        self.assertEqual(self.written(weak), {a})

    def test_a_word_is_a_twin_when_only_the_to_syllables_reading_matches_the_base_twin(self):
        # the reading written for w differs from the base twin's; the reading that to_syllables guesses (today's reading) is the twin's: still a twin
        for b in sorted(self.base.by_word):
            if len(b) == 2 and b[0] == "台" and b[1] in self.base.by_word and "臺" + b[1] not in self.taken:
                w = "臺" + b[1]
                old = tuple(B.normalize(w, self.base.to_syllables(w)))
                if b in [x for x, _ in self.base.by_reading.get(old, ())] and len(set(old)) == 2:
                    break
        else:
            self.fail("no base word fits the setup")
        other = list(reversed(old))
        res = self.run_sup(cedict=[w], pick=self.pick({w: other}))
        self.assertEqual(self.written(res), set())
        self.assertIn(("5 twin", w, b), res[1])

    def test_whole_word_simplified_and_headword_exemptions_are_not_given_to_a_supplement_word(self):
        # a Moedict headword gets no exemption: the Cantonese rule, the S2n step and phrase_twin all see an empty headword set (docs §2.14 step 1, 5, 7)
        canto = next(c for c in B.CANTO_CHARS if c in self.base.by_word)
        wc = canto + self.chars[0]
        ws, wp = self.fresh(2)
        target = next(b for b in self.base.by_word if len(b) == 2)
        conv = ({wp: target}, {}, 2)                                              # phrase table: wp is the whole-word Simplified form of a base word
        res = self.run_sup(cedict=[wc, ws, wp], moe={wc, ws, wp}, conv=conv,
                           patches=[mock.patch.object(bc, "is_simplified", lambda t: t == ws), mock.patch.object(bc, "convert", lambda t, *a: "X" + t)])
        self.assertEqual(self.written(res), set())
        self.assertEqual([(a, w) for a, w, _ in res[1]], [("5 s2n", ws), ("7", wp)])   # wc is out at step 1 (counted, not listed)
        self.assertEqual(res[2]["drop"]["1 canto"], 1)

    def test_the_overlay_drop_list_is_step_8(self):
        a, b = self.fresh(2)
        res = self.run_sup(cedict=[a, b], patches=[mock.patch.object(B, "drop_list", lambda words, path=None: {a: "-"})])
        self.assertEqual(self.written(res), {b})
        self.assertIn(("8", a, "-"), res[1])

    def test_cedict_with_another_hash_stops_the_build_and_only_the_first_column_is_read(self):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "c.gz")
            with gzip.open(path, "wt", encoding="utf-8") as f:
                f.write("#! version=1\n# comment\n甲乙 甲乙 [jia3 yi3] /first/\n丙丁 丙丁 [bing3 ding1] /second/\n")
            with self.assertRaisesRegex(SystemExit, "SHA-256 mismatch"):
                B.load_cedict(path)
            with mock.patch.object(B, "CEDICT_SHA256", B.sha256_file(path)):
                self.assertEqual(B.load_cedict(path), {"甲乙", "丙丁"})

    def test_tails_only_keeps_every_other_row_in_order_and_puts_the_supplement_before_colloq_and_the_tail(self):
        with open(B.OUT, encoding="utf-8") as f:
            kept = [l for l in f if l.rstrip("\n").split("\t")[3] not in ("manual", "slang", "colloq", B.SUPPLEMENT_SRC)]
        w = self.fresh()
        mine = f"{'-'.join(B.normalize(w, self.base.to_syllables(w)))}\t{w}\t-7.0\t補詞\n"
        seen = []
        with tempfile.TemporaryDirectory() as d:
            old = os.path.join(d, "o.tsv")
            open(old, "w", encoding="utf-8").writelines(kept[:500] + [mine.replace("-7.0", "-9.0")])    # a stale 補詞 row of an earlier build
            sup = lambda committed: seen.append(committed) or [mine]
            got = B.rebuild_tails(out=old, supplement=sup)
            self.assertEqual(got[:500], kept[:500])                                  # nothing before the supplement changes
            self.assertEqual(got[500], mine)                                         # the stale row is gone, the new one follows the kept rows
            self.assertEqual([l for l in got if l.endswith("補詞\n")], [mine])
            self.assertEqual(seen[0], kept[:500])                                    # the supplement sees the committed rows without the 補詞 ones
            open(old, "w", encoding="utf-8").writelines(got)
            self.assertEqual(B.rebuild_tails(out=old, supplement=sup), got)          # a second build over its own output is the same
            self.assertEqual(B.rebuild_tails(out=old), got)                          # without the flag the 補詞 rows are kept like the other generated rows

    def test_the_count_is_the_substring_count_even_at_the_end_of_a_line(self):
        # a slice at the end of a line is cut short; cut short to an equal of a shorter candidate it used to count once per longer length (3 became 19)
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "c.txt")
            open(p, "w", encoding="utf-8").write("甲乙\n丙甲乙\n甲乙丁\n")
            cand = {"甲乙", "甲乙丁", "丙甲乙", "丙甲乙丁甲乙", "乙丁", "甲乙丁戊己庚辛壬癸子"}
            want = collections.Counter({"甲乙": 3, "甲乙丁": 1, "丙甲乙": 1, "乙丁": 1})
            for jobs in (1, 2):
                self.assertEqual(+B.count_substrings([p], cand, jobs), want, jobs)
            with open(p, "a", encoding="utf-8") as f:
                f.write("甲乙甲乙甲\n")                                              # overlapping occurrences count, a candidate never spans two lines
            self.assertEqual(B.count_substrings([p], {"甲乙", "乙甲"}, 1), collections.Counter({"甲乙": 5, "乙甲": 2}))

    def test_a_missing_cedict_says_where_to_put_it(self):
        with tempfile.TemporaryDirectory() as d, self.assertRaisesRegex(SystemExit, "put cedict_1_0_ts_utf-8_mdbg.txt.gz"):
            B.load_cedict(os.path.join(d, "absent.gz"))

    def test_the_flags(self):
        for argv in (["--supplement"], ["--tails-only", "--supplement"], ["--tails-only", "--supplement", "--supplement-wiki", "w"],
                     ["--supplement-wiki", "w"], ["--supplement-corpus", "c"], ["--tails-only", "--jobs", "4"], ["--jobs", "1"], ["--supplement", "--supplement-wiki", "w", "--supplement-corpus", "c"]):
            with mock.patch.object(sys, "argv", ["build_overlay.py", *argv]), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as e:
                B.main()
            self.assertEqual(e.exception.code, 2, argv)


class BuildFlags(unittest.TestCase):
    """build() on synthetic dumps over the committed base: the default output is the old method's, the new flags change only what they say."""
    @classmethod
    def setUpClass(cls):
        cls.base = ime.Lexicon(B.BASE)
        chars = sorted(w for w in cls.base.by_word if B.MANUAL_WORD.match(w) and len(w) == 1 and w not in "一不和")[:300]
        taken = B.other_layers() | B.manual_words()
        pairs = (a + b for a, b in itertools.product(chars, chars) if a + b not in cls.base.by_word and a + b not in taken)
        # two wiktionary titles (their syllables differ pairwise so a reversed reading is a different reading)
        picked = [w for w in itertools.islice(pairs, 200) if len(set(cls.base.to_syllables(w))) == 2]
        cls.title, cls.other = picked[0], picked[1]
        cls.words = picked[2:]                      # more candidates for the cases of docs/spec/lexicon-and-packs.md §2.8 (each has two different syllables, none is in a layer)
        cls.chars = chars
        # a word with 不 that gets an automatic sandhi row (不 before a fourth tone), a word ending in 罷 (several non-neutral readings, one neutral)
        cls.bu = next(w for w in ("不" + c for c in chars) if w not in cls.base.by_word and w not in taken and cls.base.to_syllables(w)
                      and B.sandhi_variant(w, B.normalize(w, cls.base.to_syllables(w))))
        cls.ba = next(w for w in (c + "罷" for c in chars) if w not in cls.base.by_word and w not in taken and cls.base.to_syllables(w))

    check, gap = (), ()

    def build(self, *args, extra_moe=None, simp=(), titles=(), concised=None, jp=(), tones=None, **kw):
        """concised: {word: B.Concised} for the mocked load_concised; jp: the Japanese-form drop set; tones: a replacement for B.base_tones."""
        d = tempfile.mkdtemp(); self.addCleanup(__import__("shutil").rmtree, d)
        wikt = os.path.join(d, "t.gz")
        with gzip.open(wikt, "wt", encoding="utf-8") as f:
            f.write(f"{self.title}\n{self.other}\n" + "".join(f"{t}\n" for t in titles))
        empty = os.path.join(d, "e.gz")
        gzip.open(empty, "wt").close()
        moe = {self.title: tuple(reversed(self.base.to_syllables(self.title))), **(extra_moe or {})}
        unsure = lambda w: w in self.check or w in self.gap                       # an unsure word gets a different tentative reading (reversed)
        stub = mock.Mock(); stub.read = lambda w: ((list(reversed(self.base.to_syllables(w))) if unsure(w) else list(self.base.to_syllables(w))),
                                                   ["unsure"] if w in self.check else [], ["gap"] if w in self.gap else [])
        patches = [mock.patch.object(B, "fetch", lambda name: wikt if name == "enwiktionary" else empty), mock.patch.object(bc, "load_conv", lambda: None),
                   mock.patch.object(B, "moe_titles", lambda: set()), mock.patch.object(readings, "moe_primary", lambda: moe),
                   mock.patch.object(readings, "make_reader", lambda lex, **kw: stub), mock.patch.object(bc, "TRAD_SIMP_ONLY", set(simp)),
                   mock.patch.object(B, "load_concised", lambda: concised or {}), mock.patch.object(B, "jp_drop_set", lambda chars, path=None: set(jp))]
        if tones is not None:
            patches.append(mock.patch.object(B, "base_tones", lambda *a: tones))
        with contextlib.ExitStack() as st, contextlib.redirect_stdout(io.StringIO()):
            for p in patches:
                st.enter_context(p)
            return B.build(*args, reading_report=kw.get("report") and os.path.join(d, "r.tsv"), lexgap=kw.get("lexgap")), d

    def row(self, rows, w):
        return [r for r in rows if r.split("\t")[1] == w]

    def test_default_is_the_old_method(self):
        (rows, _, _, jp_removed), _ = self.build(jp={self.title[0]})        # the drop set is not even read without --moedict-readings
        self.assertEqual(jp_removed, [])
        want = B.normalize(self.title, self.base.to_syllables(self.title))
        self.assertEqual(self.row(rows, self.title), [f"{'-'.join(want)}\t{self.title}\t{B.SCORE[2]!r}\twikt\n"])
        self.assertFalse([r for r in rows if r.endswith("萌典補詞\n")])
        self.assertTrue(self.row(rows, self.other))                              # a word outside Moedict is written too
        tags = [r.rstrip("\n").split("\t")[3] for r in rows]
        tail = tags[tags.index("manual"):]
        self.assertEqual(tail, sorted(tail, key=("manual", "slang").index))   # the tail is the manual rows, then the slang rows (docs/spec/lexicon-and-packs.md §2.10)

    def lexgap_file(self, text):
        d = tempfile.mkdtemp(); self.addCleanup(__import__("shutil").rmtree, d)
        p = os.path.join(d, "lexgap-add.tsv")
        open(p, "w", encoding="utf-8").write(text)
        return p

    def test_without_lexgap_the_code_is_not_reached_and_an_empty_list_changes_nothing(self):
        (plain, *_), _ = self.build()
        with mock.patch.object(B, "lexgap_rows", side_effect=AssertionError("called")):
            (again, *_), _ = self.build()
        (empty, *_), _ = self.build(lexgap=self.lexgap_file("# nothing\n"))
        self.assertEqual((plain, empty), (again, plain))
        self.assertFalse([r for r in plain if r.endswith("\tlexgap\n")])

    def test_a_word_of_a_pack_or_the_names_layer_or_an_earlier_row_stops_the_build_on_any_reading(self):
        w = self.words[-2]
        line = lambda x, syls: f"{'-'.join(syls)}\t{x}\t-1.0\tlexgap\n"
        own = B.normalize(w, self.base.to_syllables(w))
        real = B.other_layers()
        with mock.patch.object(B, "other_layers", lambda: real | {w}), self.assertRaisesRegex(SystemExit, "already in"):
            self.build(lexgap=self.lexgap_file(line(w, own)))
        other = list(reversed(B.normalize(self.title, self.base.to_syllables(self.title))))   # the title's row is written on the other reading
        with self.assertRaisesRegex(SystemExit, "already in"):
            self.build(lexgap=self.lexgap_file(line(self.title, other)))

    def test_an_empty_lexgap_path_and_lexgap_with_tails_only_are_usage_errors(self):
        for argv in (["--lexgap", ""], ["--lexgap", "x.tsv", "--tails-only"]):
            with mock.patch.object(sys, "argv", ["build_overlay.py", *argv]), mock.patch.object(B, "build", side_effect=AssertionError("built")), \
                    mock.patch.object(B, "rebuild_tails", side_effect=AssertionError("rebuilt")), contextlib.redirect_stderr(io.StringIO()), \
                    self.assertRaises(SystemExit) as e:
                B.main()
            self.assertEqual(e.exception.code, 2, argv)

    def test_lexgap_rows_sit_after_the_generated_rows_and_before_the_manual_tail(self):
        w, bu = self.words[-1], self.bu
        text = "".join(f"{'-'.join(B.normalize(x, self.base.to_syllables(x)))}\t{x}\t-1.0\tlexgap\n" for x in (w, bu))
        (rows, *_), _ = self.build(lexgap=self.lexgap_file(text))
        tags = [r.rstrip("\n").split("\t")[3] for r in rows]
        first, last = tags.index("lexgap"), len(tags) - 1 - tags[::-1].index("lexgap")
        self.assertLess(tags.index("wikt"), first)
        self.assertLess(last, tags.index("manual"))
        self.assertEqual(tags[first:last + 1], ["lexgap"] * (last - first + 1))
        score = B.length_scores(self.base)
        self.assertEqual([float(r.split("\t")[2]) for r in self.row(rows, w)], [score[len(w)]])         # length_scores, no manual bonus
        self.assertEqual(len(self.row(rows, bu)), 2)                                                      # 不 gets its sandhi row from overlay_rows

    def test_a_lexgap_word_that_is_already_written_stops_the_build(self):
        x = self.title                                                    # a wiktionary title the build writes
        line = f"{'-'.join(B.normalize(x, self.base.to_syllables(x)))}\t{x}\t0\tlexgap\n"
        with self.assertRaises(SystemExit):
            self.build(lexgap=self.lexgap_file(line))

    def test_moedict_readings_and_report(self):
        (rows, _, _, _), d = self.build(True, report=True)
        old = B.normalize(self.title, self.base.to_syllables(self.title))
        new = B.normalize(self.title, tuple(reversed(self.base.to_syllables(self.title))))
        self.assertEqual(self.row(rows, self.title)[0].split("\t")[0], "-".join(new))
        self.assertEqual(self.row(rows, self.other)[0].split("\t")[0], "-".join(B.normalize(self.other, self.base.to_syllables(self.other))))   # not in Moedict: readings.py
        report = open(os.path.join(d, "r.tsv"), encoding="utf-8").read().splitlines()
        self.assertEqual(report[1:], [f"{self.title}\t{' '.join(old)}\t{' '.join(new)}\tmoedict"])

    def test_check_and_gap_words_from_readings_py_keep_their_reading_and_are_listed(self):
        old = "-".join(B.normalize(self.other, self.base.to_syllables(self.other)))
        for kind in ("CHECK", "GAP"):
            self.check, self.gap = ({self.other}, ()) if kind == "CHECK" else ((), {self.other})
            (rows, _, _, _), d = self.build(True, report=True)
            self.assertEqual([r.split("\t")[0] for r in self.row(rows, self.other)], [old])   # still written, with the reading it has today
            self.assertIn(self.title, {r.split("\t")[1] for r in rows})              # a Moedict word never goes through readings.py
            report = open(os.path.join(d, "r.tsv"), encoding="utf-8").read().splitlines()
            self.assertIn(f"{kind} (kept)", {l.split("\t")[3] for l in report[1:] if l.split("\t")[0] == self.other})
        self.check = self.gap = ()

    def test_a_variant_is_removed_by_its_old_reading_even_when_moedict_gives_another(self):
        base = self.base
        tai = next(w for w in sorted(base.by_word) if len(w) == 2 and "台" in w and B.MANUAL_WORD.match(w) and w.replace("台", "臺") not in base.by_word
                   and len(set(base.to_syllables(w))) == 2)
        variant = tai.replace("台", "臺")
        self.title, saved = variant, self.title                                 # the wiktionary title is the variant; Moedict reverses its reading
        try:
            (rows, _, vrem, _), _ = self.build(True)
        finally:
            self.title = saved
        self.assertNotIn(variant, {r.split("\t")[1] for r in rows})
        self.assertIn(variant, {l.split("\t")[0] for l in vrem})

    # --- docs/spec/lexicon-and-packs.md §2.8: concised dictionary first, neutral tone kept twice, Japanese forms out ---
    NEUTRAL = "ㄇㄚ˙"

    def syls(self, w):
        return list(B.normalize(w, self.base.to_syllables(w)))

    def written(self, rows, w):
        """[(reading, score)] of a word's rows, in file order."""
        return [(r.split("\t")[0], float(r.split("\t")[2])) for r in rows if r.split("\t")[1] == w]

    def report(self, d):
        return open(os.path.join(d, "r.tsv"), encoding="utf-8").read().splitlines()[1:]

    def test_the_concised_reading_beats_moedict_and_the_report_names_the_source(self):
        w = self.words[0]
        old = self.syls(w); new = old[::-1]
        (rows, _, _, _), d = self.build(True, report=True, titles=[w], extra_moe={w: tuple(old)}, concised={w: B.Concised(new, [])})
        self.assertEqual(self.written(rows, w), [("-".join(new), B.SCORE[2])])
        self.assertIn(f"{w}\t{' '.join(old)}\t{' '.join(new)}\tconcised", self.report(d))

    def test_a_concised_variant_that_only_differs_by_the_sandhi_of_one_or_bu_is_not_written(self):
        w = self.bu
        main = self.syls(w)
        var = B.sandhi_variant(w, main)
        (rows, _, _, _), d = self.build(True, report=True, titles=[w], concised={w: B.Concised(main, [("變", var)])})
        want = B.overlay_rows(w, main, B.SCORE[2], "wikt")
        self.assertEqual(len(want), 2)                                          # the automatic sandhi row is the only second row
        self.assertEqual([r for r in rows if r.split("\t")[1] == w], want)
        self.assertFalse([l for l in self.report(d) if l.startswith(w + "\t")])  # a sandhi-only variant is not even listed

    def test_a_neutral_concised_variant_is_a_second_row_with_the_same_score_after_the_base_tone(self):
        w = self.words[1]
        main = self.syls(w); neu = [main[0], self.NEUTRAL]
        self.assertIn(self.NEUTRAL, B.base_syllables(self.base))
        (rows, _, _, _), d = self.build(True, report=True, titles=[w], concised={w: B.Concised(main, [("變", neu)])})
        self.assertEqual(self.written(rows, w), [("-".join(main), B.SCORE[2]), ("-".join(neu), B.SCORE[2])])
        self.assertIn(f"{w}\t{' '.join(main)}\t{' '.join(neu)}\t第二列（簡編本變／語音）", self.report(d))

    def test_a_spoken_variant_is_a_second_row_only_when_it_is_valid_and_the_other_kinds_are_listed(self):
        ok, bad, also, tone = self.words[2:6]
        c = {}
        for w, kind, var in ((ok, "語音", self.syls(ok)[::-1]), (bad, "語音", ["jia3", self.syls(bad)[1]]), (also, "又音", self.syls(also)[::-1]),
                             (tone, "變", self.syls(tone)[::-1])):          # a 變 that is neither sandhi nor neutral
            c[w] = B.Concised(self.syls(w), [(kind, var)])
        (rows, _, _, _), d = self.build(True, report=True, titles=[ok, bad, also, tone], concised=c)
        self.assertEqual(len(self.written(rows, tone)), 1)
        self.assertEqual(self.written(rows, ok), [("-".join(self.syls(ok)), B.SCORE[2]), ("-".join(self.syls(ok)[::-1]), B.SCORE[2])])
        self.assertEqual(len(self.written(rows, bad)), 1)                       # a syllable the base does not have: not written
        self.assertEqual(len(self.written(rows, also)), 1)                      # 又音 is never written, only listed
        rep = self.report(d)
        self.assertIn(f"{also}\t{' '.join(self.syls(also))}\t{' '.join(self.syls(also)[::-1])}\t簡編本又音（不寫）", rep)
        self.assertTrue(any(l.startswith(bad + "\t") and "有基底沒有的音節，不寫" in l for l in rep))

    def test_a_concised_reading_the_base_cannot_spell_falls_back_to_moedict_and_the_report_says_why(self):
        miss, short = self.words[6:8]
        c = {miss: B.Concised(["jia3", self.syls(miss)[1]], []), short: B.Concised([self.syls(short)[0]], [])}
        moe = {w: tuple(self.syls(w)[::-1]) for w in (miss, short)}
        (rows, _, _, _), d = self.build(True, report=True, titles=[miss, short], extra_moe=moe, concised=c)
        for w, why in ((miss, "有基底沒有的音節"), (short, "音節數不等於字數")):
            self.assertEqual(self.written(rows, w), [("-".join(self.syls(w)[::-1]), B.SCORE[2])])
            self.assertIn(f"{w}\t{' '.join(self.syls(w))}\t{' '.join(self.syls(w)[::-1])}\tmoedict (簡編本不合：{why})", self.report(d))

    def test_the_real_base_gives_the_same_rime_base_tone_and_a_neutral_without_one_stays_neutral(self):
        tones = B.base_tones()
        row = lambda w, s: B.tone_row(w, s, tones)[0]
        self.assertEqual(row("桌子", ["ㄓㄨㄛ", "ㄗ˙"]), ["ㄓㄨㄛ", "ㄗˇ"])                  # docs/spec/decoder.md §8.3 examples
        self.assertEqual(row("石頭", ["ㄕˊ", "ㄊㄡ˙"]), ["ㄕˊ", "ㄊㄡˊ"])
        self.assertEqual(row("我們", ["ㄨㄛˇ", "ㄇㄣ˙"]), ["ㄨㄛˇ", "ㄇㄣˊ"])
        self.assertEqual(row("你和", ["ㄋㄧˇ", "ㄏㄜ˙"]), ["ㄋㄧˇ", "ㄏㄜˊ"])                # 和 has ㄏㄢˋ (-3.0) too, but that is another rime
        self.assertEqual(row("丁罷", ["ㄉㄧㄥ", "ㄅㄚ˙"]), ["ㄉㄧㄥ", "ㄅㄚˋ"])
        self.assertEqual(row("桌子的", ["ㄓㄨㄛ", "ㄗ˙", "ㄉㄜ˙"]), ["ㄓㄨㄛ", "ㄗˇ", "ㄉㄜ˙"])      # mixed: 子 changes, 的 (only ㄉㄧˊ ㄉㄧˋ, another rime) keeps its neutral syllable
        for w, s, why in (("一定的", ["ㄧ", "ㄉㄧㄥˋ", "ㄉㄜ˙"], "沒有同韻的非輕聲讀音"), ("好了", ["ㄏㄠˇ", "ㄌㄜ˙"], "沒有同韻的非輕聲讀音"),
                          ("對著", ["ㄉㄨㄟˋ", "ㄓㄜ˙"], "沒有同韻的非輕聲讀音"), ("怎麼樣", ["ㄗㄣˇ", "ㄇㄜ˙", "ㄧㄤˋ"], "沒有同韻的非輕聲讀音")):
            self.assertEqual(B.tone_row(w, s, tones), (None, why), w)                         # nothing to change: no base-tone row, and no toneless ㄉㄜ ㄌㄜ ㄓㄜ ㄇㄜ

    def test_a_neutral_reading_also_gets_its_base_tone_row_first_whatever_the_source(self):
        w = self.ba
        a = self.syls(w)[0]
        neutral = [a, "ㄅㄚ˙"]
        for kw in ({"extra_moe": {w: tuple(neutral)}}, {"concised": {w: B.Concised(neutral, [])}}):
            (rows, _, _, _), d = self.build(True, report=True, titles=[w], **kw)
            self.assertEqual(self.written(rows, w), [(f"{a}-ㄅㄚˋ", B.SCORE[2]), (f"{a}-ㄅㄚ˙", B.SCORE[2])])
            self.assertIn(f"{w}\t{a} ㄅㄚ˙\t{a} ㄅㄚˋ\t輕聲本調列（排在前；同韻最高分）", self.report(d))

    def test_a_neutral_character_without_a_same_rime_reading_gets_no_second_row_and_the_report_says_so(self):
        w = self.ba
        a = self.syls(w)[0]
        (rows, _, _, _), d = self.build(True, report=True, titles=[w], extra_moe={w: (a, "ㄅㄚ˙")}, tones={})
        self.assertEqual(self.written(rows, w), [(f"{a}-ㄅㄚ˙", B.SCORE[2])])
        self.assertIn(f"{w}\t{a} ㄅㄚ˙\t\t輕聲無本調（沒有同韻的非輕聲讀音，不寫第二列）", self.report(d))

    def test_the_concised_variant_that_is_the_base_tone_of_a_neutral_main_reading_is_the_base_tone_row(self):
        w = self.ba
        a = self.syls(w)[0]
        c = {w: B.Concised([a, "ㄅㄚ˙"], [("變", [a, "ㄅㄚˇ"])])}                  # the dictionary says ㄅㄚˇ although the guess would be ㄅㄚˋ
        (rows, _, _, _), d = self.build(True, report=True, titles=[w], concised=c)
        self.assertEqual(self.written(rows, w), [(f"{a}-ㄅㄚˇ", B.SCORE[2]), (f"{a}-ㄅㄚ˙", B.SCORE[2])])
        rep = self.report(d)
        self.assertIn(f"{w}\t{a} ㄅㄚ˙\t{a} ㄅㄚˇ\t輕聲本調列（排在前；簡編本變）", rep)
        self.assertFalse([l for l in rep if l.startswith(w + "\t") and "不寫" in l])   # it is the base-tone row, not a variant that is left out
        c = {w: B.Concised([a, "ㄅㄚ˙"], [("變", ["ㄅㄚˇ", "ㄅㄚˇ"])])}              # it also changes a syllable that is not neutral: not the pair, the guess stays
        (rows, _, _, _), d = self.build(True, report=True, titles=[w], concised=c)
        self.assertEqual(self.written(rows, w), [(f"{a}-ㄅㄚˋ", B.SCORE[2]), (f"{a}-ㄅㄚ˙", B.SCORE[2])])
        self.assertTrue([l for l in self.report(d) if l.startswith(w + "\t") and "不寫" in l])

    def test_a_neutral_variant_must_keep_every_non_neutral_syllable_of_the_main_reading(self):
        ok, bad = self.words[8:10]
        main = {w: self.syls(w) for w in (ok, bad)}
        c = {ok: B.Concised(main[ok], [("變", [main[ok][0], self.NEUTRAL])]),
             bad: B.Concised(main[bad], [("變", [main[bad][1], self.NEUTRAL])])}    # the first syllable differs as well
        (rows, _, _, _), d = self.build(True, report=True, titles=[ok, bad], concised=c)
        self.assertEqual(len(self.written(rows, ok)), 2)
        self.assertEqual(len(self.written(rows, bad)), 1)
        self.assertTrue([l for l in self.report(d) if l.startswith(bad + "\t") and "簡編本變（不是輕聲也不是" in l])

    def test_a_word_with_a_dropped_japanese_form_is_not_written_and_is_recorded(self):
        w = self.other
        (rows, _, _, jp_removed), _ = self.build(True, jp={w[1]})
        self.assertFalse(self.row(rows, w))
        self.assertEqual(jp_removed, [f"{w}\t{'-'.join(self.syls(w))}\t{w[1]}\n"])
        self.assertTrue(self.row(rows, self.title))                              # the others are untouched

    def test_the_dictionary_lookup_uses_the_standard_form_of_a_variant_character_but_the_word_written_stays(self):
        base = self.base
        for v, std in bc.MERGE.items():
            pair = [(v + c, std + c) for c in self.chars if len(v) == len(std) == 1 and v in base.by_word and std in base.by_word
                    and v + c not in base.by_word and std + c not in base.by_word and base.to_syllables(v + c) and len(set(base.to_syllables(v + c))) == 2]
            if pair:
                break
        wv, ws = pair[0]
        new = self.syls(wv)[::-1]
        (rows, _, _, _), _ = self.build(True, titles=[wv], concised={ws: B.Concised(new, [])})
        self.assertEqual(self.written(rows, wv), [("-".join(new), B.SCORE[2])])
        self.assertFalse(self.row(rows, ws))

    def score(self, n):
        return B.length_scores(self.base)[n]


class ConcisedSources(unittest.TestCase):
    """The two pinned sources of docs/spec/lexicon-and-packs.md §2.8: the concised dictionary (an xlsx in a zip) and OpenCC JPShinjitaiCharacters.txt."""
    NS = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"

    def zip_with(self, d, rows):
        """A zip holding one xlsx; rows are lists of str (shared string), int (number) or None (empty cell), columns A, B, ..."""
        strings = []
        def cell(i, j, v):
            ref = f"{'ABCDEFG'[j]}{i}"
            if v is None:
                return ""
            if isinstance(v, int):
                return f'<c r="{ref}"><v>{v}</v></c>'
            strings.append(v)
            return f'<c r="{ref}" t="s"><v>{len(strings) - 1}</v></c>'
        sheet = "".join(f'<row r="{i}">{"".join(cell(i, j, v) for j, v in enumerate(r))}</row>' for i, r in enumerate(rows, 1))
        inner = io.BytesIO()
        with zipfile.ZipFile(inner, "w") as x:
            x.writestr("xl/sharedStrings.xml", f'<sst xmlns="{self.NS}">' + "".join(f'<si><t xml:space="preserve">{t}</t></si>' for t in strings) + "</sst>")
            x.writestr("xl/worksheets/sheet1.xml", f'<worksheet xmlns="{self.NS}"><sheetData>{sheet}</sheetData></worksheet>')
        path = os.path.join(d, "c.zip")
        with zipfile.ZipFile(path, "w") as z:
            z.writestr("c.xlsx", inner.getvalue())
        return path

    def test_load_concised_finds_the_columns_by_header_takes_the_smallest_order_and_converts_the_neutral_mark(self):
        header = ["字詞號", "注音一式", "字詞名", "變體注音", "多音排序", "變體類型 1:變 2:又音 3:語音 4:讀音"]
        rows = [header,
                ["1", "ㄐㄧㄚˇ\u3000ㄧˇ", "甲乙", None, 2, None],                    # first in the file, second reading
                ["2", "ㄅㄧㄥˇ ˙ㄉㄧㄥ", "甲乙", "ㄅㄧㄥˇ ㄉㄧㄥ", 1, "語音 "],            # the smallest 多音排序: this row, with its own variant
                ["3", "ㄨˋ\u3000ㄍㄜ", "戊己", "ㄨˋ\u3000ㄍㄜ˙", 0, "又音"],
                ["4", "ㄨˋ ㄍㄜˇ", "戊己", None, 0, None]]                             # same order: the first in the file stays
        with tempfile.TemporaryDirectory() as d:
            path = self.zip_with(d, rows)
            with mock.patch.object(B, "CONCISED_SHA256", B.sha256_file(path)):
                got = B.load_concised(path)
        self.assertEqual(got, {"甲乙": B.Concised(["ㄅㄧㄥˇ", "ㄉㄧㄥ˙"], [("語音", ["ㄅㄧㄥˇ", "ㄉㄧㄥ"])]),
                               "戊己": B.Concised(["ㄨˋ", "ㄍㄜ"], [("又音", ["ㄨˋ", "ㄍㄜ˙"])])})

    def load(self, rows):
        with tempfile.TemporaryDirectory() as d:
            path = self.zip_with(d, rows)
            with mock.patch.object(B, "CONCISED_SHA256", B.sha256_file(path)):
                return B.load_concised(path)

    def test_a_blank_order_sorts_after_every_number_and_a_float_order_is_read(self):
        header = ["字詞名", "多音排序", "注音一式", "變體類型", "變體注音"]
        got = self.load([header,
                         ["甲乙", None, "ㄅㄧㄥˇ ㄉㄧㄥ", None, None],              # blank: last, although first in the file
                         ["甲乙", 7, "ㄐㄧㄚˇ ㄧˇ", None, None],
                         ["丙丁", None, "ㄨˋ ㄍㄜ", None, None],                    # a blank order alone still gives the word
                         ["戊己", "2.0", "ㄒㄧㄡ ㄍㄜ", None, None],                # "2.0" as text: float() reads it
                         ["戊己", "10", "ㄨˋ ㄧ", None, None]])                      # 10 > 2.0 numerically (not as strings)
        self.assertEqual(got["甲乙"].syls, ["ㄐㄧㄚˇ", "ㄧˇ"])
        self.assertEqual(got["丙丁"].syls, ["ㄨˋ", "ㄍㄜ"])
        self.assertEqual(got["戊己"].syls, ["ㄒㄧㄡ", "ㄍㄜ"])

    def test_a_missing_header_column_stops_the_build_and_names_it(self):
        with self.assertRaises(SystemExit) as cm:
            self.load([["字詞名", "多音排序", "注音一式", "變體類型"], ["甲乙", 1, "ㄐㄧㄚˇ ㄧˇ", None]])
        self.assertIn("變體注音", str(cm.exception))

    def test_a_file_with_the_wrong_hash_stops_the_build(self):
        with tempfile.TemporaryDirectory() as d:
            path = self.zip_with(d, [["字詞名", "多音排序", "注音一式", "變體類型", "變體注音"]])
            with self.assertRaises(SystemExit):
                B.load_concised(path)                                              # the real CONCISED_SHA256 is not this file's
            open(os.path.join(d, "jp.txt"), "w", encoding="utf-8").write("両\t兩\n")
            with self.assertRaises(SystemExit):
                B.jp_drop_set(set(), os.path.join(d, "jp.txt"))

    def test_jp_drop_set_keeps_self_mapped_characters_and_characters_the_dictionaries_use(self):
        text = "# comment\n\n両\t兩\n万\t萬\n台\t臺 台\n体\t體\n"
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "jp.txt")
            open(path, "w", encoding="utf-8").write(text)
            with mock.patch.object(B, "JP_SHA256", B.sha256_file(path)):
                self.assertEqual(B.jp_drop_set({"体"}, path), {"両", "万"})        # 台 maps to itself too; 体 is in a dictionary headword


class RuleKeepChars(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §2.8 驗收：規則（readings.py）改音時，為、町、蛤、吧、萎、凊 這幾個字保留原讀音，其他字照規則。"""
    def test_a_kept_character_stays_and_the_others_change(self):
        base = ime.Lexicon(B.BASE)
        w = next(x for x in ("頗為", "因為", "作為") if base.to_syllables(x) is not None)
        today = B.normalize(w, base.to_syllables(w))
        other = "ㄅㄚ" if today[0] != "ㄅㄚ" else "ㄅㄚˇ"           # the rule's reading differs at both positions
        wei = "ㄨㄟˋ" if today[1] != "ㄨㄟˋ" else "ㄨㄟˊ"
        stub = mock.Mock(); stub.read = lambda x: ([other, wei], [], [])
        with mock.patch.object(readings, "make_reader", lambda lex, **kw: stub):
            pick = B.reading_picker(base, B.base_syllables(base), {}, {}, lambda t: t)
            got = pick(w)
        self.assertEqual((got.syls, got.how), ([other, today[1]], "readings.py"))


class ToneRow(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §2.8「輕聲」（和 docs/spec/decoder.md §8.3 同一條規則）：本調＝同韻（去掉聲調後相同）的非輕聲單字讀音裡分數最高的；
    平手取這個字自己的列在檔案裡最前面的；沒有同韻的非輕聲讀音時那個位置保留輕聲，整個詞沒有任何位置能換就不寫（回 None）。合成的基底檔。"""
    BASE_TEXT = """# format
_ctrl_x ! 0.0
ㄗ˙ 子 -5
ㄗ 子 -3
ㄗˇ 子 -3
ㄗㄜˇ 子 -1
ㄊㄡˊ 頭 -3
ㄊㄡ 頭 -3
ㄊㄡ˙ 頭 -2
ㄉㄜ˙ 的 -1
ㄉㄧˊ 的 -3
ㄉㄧˋ 的 -4
ㄅㄨ˙ 不 -1
ㄅㄨˊ 不 -2
ㄅㄨˋ 不 -3
ㄗˋ 子子 -1
ㄗˋ-ㄗˋ 子 -1
"""

    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "b.txt")
            open(p, "w", encoding="utf-8").write(cls.BASE_TEXT)
            cls.tones = B.base_tones(p)

    def test_base_tones_keeps_the_non_neutral_single_character_readings_in_the_characters_own_file_order(self):
        self.assertEqual(self.tones["子"], [("ㄗ", -3.0), ("ㄗˇ", -3.0), ("ㄗㄜˇ", -1.0)])    # the neutral row, the multi-character word and the dash reading are out
        self.assertEqual(self.tones["頭"], [("ㄊㄡˊ", -3.0), ("ㄊㄡ", -3.0)])

    def test_the_highest_scoring_same_rime_reading_wins_and_a_tie_goes_to_the_earlier_row_of_that_character(self):
        self.assertEqual(B.tone_row("桌子", ["ㄓㄨㄛ", "ㄗ˙"], self.tones), (["ㄓㄨㄛ", "ㄗ"], "同韻最高分"))     # ㄗ and ㄗˇ tie at -3; ㄗ is the earlier row; ㄗㄜˇ (-1) is another rime
        self.assertEqual(B.tone_row("石頭", ["ㄕˊ", "ㄊㄡ˙"], self.tones)[0], ["ㄕˊ", "ㄊㄡˊ"])                  # the other character: ㄊㄡˊ is earlier than ㄊㄡ
        flipped = {"子": [("ㄗˇ", -3.0), ("ㄗ", -3.0)]}
        self.assertEqual(B.tone_row("桌子", ["ㄓㄨㄛ", "ㄗ˙"], flipped)[0], ["ㄓㄨㄛ", "ㄗˇ"])                  # same scores, the order of the character's rows decides, not the dict
        better = {"子": [("ㄗ", -4.0), ("ㄗˇ", -3.0)]}
        self.assertEqual(B.tone_row("桌子", ["ㄓㄨㄛ", "ㄗ˙"], better)[0], ["ㄓㄨㄛ", "ㄗˇ"])                   # a higher score beats an earlier row

    def test_a_position_without_a_same_rime_reading_keeps_its_neutral_syllable_and_a_word_with_nothing_to_change_gets_no_row(self):
        self.assertEqual(B.tone_row("的的", ["ㄉㄜ˙", "ㄉㄜ˙"], self.tones), (None, "沒有同韻的非輕聲讀音"))   # 的 has ㄉㄧˊ ㄉㄧˋ only: not the same rime
        self.assertEqual(B.tone_row("了了", ["ㄌㄜ˙", "ㄌㄜ˙"], self.tones), (None, "沒有同韻的非輕聲讀音"))   # 了 is not in the table at all
        self.assertEqual(B.tone_row("了子", ["ㄌㄜ˙", "ㄗ˙"], self.tones), (["ㄌㄜ˙", "ㄗ"], "同韻最高分，其他輕聲位置保留輕聲"))   # mixed: only 子 changes
        self.assertEqual(B.tone_row("桌子的", ["ㄓㄨㄛ", "ㄗ˙", "ㄉㄜ˙"], self.tones)[0], ["ㄓㄨㄛ", "ㄗ", "ㄉㄜ˙"])
        self.assertEqual(B.tone_row("子頭", ["ㄗˇ", "ㄊㄡ˙"], self.tones)[0], ["ㄗˇ", "ㄊㄡˊ"])                  # only the neutral position changes

    def test_the_result_goes_through_normalize_and_a_given_base_tone_is_used_as_it_is(self):
        self.assertEqual(B.tone_row("對不", ["ㄉㄨㄟˋ", "ㄅㄨ˙"], self.tones)[0], ["ㄉㄨㄟˋ", "ㄅㄨˋ"])           # 不: the highest same-rime row is ㄅㄨˊ (-2), normalize makes it ㄅㄨˋ
        self.assertEqual(B.tone_row("桌子", ["ㄓㄨㄛ", "ㄗ˙"], self.tones, ["ㄓㄨㄛ", "ㄗˇ"]), (["ㄓㄨㄛ", "ㄗˇ"], "簡編本變"))
        self.assertEqual(B.tone_row("對不", ["ㄉㄨㄟˋ", "ㄅㄨ˙"], self.tones, ["ㄉㄨㄟˋ", "ㄅㄨˊ"])[0], ["ㄉㄨㄟˋ", "ㄅㄨˋ"])   # a given row is normalized too
        self.assertEqual(B.tone_row("甲乙", ["ㄐㄧㄚˇ", "ㄧˇ"], self.tones), (None, None))                          # no neutral syllable: no base-tone row


class MainFiles(unittest.TestCase):
    """main() with build() replaced: --check requires the overlay to match and compares a removal report only when it exists, and the default write removes a stale overlay-jp-removed.tsv."""
    def run_main(self, d, *argv):
        paths = {n: os.path.join(d, n) for n in ("OUT", "REMOVED", "VARIANT_REMOVED", "JP_REMOVED")}
        built = (["a\n"], ["b\n"], ["c\n"], ["d\n"])
        with contextlib.ExitStack() as st, contextlib.redirect_stdout(io.StringIO()):
            for n, p in paths.items():
                st.enter_context(mock.patch.object(B, n, p))
            st.enter_context(mock.patch.object(B, "build", lambda *a, **k: built))
            st.enter_context(mock.patch.object(sys, "argv", ["build_overlay.py", *argv]))
            try:
                B.main()
            except SystemExit as e:
                return e.code, paths
        return 0, paths

    def test_check_with_moedict_readings_and_no_jp_file_skips_it_instead_of_crashing(self):
        # The removal reports live in build/overlay/ (untracked): an absent one is reported and not compared, a present one must match.
        with tempfile.TemporaryDirectory() as d:
            for n, text in (("OUT", "a\n"), ("REMOVED", "b\n"), ("VARIANT_REMOVED", "c\n")):
                open(os.path.join(d, n), "w", encoding="utf-8").write(text)
            code, paths = self.run_main(d, "--check", "--moedict-readings")
            self.assertEqual(code, 0)
            self.assertFalse(os.path.exists(paths["JP_REMOVED"]))
            open(paths["JP_REMOVED"], "w", encoding="utf-8").write("d\n")
            self.assertEqual(self.run_main(d, "--check", "--moedict-readings")[0], 0)
            open(paths["JP_REMOVED"], "w", encoding="utf-8").write("other\n")
            self.assertEqual(self.run_main(d, "--check", "--moedict-readings")[0], 1)   # present but different
            self.assertEqual(self.run_main(d, "--check")[0], 0)                     # the default does not look at that file
            open(os.path.join(d, "OUT"), "w", encoding="utf-8").write("changed\n")
            self.assertEqual(self.run_main(d, "--check")[0], 1)                     # the shipped overlay must always match

    def test_a_default_write_removes_a_stale_jp_file_and_the_flag_writes_it(self):
        with tempfile.TemporaryDirectory() as d:
            open(os.path.join(d, "JP_REMOVED"), "w", encoding="utf-8").write("stale\n")
            _, paths = self.run_main(d)
            self.assertFalse(os.path.exists(paths["JP_REMOVED"]))
            self.assertEqual(open(paths["OUT"], encoding="utf-8").read(), "a\n")
            self.run_main(d, "--moedict-readings")
            self.assertEqual(open(paths["JP_REMOVED"], encoding="utf-8").read(), "d\n")


class Cantonese(unittest.TestCase):
    def test_rule(self):
        headwords = {"凝睇"}
        self.assertTrue(B.cantonese("冇陰公", headwords))
        self.assertTrue(B.cantonese("唔該", headwords))
        self.assertTrue(B.cantonese("買餸", headwords), "a character the review added")
        self.assertFalse(B.cantonese("凝睇", headwords), "dictionary headwords stay")
        for w in ("俾斯麥", "羊咩咩", "口眼喎斜", "好嘞", "沒問題"):
            self.assertFalse(B.cantonese(w, headwords), f"{w}: no Cantonese-only character")

    def test_the_shipped_overlay_keeps_only_these_cantonese_character_words(self):
        """The rule's observed result on the committed overlay (the build reads the MOE dictionary, which CI does not have): the
        non-manual words with a CANTO_CHARS character are exactly these dictionary headwords (the 萌典補詞 rows, docs/spec/lexicon-and-packs.md §2.7, bring the tenth, 從諗). Regenerating with another rule or
        dictionary changes this set and has to update it here on purpose."""
        with open(B.OUT, encoding="utf-8") as f:
            words = {l.split("\t")[1] for l in f if l.rstrip("\n").split("\t")[3] not in ("manual", "slang")}
        self.assertEqual({w for w in words if not B.CANTO_CHARS.isdisjoint(w)},
                         {"付畀", "凝睇", "咿唔", "唔篤", "噏呷", "投畀豺虎", "曼睩", "睇眄", "迎睇", "從諗"})


class ShippedOverlay(unittest.TestCase):
    def test_the_tails_are_what_tail_rows_makes_today(self):
        """Without the dumps: overlay-add.tsv ends with the `manual` rows, then the `slang` rows (docs/spec/lexicon-and-packs.md §2.10), and the
        tail equals tail_rows() over the committed overlay-manual.tsv and slang-add.tsv, so editing one file without regenerating fails here."""
        with open(B.OUT, encoding="utf-8") as f:
            lines = f.readlines()
        tags = [l.rstrip("\n").split("\t")[3] for l in lines]
        tail = next((i for i, t in enumerate(tags) if t in ("manual", "slang")), len(lines))
        self.assertEqual(tags[tail:], sorted(tags[tail:], key=("manual", "slang").index), "manual rows, then slang rows, are the tail")
        base = ime.Lexicon(B.BASE)
        taken = set(base.by_word) | {l.split("\t")[1] for l in lines[:tail]}
        self.assertEqual(lines[tail:], B.tail_rows(taken, B.length_scores(base), B.base_syllables(base), fixed=B.fixed_pairs(base)))
        self.assertEqual(lines, B.rebuild_tails())
        self.assertEqual(tags.count("萌典補詞"), 19607, "the fixed 萌典補詞 rows stay, minus 濕濕 (a manual word now; docs/spec/lexicon-and-packs.md §2.7)")
        first, last = tags.index("萌典補詞"), len(tags) - 1 - tags[::-1].index("萌典補詞")
        self.assertEqual(set(tags[first:last + 1]), {"萌典補詞"}, "one block")
        self.assertTrue(set(tags[:first]) <= {"wikt", "zhwiki"} and "補詞" not in tags[:last], "after the wiki rows, before the 補詞 rows")

    def test_no_slang_file_leaves_the_manual_tail_alone(self):
        base = ime.Lexicon(B.BASE)
        args = (set(base.by_word), B.length_scores(base), B.base_syllables(base))
        fixed = B.fixed_pairs(base)
        with tempfile.TemporaryDirectory() as d:
            without = B.tail_rows(*args, slang=os.path.join(d, "absent.tsv"), fixed=fixed)
        layers = B.other_layers()
        best = {}
        for (_, w), sc in fixed.items():
            if w not in layers:
                best[w] = max(sc, best.get(w, sc))
        self.assertEqual(without, B.manual_rows(args[0] | layers, *args[1:], refill=best, fixed=fixed))
        self.assertNotIn("slang", {r.rstrip("\n").split("\t")[3] for r in without})


class SlangBehind(unittest.TestCase):
    def test_later_words_on_a_reading_drop_by_their_rank(self):
        rows = ["a\t甲\t-5.0\tslang\n", "a\t乙\t-5.0\tslang\n", "b\t丙\t-5.0\tslang\n", "a\t丁\t-5.0\tslang\n"]
        got = [float(r.split("\t")[2]) for r in B.slang_behind(rows)]
        self.assertEqual(got, [-5.0, -5.0 - B.SLANG_BEHIND, -5.0, -5.0 - 2 * B.SLANG_BEHIND])


class LateRemovals(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §2.3: whole-word Simplified forms written with characters Taiwan also uses (松散, with overlay-twin-keep.tsv
    exempting valid Taiwan words like 系上 and 挨到), and the reviewed drop list of typo forms (好高鶩遠). Neither was caught before: the sentence
    test only counts S and marker characters, and no table pairs 鶩 with 騖."""
    def test_phrase_twin(self):
        phrase = {"松散": "鬆散", "系上": "繫上", "挨到": "捱到", "干涉": "干涉", "花卷": "花捲", "谷城": "穀城", "面條": "麵條"}
        words, heads, keep = {"鬆散", "繫上", "捱到", "干涉", "花捲", "麵條"}, {"面條"}, {"系上", "挨到"}
        self.assertEqual(B.phrase_twin("松散", phrase, words, heads, keep), "鬆散")
        self.assertIsNone(B.phrase_twin("系上", phrase, words, heads, keep), "an exception-list word stays")
        self.assertIsNone(B.phrase_twin("挨到", phrase, words, heads, keep), "an exception-list word stays")
        self.assertEqual(B.phrase_twin("系上", phrase, words, heads), "繫上", "without the exception list the phrase table drops it")
        self.assertIsNone(B.phrase_twin("干涉", phrase, words, heads, keep), "an identity entry is not a twin")
        self.assertIsNone(B.phrase_twin("花卷市", phrase, words, heads, keep), "only the whole word is looked up, never a part of it")
        self.assertIsNone(B.phrase_twin("谷城", phrase, words, heads, keep), "the target has to be a base word")
        self.assertIsNone(B.phrase_twin("面條", phrase, words, heads, keep), "a dictionary headword stays")
        self.assertIsNone(B.phrase_twin("鬆散", phrase, words, heads, keep))

    def keeps(self, text, words=frozenset({"繫上", "捱到"}), syls=frozenset({"ㄒㄧˋ", "ㄕㄤˋ", "ㄞ", "ㄉㄠˋ", "ㄐㄧˋ"}), encoding="utf-8"):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "keep.tsv")
            with open(path, "w", encoding=encoding) as f:
                f.write(text)
            return B.twin_keep_list(set(words), set(syls), path)

    def test_twin_keep_list_rows(self):
        self.assertEqual(self.keeps("# note\n\n系上\tㄒㄧˋ ㄕㄤˋ\t科系\n挨到\tㄞ ㄉㄠˋ\t靠近\n", encoding="utf-8-sig"),
                         {"系上": ("ㄒㄧˋ", "ㄕㄤˋ"), "挨到": ("ㄞ", "ㄉㄠˋ")})
        self.assertEqual(B.twin_keep_list(set(), set(), os.path.join(tempfile.gettempdir(), "no-such-overlay-twin-keep.tsv")), {}, "no file, no rows")
        for why, bad in (("two fields", "系上\tㄒㄧˋ ㄕㄤˋ\n"),
                         ("four fields", "系上\tㄒㄧˋ ㄕㄤˋ\ta\tb\n"),
                         ("blank reason", "系上\tㄒㄧˋ ㄕㄤˋ\t   \n"),
                         ("not Han", "ab\tㄒㄧˋ ㄕㄤˋ\t理由\n"),
                         ("one character", "系\tㄒㄧˋ\t理由\n"),
                         ("already a base word", "繫上\tㄐㄧˋ ㄕㄤˋ\t理由\n"),
                         ("syllable count", "系上\tㄒㄧˋ\t理由\n"),
                         ("hyphen reading", "系上\tㄒㄧˋ-ㄕㄤˋ\t理由\n"),
                         ("unknown syllable", "系上\txi4 ㄕㄤˋ\t理由\n"),
                         ("duplicate word", "系上\tㄒㄧˋ ㄕㄤˋ\ta\n系上\tㄒㄧˋ ㄕㄤˋ\tb\n")):
            with self.assertRaisesRegex(SystemExit, r"keep\.tsv:\d+: bad twin-keep row", msg=why):
                self.keeps(bad)

    def test_prune_takes_every_row_of_the_word_and_records_the_landing(self):
        rows = ["ㄅㄨˋ-a\t甲\t-7.0\twikt\n", "ㄅㄨˊ-a\t甲\t-7.5\twikt\n", "c-d\t丁\t-7.0\twikt\n", "c-d˙\t丁\t-7.0\twikt\n", "b\t乙\t-7.0\twikt\n"]
        kept, gone = B.prune(rows, {"甲": "丙", "丁": "-"}.get)
        self.assertEqual(kept, rows[4:])
        self.assertEqual(gone, ["甲\t丙\tㄅㄨˋ-a\n", "甲\t丙\tㄅㄨˊ-a\n", "丁\t-\tc-d\n", "丁\t-\tc-d˙\n"])

    def drops(self, text, words=frozenset({"好高騖遠"}), encoding="utf-8"):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "drop.tsv")
            with open(path, "w", encoding=encoding) as f:
                f.write(text)
            return B.drop_list(set(words), path)

    def test_drop_list_rows(self):
        self.assertEqual(self.drops("# note\n\n好高鶩遠\t好高騖遠\t錯字\n德號\t-\trare_classical\n"),
                         {"好高鶩遠": "好高騖遠", "德號": "-"})
        self.assertEqual(self.drops("# bom\n德號\t-\trare_classical\n", encoding="utf-8-sig"), {"德號": "-"})
        self.assertEqual(B.drop_list(set(), os.path.join(tempfile.gettempdir(), "no-such-overlay-drop.tsv")), {}, "no file, no rows")
        for bad in ("好高鶩遠\t好高騖遠\n",                            # two fields
                    "好高鶩遠\t好高騖遠\t錯字\t多一欄\n",              # four fields
                    "好高鶩遠\t沒有這個詞\t錯字\n",                     # col 2 is neither '-' nor a base word
                    "好高鶩遠\t\t錯字\n",                               # empty col 2
                    "好高鶩遠\t--\t錯字\n",                             # col 2 not literally '-'
                    "好高騖遠\t好高騖遠\t錯字\n",                       # col 1 is a base word
                    "好高騖遠\t-\trare_classical\n",                    # col 1 is a base word even with '-'
                    "\t-\trare_classical\n",                            # empty col 1
                    "-\t-\trare_classical\n",                           # col 1 is '-'
                    " 德號\t-\trare_classical\n",                       # leading whitespace in col 1
                    "德號\t-\t\n",                                      # empty note
                    "德號\t-\t   \n",                                   # whitespace-only note
                    "好高鶩遠\t好高騖遠\ta\n好高鶩遠\t好高騖遠\tb\n",  # duplicate
                    "好高鶩遠\t好高騖遠\ta\n好高鶩遠\t-\tb\n"):         # duplicate with '-'
            with self.assertRaisesRegex(SystemExit, r"drop\.tsv:\d+: bad drop row", msg=bad):
                self.drops(bad)

    def test_a_full_build_applies_both_and_honors_twin_keep(self):
        b = BuildFlags("test_default_is_the_old_method"); BuildFlags.setUpClass()
        target = next(w for w in b.base.by_word if len(w) == 2)
        kept_w, dash_w = b.words[0], b.words[1]
        (rows, removed, variant_removed, _), _ = b.build(titles=[kept_w, dash_w])
        self.assertTrue(b.row(rows, b.title) and b.row(rows, kept_w) and b.row(rows, b.other) and b.row(rows, dash_w))
        # Run build() with real phrase_twin (not mocked), twin_keep_list and drop_list over synthetic dumps.
        d = tempfile.mkdtemp(); self.addCleanup(__import__("shutil").rmtree, d)
        wikt = os.path.join(d, "t.gz")
        with gzip.open(wikt, "wt", encoding="utf-8") as f:
            f.write(f"{b.title}\n{kept_w}\n{b.other}\n{dash_w}\n")
        empty = os.path.join(d, "e.gz")
        gzip.open(empty, "wt").close()
        with mock.patch.object(B, "fetch", lambda name: wikt if name == "enwiktionary" else empty), \
                mock.patch.object(bc, "is_simplified", lambda _: False), \
                mock.patch.object(bc, "load_conv", lambda: ({b.title: target, kept_w: target}, {}, 2)), \
                mock.patch.object(bc, "TRAD_SIMP_ONLY", set()), \
                mock.patch.object(B, "moe_titles", lambda: set()), \
                mock.patch.object(B, "twin_keep_list", lambda words, syls: {kept_w: tuple(b.syls(kept_w))}), \
                mock.patch.object(B, "drop_list", lambda words: {b.other: target, dash_w: "-"}), \
                contextlib.redirect_stdout(io.StringIO()):
            rows, removed, variant_removed, _ = B.build()
        self.assertEqual((b.row(rows, b.title), b.row(rows, b.other), b.row(rows, dash_w)), ([], [], []))
        self.assertTrue(b.row(rows, kept_w), "a word on overlay-twin-keep.tsv stays")
        self.assertEqual([r.split("\t")[:2] for r in removed], [[b.title, target]])
        self.assertEqual(sorted(r.split("\t")[:2] for r in variant_removed), sorted([[b.other, target], [dash_w, "-"]]))

    def test_rebuild_tails_applies_dash_drop_and_is_idempotent(self):
        base = ime.Lexicon(B.BASE)
        target = next(w for w in sorted(base.by_word) if len(w) == 2)
        b = BuildFlags("test_default_is_the_old_method"); BuildFlags.setUpClass()
        w_base_drop, w_dash_drop, w_keep = b.words[0], b.words[1], b.words[2]
        with tempfile.TemporaryDirectory() as d:
            out_path = os.path.join(d, "overlay-add.tsv")
            drop_path = os.path.join(d, "overlay-drop.tsv")
            with open(out_path, "w", encoding="utf-8") as f:
                f.write(
                    f"ㄅㄚ-ㄅㄚ\t{w_base_drop}\t-7.0\twikt\n"
                    f"ㄅㄚ-ㄅㄚ\t{w_dash_drop}\t-7.0\twikt\n"
                    f"ㄅㄚ-ㄅㄚ˙\t{w_dash_drop}\t-7.0\twikt\n"
                    f"ㄅㄚ-ㄅㄚ\t{w_keep}\t-7.0\twikt\n"
                )
            with open(drop_path, "w", encoding="utf-8") as f:
                f.write(f"# test\n{w_base_drop}\t{target}\tvariant_or_typo\n{w_dash_drop}\t-\trare_classical\n")
            with mock.patch.object(B, "DROP", drop_path):
                first = B.rebuild_tails(out=out_path)
                gen_words = {r.split("\t")[1] for r in first if r.rstrip("\n").split("\t")[3] not in ("manual", "slang", "colloq")}
                self.assertEqual(gen_words, {w_keep})
                with open(out_path, "w", encoding="utf-8") as f:
                    f.writelines(first)
                second = B.rebuild_tails(out=out_path)
            self.assertEqual(first, second)

    def test_rebuild_tails_refilter_honors_twin_keep_regardless_of_reading(self):
        with tempfile.TemporaryDirectory() as d:
            out = os.path.join(d, "overlay.tsv")
            gen = [
                "ㄙㄨㄥ-ㄙㄢˇ\t松散\t-7.17149945\twikt\n",
                "ㄙㄨㄥ-ㄙㄢˋ\t松散\t-7.17149945\twikt\n",
                "ㄒㄧˋ-ㄕㄤˋ\t系上\t-7.17149945\twikt\n",
                "ㄞ-ㄉㄠˋ\t挨到\t-7.17149945\twikt\n",
            ]
            with open(out, "w", encoding="utf-8") as f:
                f.writelines(gen)
            phrase = {"松散": "鬆散", "系上": "繫上", "挨到": "捱到"}
            with mock.patch.object(bc, "load_conv", side_effect=AssertionError("called without refilter")), \
                    mock.patch.object(B, "moe_titles", side_effect=AssertionError("called without refilter")):
                plain = B.rebuild_tails(out=out, refilter=False)
            self.assertEqual(plain[:len(gen)], gen)
            with mock.patch.object(bc, "load_conv", lambda: (phrase, {}, 2)), \
                    mock.patch.object(B, "moe_titles", lambda: set()), \
                    contextlib.redirect_stdout(io.StringIO()):
                filtered = B.rebuild_tails(out=out, refilter=True)
            kept_pairs = {(r.split("\t")[0], r.split("\t")[1]) for r in filtered if r.rstrip("\n").split("\t")[3] == "wikt"}
            self.assertEqual(kept_pairs, {("ㄒㄧˋ-ㄕㄤˋ", "系上"), ("ㄞ-ㄉㄠˋ", "挨到")},
                             "松散 is dropped on every reading; committed overlay-twin-keep.tsv keeps 系上 and 挨到")

    def test_the_shipped_overlay_has_none_of_them(self):
        """The committed files: overlay-drop.tsv and overlay-twin-keep.tsv parse cleanly and are disjoint; no row of a drop-list word stays in
        overlay-add.tsv; and where the OpenCC tables and the dictionary are on this machine (not in CI), no generated row that phrase_twin would remove."""
        lex = ime.Lexicon(B.BASE)
        base, syllables = set(lex.by_word), B.base_syllables(lex)
        with open(B.OUT, encoding="utf-8") as f:
            gen = {l.split("\t")[1] for l in f if l.rstrip("\n").split("\t")[3] not in ("manual", "slang", "colloq")}
        drop = B.drop_list(base)
        keep = B.twin_keep_list(base, syllables)
        self.assertEqual(drop.get("好高鶩遠"), "好高騖遠")
        self.assertEqual(drop.get("羅嗦"), "囉嗦")
        self.assertEqual(drop.get("德號"), "-")
        self.assertEqual(drop.get("哈喇"), "-")
        self.assertTrue({"系上", "挨到"} <= keep.keys())
        self.assertEqual(set(drop) & set(keep), set())
        self.assertEqual(gen & (set(drop) | {"松散", "好高鶩遠"}), set())
        moedict = os.environ.get("SHANJIE_MOEDICT")
        if not (moedict and os.path.isfile(moedict) and os.path.isfile(os.path.join(bc.SRC, "opencc", "STPhrases.txt"))):
            print("NOTE: no OpenCC tables or SHANJIE_MOEDICT here: the whole-word Simplified rule is not checked against the shipped overlay", file=sys.stderr)
            return
        with mock.patch.dict(os.environ, {"SHANJIE_TW_CLEAN": "off"}), contextlib.redirect_stderr(io.StringIO()):
            phrase = bc.load_conv()[0]
        heads = B.moe_titles()
        self.assertEqual(sorted(w for w in gen if B.phrase_twin(w, phrase, base, heads, keep)), [])


if __name__ == "__main__":
    unittest.main()
