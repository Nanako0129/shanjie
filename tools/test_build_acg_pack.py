"""Tests for tools/build_acg_pack.py (docs/spec/lexicon-and-packs.md §5.8). Run: python3 -m unittest tools.test_build_acg_pack   (from the repo root).
No network: the build runs against a fake API. It needs the repo's data (data/lexicon, data/lm/bigram.sjlm) and the evaluation CLI
(built on demand with cargo) for the collision detection; it fails loudly without them, never skips."""
import atexit
import collections
import contextlib
import io
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import build_acg_pack as B  # noqa: E402
import readings as R  # noqa: E402


def second_column(path):
    return {l.split("\t")[1] for l in open(path, encoding="utf-8") if l.strip()}


def lexicon_words():
    words = set()
    for l in open(B.bo.BASE, encoding="utf-8"):
        f = l.split()
        if len(f) == 3 and l[0] not in "#_":
            words.add(f[1])
    for f in ("overlay-add.tsv", "sandhi-add.tsv", "names-add.tsv"):
        words |= second_column(os.path.join(B.LEX, f))
    return words


class Rules(unittest.TestCase):
    def test_zh_tw_values(self):
        self.assertEqual(B.tw_values("zh-cn:路飞; zh-tw:魯夫/路飛; zh-hk:路飛"), [("魯夫", "zh-tw"), ("路飛", "zh-tw")])
        self.assertEqual(B.tw_values("魯夫=>zh-tw:路飛"), [("路飛", "zh-tw")])           # 單向規則
        self.assertEqual(B.tw_values("zh-hant:《進擊的巨人》; zh-cn:进击的巨人"), [("進擊的巨人", "zh-hant")])   # 沒有 zh-tw 才退回 zh-hant
        self.assertEqual(B.tw_values("zh-tw:A; zh-hant:鋼彈"), [])                       # 有 zh-tw 就不退回；非漢字與單字不收
        self.assertEqual(B.tw_values("zh-tw:魯"), [])

    def test_named_template_parameters_do_not_stick_to_the_language_values(self):
        self.assertEqual(B.tw_values("zh-cn:; zh-hk:冰雪仙姬; zh-tw:冰雪竹姬|original="), [("冰雪竹姬", "zh-tw")])
        self.assertEqual(B.tw_values("zh-tw:冰雪竹姬; zh-hk:冰雪仙姬|desc=轉換說明|original=冰雪仙子"), [("冰雪竹姬", "zh-tw")])
        self.assertEqual(B.tw_values("zh-tw:甲乙{{x|a}}丙|original=甲"), [])               # {{ }} 裡的 | 不拆；含非漢字就不收
        self.assertEqual(B.tw_values("zh-hant:鋼彈戰士|desc=zh-tw:不要這個"), [("鋼彈戰士", "zh-hant")])   # 具名參數整個丟掉

    def test_numbered_parameter_is_positional(self):
        self.assertEqual(B.tw_values("1=zh-tw:魯夫;zh-cn:路飞"), [("魯夫", "zh-tw")])
        self.assertEqual(B.tw_values("zh-tw:甲甲|2=zh-hk:乙乙"), [("甲甲", "zh-tw")])
        self.assertEqual(B.tw_values("1=zh-tw:甲甲|original=乙"), [("甲甲", "zh-tw")])

    def test_group_rules_read_template_items_and_lua_items_from_the_same_page(self):
        page = "{{CItem|zh-tw:甲甲甲}}\n{ type = 'item', original = '', rule = 'zh-tw:乙乙乙;zh-hk:丙丙丙;', description = 'x' },\nItem('x', 'zh-tw:丁丁丁')\n"
        got = sorted(v for r in B.group_rules(page) for v, _ in B.tw_values(r))
        self.assertEqual(got, ["丁丁丁", "乙乙乙", "甲甲甲"])

    def test_commented_out_rules_are_not_collected(self):
        wiki = "{{CItem|zh-tw:甲甲甲}}\n<!-- {{CItem|zh-tw:乙乙乙}} -->\n<!--\n{{CItem|zh-tw:丙丙丙}}\n-->{{CItem|zh-tw:丁丁丁}}"
        self.assertEqual(sorted(v for r in B.group_rules(wiki) for v, _ in B.tw_values(r)), ["丁丁丁", "甲甲甲"])
        lua = ("Item('x', 'zh-tw:甲甲甲')\n-- Item('x', 'zh-tw:乙乙乙')\n--[[ Item('x', 'zh-tw:丙丙丙')\nItem('x', 'zh-tw:戊戊戊') ]] Item('x', 'zh-tw:丁丁丁')\n"
               "--[==[ Item('x', 'zh-tw:己己己') ]==]\nItem('x', 'zh-tw:庚--庚庚') -- Item('x', 'zh-tw:辛辛辛')\n")
        got = sorted(v for r in B.group_rules(lua, lua=True) for v, _ in B.tw_values(r))
        self.assertEqual(got, ["丁丁丁", "甲甲甲"])                # 字串裡的 -- 不算註解（庚--庚庚 含非漢字，tw_values 不收，但後面的 辛辛辛 照樣被註解吃掉）

    def test_pages_follows_continue_when_the_response_is_truncated(self):
        class Truncating:
            calls = 0

            def wiki(self, **p):
                self.calls += 1
                ts = p["titles"].split("|")
                i = int(p.get("rvcontinue", 0))
                rev = lambda t: {"title": t, "revisions": [{"revid": 10 + ts.index(t), "timestamp": "2026-10-01T00:00:00Z", "slots": {"main": {"content": t + "內文"}}}]}
                out = [rev(ts[i])] + [{"title": t} for t in ts[i + 1:]]      # 一次只給一頁的內容，其餘沒有 revisions
                r = {"query": {"pages": out}}
                if i + 1 < len(ts):
                    r["continue"] = {"rvcontinue": str(i + 1), "continue": "||"}
                return r
        api = Truncating()
        got = B.pages(api, ["甲", "乙", "丙"])
        self.assertEqual({t: v["text"] for t, v in got.items()}, {"甲": "甲內文", "乙": "乙內文", "丙": "丙內文"})
        self.assertEqual(api.calls, 3)

    def test_an_unterminated_long_bracket_ends_the_scan(self):
        got = []
        t = threading.Thread(target=lambda: got.extend(B.lua_items("Item('x', 'zh-tw:甲甲甲')\nItem([[壞掉")), daemon=True)
        t.start()
        t.join(2)
        self.assertFalse(t.is_alive(), "lua_items loops on an unterminated [[")
        self.assertEqual(got, [["x", "zh-tw:甲甲甲"]])    # 完整的 Item 照常產出，壞掉的那個停在這裡

    def test_wiki_title_keeps_slashes_and_decodes(self):
        self.assertEqual(B.wiki_title("https://zh.wikipedia.org/wiki/.hack//SIGN"), ".hack//SIGN")
        self.assertEqual(B.wiki_title("https://zh.wikipedia.org/wiki/%E9%A2%A8%E4%B9%8B%E8%B0%B7"), "風之谷")

    def test_strict_name_filter(self):
        base = {"小明"}
        ok = lambda n, s, kind="li": B.strict_ok(n, kind, s, base)
        self.assertTrue(ok("阿庫雷特", "阿庫雷特（アクレット）"))
        self.assertFalse(ok("小明", "小明（シャオミン）"))                    # 在基底
        self.assertFalse(ok("阿庫雷特", "阿庫雷特（アクレット）", "heading"))  # 小標題
        self.assertFalse(ok("阿庫雷特的母親", "阿庫雷特的母親（ママ）"))      # 關係詞組
        self.assertFalse(ok("阿庫雷特社團", "阿庫雷特社團（クラブ）"))        # 泛稱
        self.assertFalse(ok("阿庫雷特", "阿庫雷特，主角"))                    # 旁邊沒有原名
        self.assertFalse(ok("阿庫雷特", "主角阿庫雷特（アクレット）"))        # 摘要不是以名字開頭
        # docs/spec/lexicon-and-packs.md §5.3：原名要在名字緊接的括號裡，不是摘要前 120 字的任何地方
        self.assertFalse(ok("阿庫雷特", "阿庫雷特，主角（アクレット）"))
        self.assertFalse(ok("阿庫雷特", "阿庫雷特（主角）；原名 Akuret"))
        self.assertTrue(ok("阿庫雷特", "阿庫雷特 (Akuret)"))                  # 半形括號、拉丁字母
        self.assertTrue(ok("阿庫雷特", "阿庫雷特 （アクレット，主角）"))        # 括號前可有空白
        self.assertFalse(ok("阿庫雷特", "阿庫雷特（A）"))                     # 單一拉丁字母不算原名
        for credit in ("阿庫雷特（CV：Akari）", "阿庫雷特（CV：ひかさ）", "阿庫雷特（OVA）", "阿庫雷特（TV）", "阿庫雷特（聲優：Akari）", "阿庫雷特（由 Akari 配音）", "阿庫雷特（聲：Akari, Mv版）"):
            self.assertFalse(ok("阿庫雷特", credit), credit)               # 聲優、播出形式不是原名
        # 第一個聲優標記之後的文字不是原名的證據；ver.、第N話、XY／IT／TVB 這類標籤與縮寫也不是
        self.assertFalse(ok("勅使河原鏡花", "勅使河原鏡花（勅使河原 鏡花，聲：長月アキ）"))
        self.assertTrue(ok("勅使河原鏡花", "勅使河原鏡花（てしがわら きょうか，聲：長月アキ）"))
        for tag in ("天音姐妹（泳裝ver.）", "天音姐妹（偶像Ver. 2）", "天音姐妹（XY第129話）", "天音姐妹（IT，聲：山田）", "天音姐妹（TVB）", "天音姐妹（第5集）"):
            self.assertFalse(ok("天音姐妹", tag), tag)
        self.assertTrue(ok("天音姐妹", "天音姐妹（Amane Shimai, ver. 2）"))
        self.assertTrue(ok("由井薰", "由井薰（ゆい かおる）"))                   # 姓以「由」開頭的名字不是聲優標註
        self.assertTrue(ok("阿庫雷特", "阿庫雷特（Akuret, CV Akari）"))        # 有原名，後面才有聲優

    def test_year_list_takes_only_the_links_in_the_title_column(self):
        got = B.year_works(YEAR_LIST)
        self.assertEqual(got, ["新作動畫 (動畫)", "風之谷", "紅連結作品", "傳統作品"])      # 錨點拿掉、去重；rowspan 的列欄位對得上；紅連結模板、製作公司欄的連結、<ref> 裡的連結都不取
        with self.assertRaises(SystemExit):                    # 有 wikitable 卻沒有作品名欄：頁面結構變了，停
            B.year_works('{| class="wikitable"\n|-\n!日期!!名稱\n|-\n|1月||[[甲]]\n|}')
        with self.assertRaises(SystemExit):
            B.year_works("沒有表格")

    def test_year_list_parser_survives_rows_that_end_early_colspan_and_markup(self):
        table = lambda *rows: '{| class="wikitable"\n!日期!!作品名!!話數\n' + "".join("|-\n" + r + "\n" for r in rows) + "|}"
        # 一列比標題列早結束，而且最後一欄被上一列的 rowspan 佔著：佔位要補上並扣掉，下一列才不會多出一格
        t = table("|1月||[[甲]]||rowspan=2|12話", "|2月||[[乙]]", "|3月||[[丙]]||12話")
        self.assertEqual(B.table_rows(t)[1], [["1月", "[[甲]]", "12話"], ["2月", "[[乙]]", ""], ["3月", "[[丙]]", "12話"]])
        self.assertEqual(B.year_works(t), ["甲", "乙", "丙"])
        # colspan：佔好幾欄，文字放第一欄
        self.assertEqual(B.table_rows(table("|1月||colspan=2|[[甲]]", "|2月||[[乙]]||z"))[1], [["1月", "[[甲]]", ""], ["2月", "[[乙]]", "z"]])
        # `!!` 只在標題行拆；資料行裡的 !! 是內容
        self.assertEqual(B.table_cells("a!!b||c"), ["a!!b", "c"])
        self.assertEqual(B.table_cells("a!!b||c", header=True), ["a", "b", "c"])
        # 自閉合的 <ref .../>，屬性裡有 /：不能吃到後面的文字，也不能把 ref 內容當連結
        t = table('|1月||[[甲]]<ref name="a/b" />||1', '|2月||[[乙]]<ref>[[不要]]</ref>||2', '|3月||[[丙]]||3')
        self.assertEqual(B.year_works(t), ["甲", "乙", "丙"])
        # 語言轉換只取 zh-tw 的分支
        t = table("|1月||[[-{zh-tw:台灣作品;zh-cn:大陸作品}-]]||1", "|2月||-{zh-tw:[[乙]];zh-cn:[[丁]]}-||2", "|3月||[[-{丙}-]]||3")
        self.assertEqual(B.year_works(t), ["台灣作品", "乙", "丙"])

    def test_year_list_rowspan_gap_header_colspan_zh_tw_and_footnotes(self):
        table = lambda head, *rows: '{| class="wikitable"\n' + head + "\n" + "".join("|-\n" + r + "\n" for r in rows) + "|}"
        # 一列在沒被佔用的欄位結束，後面還有被 rowspan 佔著的欄位：每一個被佔的欄位都補上並扣掉一列
        t = table("!日期!!作品名!!話數!!備註", "|1月||[[甲]]||12||rowspan=2|n", "|2月||[[乙]]", "|3月||[[丙]]||12||n3")
        self.assertEqual(B.table_rows(t)[1], [["1月", "[[甲]]", "12", "n"], ["2月", "[[乙]]", "", ""], ["3月", "[[丙]]", "12", "n3"]])
        self.assertEqual(B.year_works(t), ["甲", "乙", "丙"])
        # 標題列的 colspan 展開，作品名欄的索引才對得上資料列
        self.assertEqual(B.year_works(table("!日期!!colspan=2|作品名!!話數", "|1月||[[甲]]||甲原名||12")), ["甲"])
        # colspan=0 的資料格：欄位對不上，建置中止，不能靜靜地位移
        with self.assertRaises(SystemExit):
            B.year_works(table("!日期!!作品名!!話數", "|1月||colspan=0|[[甲]]||12"))
        # 沒有語言變體的 -{ }-：整段保留（冒號、分號不是語言代碼）；&amp; 還原
        self.assertEqual(B.zh_tw_branch("[[-{Re:從零開始的異世界生活}-]]"), "[[Re:從零開始的異世界生活]]")
        self.assertEqual(B.year_works(table("!日期!!作品名", "|1月||[[-{Re:從零開始的異世界生活}-]]", "|2月||[[-{A&amp;B}-]]")), ["Re:從零開始的異世界生活", "A&B"])
        self.assertEqual(B.zh_tw_branch("-{zh-cn:甲;zh-hk:乙}-"), "甲")                # 只有別的語言：取第一個
        # 作品名在第一欄的列，其他欄是空的：不是註腳列；作品名欄也是空的整列才是
        self.assertEqual(B.year_works(table("!作品名!!日期", "|[[甲]]||", "|colspan=2|註腳")), ["甲"])

    def test_year_list_stops_on_a_misaligned_row_or_too_few_works(self):
        ok = '{| class="wikitable"\n!日期!!作品名\n|-\n|1月||[[甲]]\n|-\n|colspan=2|註腳 <references/>\n|}'
        self.assertEqual(B.year_works(ok), ["甲"])               # 橫跨整列的註腳列不算
        with self.assertRaises(SystemExit):                    # 比標題列多出一格
            B.year_works('{| class="wikitable"\n!日期!!作品名\n|-\n|1月||[[甲]]||多出來\n|}')
        with self.assertRaises(SystemExit):                    # 短到沒有作品名欄
            B.year_works('{| class="wikitable"\n!日期!!話數!!作品名\n|-\n|1月||12\n|}')
        with self.assertRaises(SystemExit):                    # 取到的作品太少
            B.year_works(ok, minimum=2)

    def test_groups_column_four_must_be_include_or_exclude(self):
        d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, d, True)
        good = os.path.join(d, "g.tsv")
        open(good, "w", encoding="utf-8").write("# c\n作品\t碇系\tEVA\tinclude\t動畫\n作品\t某電影\tMovie\texclude\t電影\n")
        self.assertEqual(len(B.read_groups(good)), 2)
        bad = os.path.join(d, "b.tsv")
        open(bad, "w", encoding="utf-8").write("作品\t碇系\tEVA\tincluded\t動畫\n")
        with self.assertRaises(SystemExit):
            B.read_groups(bad)


class LexiconWords(unittest.TestCase):
    def test_names_layer_words_count_as_already_in_the_lexicon(self):
        """names-add.tsv is always on and loads before the packs: a pack row with a names word would duplicate it."""
        names = second_column(os.path.join(B.LEX, "names-add.tsv"))
        self.assertTrue(names)
        self.assertLessEqual(names, B.lexicon_words())
        w = sorted(names)[0]
        self.assertEqual(B.dedupe([w, "碇源堂"], B.lexicon_words()), ["碇源堂"])


class LiReading(unittest.TestCase):
    # The real reading tool needs the MoeDict and McBopomofo inputs, which CI does not have (tools/readings.py MOEDICT, HETERO).
    @unittest.skipUnless(all(os.path.isfile(p) for p in (R.MOEDICT, R.HETERO)), "reading-tool inputs not on this machine")
    def test_li_in_names_reads_li4(self):        # docs/spec/lexicon-and-packs.md §5.4, §5.6：名字裡的「麗」讀 ㄌㄧˋ（tools/reading_overrides.tsv），ㄌㄧˊ 只留給詞庫裡的詞（高麗）
        rd = B.make_readings(["愛麗兒", "朵麗絲"])
        self.assertEqual((rd["愛麗兒"][0][1], rd["朵麗絲"][0][1]), ("ㄌㄧˋ", "ㄌㄧˋ"))

    def test_a_missing_input_stops_with_the_tools_own_message(self):   # runs on CI too: it needs only that the file is absent
        with mock.patch.dict(os.environ, {"SHANJIE_MOEDICT": "/nonexistent/dict-revised_bkup.json"}):
            with self.assertRaises(SystemExit) as cm:
                B.make_readings(["愛麗兒"])
        self.assertIn("SHANJIE_MOEDICT", str(cm.exception))
        self.assertIn("/nonexistent/dict-revised_bkup.json", str(cm.exception))   # readings.py's own message, not just its status
        self.assertIn("github.com/g0v/moedict-data", str(cm.exception))           # and where to get the missing file
        if os.path.isfile(R.HETERO):                                                # CI has neither file: both are listed there
            self.assertNotIn("SHANJIE_HETERO=", str(cm.exception))                 # only the missing one is listed


class Dedupe(unittest.TestCase):
    def test_words_already_in_the_lexicon_are_dropped(self):
        self.assertEqual(B.dedupe(["悲慘世界", "碇源堂", "碇源堂"], {"悲慘世界"}), ["碇源堂"])

    def test_the_committed_pack_shares_no_string_with_base_overlay_or_sandhi(self):
        pack = second_column(os.path.join(B.PACKS, "acg-add.tsv"))
        self.assertGreater(len(pack), 10000)
        self.assertEqual(pack & lexicon_words(), set())


class Ordering(unittest.TestCase):
    def test_a_decision_rows_keep_word_ranks_before_more_sources(self):
        n = {"乙乙": 5, "甲甲": 1}
        reading = {"乙乙": ["ㄅ"], "甲甲": ["ㄅ"]}
        self.assertEqual(B.ordered(["乙乙", "甲甲"], n.get, {("ㄅ", "甲甲"): 0, ("ㄅ", "乙乙"): 1}, reading), ["甲甲", "乙乙"])    # 處置列的順序先於來源數
        self.assertEqual(B.ordered(["乙乙", "甲甲"], n.get, {}, reading), ["乙乙", "甲甲"])

    def test_more_sources_first_then_by_string(self):
        n = {"乙乙": 1, "甲甲": 1, "丙丙": 3}
        self.assertEqual(B.ordered(["乙乙", "甲甲", "丙丙"], n.get), ["丙丙"] + sorted(["乙乙", "甲甲"]))
        self.assertEqual(B.ordered(["丙丙", "甲甲", "乙乙"], n.get), B.ordered(["乙乙", "丙丙", "甲甲"], n.get))


class PackOovRegrade(unittest.TestCase):
    """docs/spec/decoder.mda: regrade keeps every row and recomputes only the scores."""
    SC = {2: -7.0}
    TIE = B.TIE

    def rows(self, *items):
        return [f"{k}\t{w}\t{s!r}\tacg\n" for k, w, s in items]

    def test_formula_offsets_penalty_and_order(self):
        s, tie = self.SC[2], self.TIE
        lines = self.rows(("a-b", "甲甲", s), ("a-b", "乙乙", s - tie - 3.0),     # shipped, then a new word with the shipped penalty
                          ("c-b", "甲甲", s - 0.5), ("c-b", "丙丙", s - 0.5 - tie - 3.0))   # the sandhi rows of the same words
        grade = B.grade_fn({"甲甲": 10 ** 3, "乙乙": 10 ** 4}, 10 ** 9, 0.0)        # log10 = -6 and -5, both above S_len
        out = [l.split("\t") for l in B.regrade_rows(lines, self.SC, grade, {})]
        self.assertEqual([(k, w) for k, w, _, _ in out], [("a-b", "甲甲"), ("a-b", "乙乙"), ("c-b", "甲甲"), ("c-b", "丙丙")])
        got = {(k, w): float(x) for k, w, x, _ in out}
        self.assertAlmostEqual(got[("a-b", "甲甲")], -6.0)
        self.assertAlmostEqual(got[("a-b", "乙乙")], -6.0 - tie - 3.0, msg="min chain then the kept penalty: the count does not lift it past the shipped word")
        self.assertAlmostEqual(got[("c-b", "甲甲")], -6.5, msg="a sandhi row is g(w) - 0.5")
        self.assertAlmostEqual(got[("c-b", "丙丙")], min(s - 0.5, -6.5 - tie) - 3.0, msg="a penalized sandhi row is min(g - 0.5, prev - TIE) - 3.0")

    def test_collision_rank_reorders_and_first_named_drops_the_penalty(self):
        s, tie = self.SC[2], self.TIE
        lines = self.rows(("a-b", "甲甲", s), ("a-b", "乙乙", s - tie - 3.0))
        rank = B.collision_rank([["a b", "乙乙", "+甲甲", "test"]])
        out = {(k, w): float(x) for k, w, x, _ in (l.split("\t") for l in B.regrade_rows(lines, self.SC, B.grade_fn({}, 1, 0.0), rank))}
        self.assertAlmostEqual(out[("a-b", "乙乙")], s, msg="named first: first in the reading and not penalized")
        self.assertAlmostEqual(out[("a-b", "甲甲")], s - tie)

    def test_the_committed_pack_is_regrade_bonus_0_of_the_a4_pack(self):
        texts = {n: self.a4_pack(n) for n in ("acg-add.tsv", "acg-sources.tsv", "acg.json")}
        if None in texts.values():
            self.skipTest("the A4 commit is not in this clone")
        with tempfile.TemporaryDirectory() as d:
            src, out = os.path.join(d, "src"), os.path.join(d, "out")
            os.makedirs(src)
            for n, x in texts.items():
                open(os.path.join(src, n), "w", encoding="utf-8", newline="").write(x)
            B.regrade(src, out, 0.0)
            for n in ("acg-add.tsv", "acg-sources.tsv", "acg.json"):
                self.assertEqual(open(os.path.join(out, n), "rb").read(), open(os.path.join(B.PACKS, n), "rb").read(), n)
            with self.assertRaises(SystemExit):             # a graded pack is not a valid input
                B.regrade(out, os.path.join(d, "again"), 0.0)

    def test_a_yield_row_drops_by_the_shipped_penalty(self):
        s = self.SC[2]
        lines = self.rows(("a-b", "甲甲", s))
        out = float(B.regrade_rows(lines, self.SC, B.grade_fn({}, 1, 0.0), {}, {("a b", "甲甲")})[0].split("\t")[2])
        self.assertAlmostEqual(out, s - B.NEW_BEHIND_SHIPPED)

    def test_the_committed_yield_list_names_pack_rows(self):
        pack = {(l.split("\t")[0].replace("-", " "), l.split("\t")[1]) for l in open(os.path.join(B.PACKS, "acg-add.tsv"), encoding="utf-8")}
        ys = B.read_tsv(os.path.join(B.PACKS, "acg-yield.tsv"))
        self.assertEqual(len(ys), 17)                                                 # 審過的 B=0 清單 6 個，加錯字回報第 88 列的佐拉，加重驗未處置 (a)(b) 的 10 組讀音
        self.assertTrue(all((r, w) in pack for r, w, _ in ys), [(r, w) for r, w, _ in ys if (r, w) not in pack])

    def test_an_offset_outside_the_four_groups_stops(self):
        with self.assertRaises(SystemExit):
            B.regrade_rows(self.rows(("a-b", "甲甲", self.SC[2] - 1.0)), self.SC, B.grade_fn({}, 1, 0.0), {})

    @staticmethod
    def a4_pack(name="acg-add.tsv"):
        r = subprocess.run(["git", "-C", B.ROOT, "show", f"{B.REGRADE_SRC_COMMIT}:data/packs/{name}"], capture_output=True)
        return r.stdout.decode() if r.returncode == 0 else None

    def test_empty_counts_keep_the_a4_order_outside_the_a4_readings(self):
        text = self.a4_pack()
        if text is None:
            self.skipTest("the A4 commit is not in this clone")
        lines = text.splitlines(keepends=True)
        sc = B.scores(B.base_lexicon())
        rank = B.collision_rank(B.read_tsv(os.path.join(B.PACKS, "acg-collisions.tsv")))
        out = B.regrade_rows(lines, sc, B.grade_fn({}, 1, 0.0), rank)
        def order_and_groups(ls):
            by = collections.defaultdict(list)
            for k, w, x, _ in (l.rstrip("\n").split("\t") for l in ls):
                by[k].append((float(x), w, round((sc[len(w)] - float(x)) / 0.5) * 0.5))
            return {k: [(w, g) for _, w, g in sorted(v, reverse=True)] for k, v in by.items()}
        a, b = order_and_groups(lines), order_and_groups(out)
        a4 = {"ㄧ-ㄌㄧˋ-ㄙ", "ㄎㄜˋ-ㄌㄚ-ㄌㄧˋ-ㄙ", "ㄅㄨˋ-ㄌㄧˋ-ㄊㄚˇ", "ㄅㄨˋ-ㄌㄧˋ-ㄐㄧ-ㄊㄜˋ", "ㄞˋ-ㄌㄧˋ-ㄎㄚˇ", "ㄇㄟˊ-ㄌㄧˋ", "ㄇㄧˇ-ㄙㄚˋ-ㄌㄧˋ",
              "ㄒㄧㄝˋ-ㄌㄧˋ-ㄦˇ", "ㄉㄨㄛ-ㄌㄧˋ-ㄙ", "ㄋㄚˋ-ㄒㄧㄡ",
              "ㄞˋ-ㄌㄧˋ-ㄕㄚ"}                                                   # pack-oov 把這組也改成研究順序（艾莉莎第一）
        col = open(os.path.join(B.PACKS, "acg-collisions.tsv"), encoding="utf-8").read()
        a4 |= {l.split("\t")[0].replace(" ", "-") for l in col[col.index("# pack-oov V1c 的 51 組"):].splitlines()[1:]}   # 51 組處置
        self.assertEqual({k for k in a if a[k] != b[k]} - a4, set(), "regrade changed the order or an offset group outside the A4 readings and ㄞˋ ㄌㄧˋ ㄕㄚ")
        self.assertEqual([l.split("\t")[:2] for l in lines], [l.split("\t")[:2] for l in out])


class PackOovV1(unittest.TestCase):
    """docs/spec/decoder.md §2.5: only the dispositioned readings' pack words are forced (column 4 OOV_TAG), closed over
    the string; every other row equals the source."""
    ROWS = ["a-b\t甲甲\t-7.0\tacg\n", "a-b\t乙乙\t-7.0\tacg\n", "c-d\t丙丙\t-7.0\tacg\n", "e-f\t甲甲\t-7.0\tacg\n", "g-h\t丁丁\t-7.0\tacg\n"]

    N, SC = 10 ** 9, {2: -7.0}

    def forced(self, rows, rank, yields, counts):
        return B.forced_words(rows, rank, yields, counts, self.N, self.SC)

    def test_dolisi_is_first_and_keeps_its_statistics_in_the_committed_pack(self):
        # 51 組第 17 列：ㄉㄨㄛ ㄌㄧˋ ㄙ 的多利斯排第一、通語認得（model-v6：82 次）所以不強制；多力斯強制、排在它封頂後的分數之下。
        # SJ-LM-7 臂 A 的計數詞表沒有動漫詞：多利斯、多力斯在凍結次數表裡都查不到（0 次），「通語認得就不強制」對它們不成立，
        # 兩個都強制；多利斯仍排第一（差一個 TIE）。
        rows = {r[1]: r for r in (l.rstrip("\n").split("\t") for l in open(os.path.join(B.PACKS, "acg-add.tsv"), encoding="utf-8") if l.strip())
                if r[0] == "ㄉㄨㄛ-ㄌㄧˋ-ㄙ"}
        self.assertEqual((rows["多利斯"][3], rows["多力斯"][3]), (B.OOV_TAG, B.OOV_TAG))
        self.assertLess(float(rows["多力斯"][2]), float(rows["多利斯"][2]))

    def test_source_fixes_replace_only_the_source_column(self):
        new = B.SOURCE_FIXES["一之瀨"]
        self.assertEqual(B.fix_sources("一之瀨\tchar\t舊來源@1\t\n一之瀨帆波\tchar\t別的@2\t\n"), f"一之瀨\tchar\t{new}\t\n一之瀨帆波\tchar\t別的@2\t\n")
        self.assertEqual(B.fix_sources("一之瀨\tchar\t舊來源@1\n下一列\n"), f"一之瀨\tchar\t{new}\n下一列\n")   # three columns: the newline stays
        self.assertEqual(B.fix_sources("一之瀨\n"), "一之瀨\n")

    def test_forced_words_are_the_dispositioned_readings_closed_over_the_string(self):
        rank = {("a b", "乙乙"): 0, ("a b", "甲甲"): 1}
        self.assertEqual(self.forced(self.ROWS, rank, {("c d", "丙丙")}, {}), {"甲甲", "乙乙", "丙丙"})
        self.assertEqual(self.forced(self.ROWS, rank, set(), {}), {"甲甲", "乙乙"}, "a yield reading is a dispositioned reading")
        self.assertEqual(self.forced(self.ROWS, {}, set(), {}), set())
        # V1c: the first-named word the model knows, capped no lower than S_len - KEEP_MARGIN, keeps its statistics
        self.assertEqual(self.forced(self.ROWS, rank, set(), {"乙乙": 10 ** 3, "甲甲": 7}), {"甲甲"})
        # ... but not one the cap would push far below the pack score (5 counts: log10 = -8.3 < -7.0 - 0.5)
        self.assertEqual(self.forced(self.ROWS, rank, set(), {"乙乙": 5}), {"甲甲", "乙乙"})
        # a kept first-named word that is behind on another dispositioned reading stays forced there and so everywhere
        rows = self.ROWS + ["e-f\t乙乙\t-7.0\tacg\n", "e-f\t丁丁\t-7.0\tacg\n"]
        self.assertEqual(self.forced(rows, {**rank, ("e f", "丁丁"): 0, ("e f", "乙乙"): 1}, set(), {"乙乙": 10 ** 3, "丁丁": 10 ** 3}), {"甲甲", "乙乙"})

    def test_v1_rows_keep_unforced_rows_and_tag_the_forced_ones(self):
        graded = [l.replace("-7.0", "-6.5") for l in self.ROWS]
        out = B.v1_rows(self.ROWS, graded, {"甲甲"})
        self.assertEqual([out[i] for i in (1, 2, 4)], [self.ROWS[i] for i in (1, 2, 4)], "unforced rows are the source rows")
        self.assertEqual([out[i] for i in (0, 3)], [f"a-b\t甲甲\t-6.5\t{B.OOV_TAG}\n", f"e-f\t甲甲\t-6.5\t{B.OOV_TAG}\n"], "every row of a forced string")
        self.assertEqual(B.v1_rows(self.ROWS[:2] + ["\n"] + self.ROWS[2:], graded, {"甲甲"}), out, "a blank source line does not shift the rows")

    def test_forced_rows_sit_below_the_kept_first_words_capped_score(self):
        # 乙乙 is first and kept; its core score is min(-7.0, log10(10^3 / 10^9) = -6) = -7.0 here, so the forced 甲甲 behind it, graded to
        # -6.5, is pushed to -7.0 - TIE
        rank = {("a b", "乙乙"): 0, ("a b", "甲甲"): 1}
        counts = {"乙乙": 10 ** 3}
        forced = self.forced(self.ROWS, rank, set(), counts)
        caps = B.kept_caps(self.ROWS, rank, forced, counts, self.N)
        self.assertEqual(caps, {"a-b": -7.0})
        graded = [l.replace("-7.0", "-6.5") if "甲甲" in l else l for l in self.ROWS]
        out = B.v1_rows(self.ROWS, graded, forced, caps)
        self.assertEqual(out[0], f"a-b\t甲甲\t{round(-7.0 - B.TIE, 8)!r}\t{B.OOV_TAG}\n")
        self.assertEqual(out[3], f"e-f\t甲甲\t-6.5\t{B.OOV_TAG}\n", "only the reading with the kept word is pushed down")

    def test_the_committed_pack_is_the_v1_output_of_the_a4_source(self):
        src = PackOovRegrade.a4_pack()
        if src is None:
            self.skipTest("the A4 commit is not in this clone")
        lines = src.splitlines(keepends=True)
        ys = {(r[0], r[1]) for r in B.read_tsv(os.path.join(B.PACKS, "acg-yield.tsv"))}
        counts, n = B.load_counts()
        rank = B.collision_rank(B.read_tsv(os.path.join(B.PACKS, "acg-collisions.tsv")))
        now = open(os.path.join(B.PACKS, "acg-add.tsv"), encoding="utf-8").read()
        self.assertEqual(now, B.v1_pack(lines, rank, ys, counts, n, B.scores(B.base_lexicon())), "regrade --bonus 0 of the A4 source")
        forced = {l.split("\t")[1] for l in now.splitlines() if l.endswith("\t" + B.OOV_TAG)}
        self.assertEqual([a for a, b in zip(lines, now.splitlines(keepends=True)) if a.split("\t")[1] not in forced],
                         [b for b in now.splitlines(keepends=True) if b.split("\t")[1] not in forced], "unforced rows equal the source")
        self.assertEqual((len(forced), sum(1 for l in now.splitlines() if l.endswith(B.OOV_TAG))), (328, 332))   # V1c：處置讀音（含 51 組新加的 23 個）上的字串，減去排第一、通語認得而且封頂不壓過詞包分數 0.5 以上的；SJ-LM-7 臂 A 的計數詞表沒有動漫詞，通語認得的詞包詞變少，所以 model-v6 的 302／306 變成 328／332


class RecheckBaseDecoder(unittest.TestCase):
    """The shipped-words comparison decodes its base column with the base decoder (main's
    CLI) and its candidate column with the candidate decoder; with no base decoder both columns use the candidate one."""
    def run_recheck(self, **kw):
        same = lambda pairs, prof, d=None: [w for w, _ in pairs]       # every decode returns the word itself
        with tempfile.TemporaryDirectory() as d:
            open(os.path.join(d, "reference.txt"), "w").close()
            return B.recheck(B.PACKS, d, decode=same, base_dir=B.PACKS, **kw)

    def test_the_base_column_comes_from_the_base_decoder(self):
        base = lambda pairs, prof, d=None: ["BASE"] * len(pairs)
        text = self.run_recheck(base_decode=base)
        shipped = [l.split("\t") for l in text.split("shipped (word, reading) pairs")[1].splitlines()[1:] if l.count("\t") == 4]
        self.assertTrue(shipped and all(f[3] == "BASE" and f[4] == f[0].strip() for f in shipped), shipped[:3])
        self.assertNotIn("BASE", self.run_recheck(), "without a base decoder both columns come from the candidate decoder")


class PackOovGrading(unittest.TestCase):
    """docs/spec/decoder.md §2.5: the graded score, the order inside a reading, the frozen counts table."""
    N = 10 ** 9

    def table(self, d, body="a\t5\n", n=None):
        path = os.path.join(d, "acg-counts.tsv")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(f"#model_sha256\t{'0' * 64}\n#N\t{n or self.N}\n{body}")
        return path

    def test_graded_score_formula(self):
        g = B.grade_fn({"高頻": 10 ** 6, "低頻": 1}, self.N, 0.5)
        self.assertEqual(g("高頻", -7.0), max(-7.0, -3.0 + 0.5))          # log10(1e6 / 1e9) + B beats S_len
        self.assertEqual(g("低頻", -7.0), -7.0)                            # log10(1e-9) + B = -8.5 is below S_len
        self.assertEqual(g("沒有", -7.0), -7.0)                            # not in the table: S_len
        self.assertEqual(B.grade_fn({"高頻": 10 ** 6}, self.N, 0.0)("高頻", -7.0), -3.0)
        self.assertEqual(B.grade_fn({"高頻": 10 ** 6}, self.N, 1.0)("高頻", -7.0), -2.0)

    def test_order_inside_a_reading_follows_ordered_even_when_a_later_word_is_more_frequent(self):
        reading = {"甲甲": ["ㄅ", "ㄅ"], "乙乙": ["ㄅ", "ㄅ"], "丙丙": ["ㄅ", "ㄅ"]}
        g = B.grade_fn({"甲甲": 10, "乙乙": 10 ** 6, "丙丙": 10 ** 7}, self.N, 0.0)
        rows = B.pack_rows(["甲甲", "乙乙", "丙丙"], reading, {2: -7.0}, grade=g)
        score = {l.split("\t")[1]: float(l.split("\t")[2]) for l in rows}
        self.assertEqual(score["甲甲"], -7.0)                               # g = max(-7, -8 + 0)
        self.assertAlmostEqual(score["乙乙"], -7.0 - B.TIE, places=8)       # g = -3 but never above the row before
        self.assertAlmostEqual(score["丙丙"], -7.0 - 2 * B.TIE, places=8)
        self.assertGreater(score["甲甲"], score["乙乙"])
        self.assertGreater(score["乙乙"], score["丙丙"])

    def test_a_reading_is_lifted_as_a_whole_and_new_words_still_sit_behind_shipped_ones(self):
        reading = {"舊詞": ["ㄅ", "ㄅ"], "新詞": ["ㄅ", "ㄅ"], "新乙": ["ㄅ", "ㄅ"]}
        g = B.grade_fn({"舊詞": 10 ** 6, "新詞": 10 ** 6, "新乙": 10 ** 6}, self.N, 0.0)
        score = lambda rows: {l.split("\t")[1]: float(l.split("\t")[2]) for l in rows}
        got = score(B.pack_rows(["舊詞", "新詞", "新乙"], reading, {2: -7.0}, shipped={"舊詞"}, grade=g))
        self.assertEqual(got["舊詞"], -3.0)
        self.assertAlmostEqual(got["新詞"], -3.0 - B.TIE - B.NEW_BEHIND_SHIPPED, places=8)    # chain first, the penalty after
        self.assertAlmostEqual(got["新乙"], -3.0 - 2 * B.TIE - B.NEW_BEHIND_SHIPPED, places=8)   # the penalty does not stack down the chain

    def test_a_yield_row_is_lowered_by_new_behind_shipped_after_the_grade_like_regrade_rows(self):
        reading = {"甲甲": ["ㄅ", "ㄅ"], "乙乙": ["ㄅ", "ㄅ"]}
        g = B.grade_fn({"甲甲": 10 ** 6, "乙乙": 10 ** 6}, self.N, 0.0)
        score = lambda rows: {l.split("\t")[1]: float(l.split("\t")[2]) for l in rows}
        base = score(B.pack_rows(["甲甲", "乙乙"], reading, {2: -7.0}, grade=g))
        got = score(B.pack_rows(["甲甲", "乙乙"], reading, {2: -7.0}, grade=g, yields={("ㄅ ㄅ", "甲甲")}))
        self.assertAlmostEqual(got["甲甲"], base["甲甲"] - B.NEW_BEHIND_SHIPPED, places=8)
        self.assertAlmostEqual(got["乙乙"], base["乙乙"], places=8)    # the chain was built before the subtraction

    def test_no_grade_is_the_old_s_len_rows(self):
        reading = {"甲甲": ["ㄅ", "ㄅ"], "乙乙": ["ㄅ", "ㄅ"]}
        rows = B.pack_rows(["甲甲", "乙乙"], reading, {2: -7.0})
        self.assertEqual([l.split("\t")[2] for l in rows], ["-7.0", repr(round(-7.0 - B.TIE, 8))])

    def test_counts_table_missing_or_changed_stops_and_the_model_file_is_not_looked_at(self):
        with tempfile.TemporaryDirectory() as d:
            path = self.table(d, "a\t5\nb\t7\n")
            sha = B.bo.sha256_file(path)
            with self.assertRaises(SystemExit):
                B.load_counts(os.path.join(d, "nope.tsv"), sha)                  # missing
            with self.assertRaises(SystemExit):
                B.load_counts(path, "")                                           # pin not set
            with open(path, "a", encoding="utf-8") as f:
                f.write("c\t9\n")
            with self.assertRaises(SystemExit):
                B.load_counts(path, sha)                                          # the table was edited
            path = self.table(d, "a\t5\nb\t7\n")
            want = B.load_counts(path, sha)
            self.assertEqual(want, ({"a": 5, "b": 7}, self.N))
            with mock.patch.object(B, "LM", os.path.join(d, "another-model.sjlm")):    # data/lm replaced by something else: same table, same rows
                got = B.load_counts(path, sha)
                reading = {"甲甲": ["ㄅ", "ㄅ"]}
                self.assertEqual(got, want)
                self.assertEqual(B.pack_rows(["甲甲"], reading, {2: -7.0}, grade=B.grade_fn(*got, 0.0)), B.pack_rows(["甲甲"], reading, {2: -7.0}, grade=B.grade_fn(*want, 0.0)))

    def test_freeze_counts_checks_the_model_and_records_it(self):
        model = os.path.join(B.ROOT, "eval", "golden", "kn-tiny", "bigram.sjlm")
        with tempfile.TemporaryDirectory() as d:
            add, out = os.path.join(d, "add.tsv"), os.path.join(d, "counts.tsv")
            with open(add, "w", encoding="utf-8") as f:
                f.write("ㄊㄚ\t他\t-7.0\tacg\nㄓㄢˋ\t占\t-7.0\tacg\nㄅ\t沒見過\t-7.0\tacg\n")
            with self.assertRaises(SystemExit):
                B.freeze_counts(model, out, add, model_sha="0" * 64)               # not the pinned model: nothing written
            self.assertFalse(os.path.exists(out))
            self.assertGreater(B.freeze_counts(model, out, add, model_sha=B.bo.sha256_file(model)), 0)
            lines = open(out, encoding="utf-8").read().splitlines()
            self.assertEqual(lines[0], f"#model_sha256\t{B.bo.sha256_file(model)}")
            self.assertTrue(lines[1].startswith("#N\t"))
            words = dict(l.split("\t") for l in lines[2:])
            self.assertIn("他", words)
            self.assertNotIn("沒見過", words)                                        # count 0: left out, so it falls back to S_len

    def test_freeze_counts_command_line_takes_the_expected_model(self):
        for argv, want in ([], B.MODEL_V6_SHA), (["--expected-model", "ab" * 32], "ab" * 32):
            with mock.patch.object(sys, "argv", ["build_acg_pack.py", "freeze-counts"] + argv), \
                 mock.patch.object(B, "freeze_counts", return_value=1) as fc, mock.patch.object(B.bo, "sha256_file", return_value="x"), contextlib.redirect_stdout(io.StringIO()):
                B.main()
            fc.assert_called_once_with(model_sha=want)

    def test_the_committed_pack_shares_no_string_with_lexicon_words(self):
        pack = second_column(os.path.join(B.PACKS, "acg-add.tsv"))
        self.assertGreater(len(pack), 10000)
        self.assertEqual(pack & B.lexicon_words(), set())


# ---- a fake API serving a small, fixed corner of Wikipedia

YEAR_LIST = """{{noteTA|G1=Anime}}
== 電視動畫 ==
{| class="wikitable sortable" style="width:100%"
!style="width:12%"|開始日－結束日!!作品名!!原名!!製作公司!!話數
|-
|1月3日<!--22:30--><ref group="冬">[[不要這個]]</ref>－3月26日||[[新作動畫 (動畫)|新作動畫]]||{{lang|ja|しんさく}}||[[某公司]]||12話
|-
|rowspan=2|4月4日||{{link-ja|紅連結|あか}}||{{lang|ja|x}}||[[某公司]]||12話
|-
|[[風之谷#第2季|風之谷]]（第2期）||{{lang|ja|y}}||z||12話
|-
|7月||[[新作動畫 (動畫)#第2季|新作動畫 第2期]]||{{lang|ja|z}}||w||12話
|-
|10月||[[紅連結作品]]||{{lang|ja|r}}||w||12話
|-
|10月||[[傳統作品]]||{{lang|ja|t}}||w||12話
|}
== 劇場版 ==
{| class="wikitable"
|-
!上映日!!作品名!!原名
|-
|8月1日
|[[File:x.jpg]][[:ja:外語連結]]
|{{lang|ja|a}}
|}
"""
GROUPS = """# 區段\t組名\t模組\t收錄\t類別或理由
作品\t碇系\tEVA\tinclude\t動畫
作品\t遊戲系\tGames\tinclude\t遊戲
作品\t某電影\tMovie\texclude\t電影
"""
LIST = """{| class="wikitable"
| colspan=4 div style="text-align: center;" | 艺术、影视与ACG（三）：作品
{{CGroup/list/item|碇系|EVA|--|x}}
{{CGroup/list/item|遊戲系|Games|--|x}}
{{CGroup/list/item|某電影|Movie|--|x}}
{{CGroup/list/item|新作|NewWork|--|x}}
"""
TS = {"list": "2026-10-01T00:00:00Z", "eva": "2026-10-05T00:00:00Z", "games": "2026-10-08T12:00:00Z", "movie": "2026-09-01T00:00:00Z"}
PAGES = {
    "Template:CGroup/list": (1, TS["list"], LIST),
    "Template:CGroup/EVA": (2, TS["eva"], "{{CItem|zh-tw:碇源堂; zh-cn:碇源堂}}\n{{CItem|zh-tw:朋友}}\n{{CItem|zh-hant:螢火蟲之墓}}"),
    "Template:CGroup/Games": (3, TS["games"], "{{CItem|zh-tw:豐之谷}}\n{{CItem|zh-tw:阿庫雷特}}"),
    "Template:CGroup/Movie": (4, TS["movie"], "{{CItem|zh-tw:怪獸電力公司}}"),
    "風之谷 (電影)": (5, "2026-10-02T00:00:00Z", ""),
    "2026年日本動畫列表": (8, "2026-10-09T00:00:00Z", YEAR_LIST),
    "風之谷角色列表": (6, "2026-10-03T00:00:00Z", ""),
}
ARTICLE = ("<h2>登場人物</h2><ul><li>阿庫雷特（アクレット）</li><li>朋友（ともだち）</li><li>米卡莎的母親（ママ）</li></ul>")
REVID = {"風之谷": 5, "風之谷角色列表": 6, "新作動畫 (動畫)": 7, "传统作品": 9}
CONVERTED = {"傳統作品": "传统作品"}      # 簡繁不同的標題：wikitext 的 [[傳統作品]] 找得到，action=parse 要用實際標題
PARSES = {
    "風之谷": {"title": "風之谷 (電影)", "displaytitle": "<span>風之谷 (電影)</span>", "text": ARTICLE, "links": [
        {"ns": 0, "title": "風之谷角色列表", "exists": True}, {"ns": 0, "title": "不存在角色列表", "exists": False}]},
    "風之谷角色列表": {"title": "風之谷角色列表", "displaytitle": "風之谷角色列表", "text": "<h2>人物</h2><ul><li>碇真次郎（シンジロウ）</li></ul>", "links": []},
    # 年度清單上的作品：艾蓮娜 第一次出現沒有原名、第二次有（所有出現都判斷）；卡羅爾 的原名不在緊接的括號裡（相鄰檢查）
    "新作動畫 (動畫)": {"title": "新作動畫 (動畫)", "displaytitle": "<span>新作動畫 (動畫)</span>", "links": [],
                        "text": "<h2>登場人物</h2><ul><li>艾蓮娜</li><li>卡羅爾，主角（キャロル）</li></ul><h2>角色介紹</h2><dl><dt>艾蓮娜（エレナ）</dt></dl>"},
    "传统作品": {"title": "传统作品", "displaytitle": "傳統作品", "text": "", "links": []},
}


class FakeApi:
    parsed = []
    parses = PARSES

    def wiki(self, **p):
        if p.get("converttitles"):                  # resolve_titles：存在的標題、簡繁轉換、紅連結
            ts = p["titles"].split("|")
            gone = lambda t: CONVERTED.get(t, t) not in self.parses and t not in PAGES
            return {"query": {"converted": [{"from": t, "to": CONVERTED[t]} for t in ts if t in CONVERTED],
                              "pages": [{"title": CONVERTED.get(t, t), **({"missing": True} if gone(t) else {"pageid": 1})} for t in ts]}}
        if p["action"] == "parse":
            self.parsed.append(p["page"])
            if p["page"] not in self.parses:
                raise RuntimeError({"code": "missingtitle"})
            assert "revid" in p["prop"]
            return {"parse": dict(self.parses[p["page"]], revid=REVID[p["page"]])}
        out = []
        for t in p["titles"].split("|"):
            if t not in PAGES:
                out.append({"title": t, "missing": True})
                continue
            rid, ts, text = PAGES[t]
            rev = {"revid": rid, "timestamp": ts}
            if "content" in p["rvprop"]:
                rev["slots"] = {"main": {"content": text}}
            out.append({"title": t, "revisions": [rev]})
        return {"query": {"pages": out}}

    def sparql(self, query):
        return {"results": {"bindings": [{"w": {"value": "http://www.wikidata.org/entity/Q1"}, "sl": {"value": "50"},
                                          "art": {"value": "https://zh.wikipedia.org/wiki/%E9%A2%A8%E4%B9%8B%E8%B0%B7"}}]}}


READINGS = {  # tools/readings.py needs the MOE dictionary; the fixture fixes the readings instead
    "碇源堂": "ㄉㄧㄥˋ ㄩㄢˊ ㄊㄤˊ", "螢火蟲之墓": "ㄧㄥˊ ㄏㄨㄛˇ ㄔㄨㄥˊ ㄓ ㄇㄨˋ", "風之谷": "ㄈㄥ ㄓ ㄍㄨˇ",
    "豐之谷": "ㄈㄥ ㄓ ㄍㄨˇ", "阿庫雷特": "ㄚ ㄎㄨˋ ㄌㄟˊ ㄊㄜˋ", "奇希莉卡": "ㄑㄧˊ ㄒㄧ ㄌㄧˋ ㄎㄚˇ",
    "新作動畫": "ㄒㄧㄣ ㄗㄨㄛˋ ㄉㄨㄥˋ ㄏㄨㄚˋ", "傳統作品": "ㄔㄨㄢˊ ㄊㄨㄥˇ ㄗㄨㄛˋ ㄆㄧㄣˇ", "艾蓮娜": "ㄞˋ ㄌㄧㄢˊ ㄋㄚˋ", "卡羅爾": "ㄎㄚˇ ㄌㄨㄛˊ ㄦˇ",
}


FAKE_V040 = tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False, encoding="utf-8")
FAKE_V040.write("沒有這個詞\n")
FAKE_V040.close()
atexit.register(os.unlink, FAKE_V040.name)     # 模組層級的暫存檔，跑完就刪


def build(api, *a, **k):
    """B.build without the committed acg-keep-both.tsv and v0.4.0 word list (they name real pack words, and some fixture words are real ones such as 風之谷
    and 奇希莉卡; a fake build has none of them shipped) unless a test passes its own. The fixture's second 風之谷 spelling is the made-up 豐之谷: the
    real 楓之谷 is a `補詞` overlay word now, so a pack build drops it before the collision test sees it."""
    k.setdefault("keep_both_tsv", "/nonexistent/acg-keep-both.tsv")
    k.setdefault("v040_words", FAKE_V040.name)
    k.setdefault("v040_sha", hashlib.sha256("沒有這個詞\n".encode()).hexdigest())
    return B.build(api, *a, **k)


def fake_readings(words):
    return {w: (READINGS[w].split(), False) for w in words if w in READINGS}


class Build(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp()
        cls.addClassCleanup(shutil.rmtree, cls.tmp, True)
        cls.groups = os.path.join(cls.tmp, "groups.tsv")
        open(cls.groups, "w", encoding="utf-8").write(GROUPS)
        cls.manual = os.path.join(cls.tmp, "manual.tsv")
        open(cls.manual, "w", encoding="utf-8").write("# m\n奇希莉卡\t無職轉生\t角色\n朋友\t基底已有\t去重\n")
        cls.none = os.path.join(cls.tmp, "none.tsv")                       # 沒有處置檔
        cls.excl = os.path.join(cls.tmp, "collisions.tsv")
        open(cls.excl, "w", encoding="utf-8").write("# c\nㄈㄥ ㄓ ㄍㄨˇ\t風之谷\t豐之谷\t保留既有的名字\n")

    def build(self, collisions, exclude=None, decode=None, years=()):
        # 解碼器是假的（真的解碼器每次建置要跑 4 個 CLI 程序，結果還跟著出貨的模型變：通語 SJ-LM-7-9.7M 自己就把 風之谷 排在 豐之谷 前面）；
        # 預設每個詞都解成它自己，要測衝突的測試自己給會「換掉第一名」的解碼器。
        return build(FakeApi(), self.groups, collisions, self.manual, readings=fake_readings, exclude_tsv=exclude or self.none, years=years, min_year_works=1,
                       decode=decode or (lambda pairs, prof, packs=None: [w for w, _ in pairs]))

    def test_pack_content_and_filters(self):
        files, manifest, col, unread, ref, _ = self.build(self.excl)
        words = {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}
        self.assertEqual(words, {"碇源堂", "螢火蟲之墓", "風之谷", "阿庫雷特", "奇希莉卡"})   # 奇希莉卡 來自手動清單；手動的 朋友 被去重丟掉
        self.assertNotIn("怪獸電力公司", words)        # 排除的組
        self.assertNotIn("朋友", words)                # 基底已有（轉換組與人物都一樣）
        self.assertNotIn("豐之谷", words)              # acg-collisions.tsv 排除
        self.assertIn("怪獸電力公司", ref)             # 但在參考名單裡
        self.assertIn("豐之谷", ref)
        self.assertIn("米卡莎的母親", ref)             # 參考名單含所有抽出來的人名，在嚴格過濾之前
        self.assertNotIn("米卡莎的母親", words)
        self.assertEqual(manifest["unclassified_groups"], ["新作 (NewWork)"])
        self.assertEqual(manifest["version"], "20261008-" + hashlib.sha256(files["acg-add.tsv"].encode()).hexdigest()[:8])   # 最新來源頁的日期（不是建置日期）加內容雜湊
        self.assertEqual(manifest["revision_ids"], {"min": 1, "max": 6, "pages": 6})            # 條目的 revid 來自 parse 同一次回應
        self.assertEqual(manifest["sources"], {"cgroup": 3, "char": 1, "title": 1, "manual": 1})
        self.assertEqual(col, {})
        self.assertEqual(unread, ["碇真次郎"])         # 角色列表條目裡的名字通過過濾，但讀音拼不出（夾具沒給）就丟掉
        for line in files["acg-add.tsv"].splitlines():
            self.assertEqual(len(line.split("\t")), 4)
            self.assertTrue(line.endswith("\tacg"))

    def test_year_list_works_are_built_and_every_name_occurrence_is_judged(self):
        files, manifest, _, _, ref, _ = self.build(self.excl, years=[2026])
        words = {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}
        self.assertIn("新作動畫", words)                # 年度清單的作品：顯示標題進詞包
        self.assertIn("艾蓮娜", words)                  # 第一次出現沒有原名，第二次有：收
        self.assertIn("卡羅爾", ref)
        self.assertNotIn("卡羅爾", words)               # 原名不在緊接的括號裡：不收，但仍在參考名單
        self.assertIn("艾蓮娜\tchar\t新作動畫 (動畫)@7\t", files["acg-sources.tsv"])
        self.assertIn("傳統作品", words)                # 標題簡繁不同的條目（實際標題 传统作品）也取得到，顯示標題是 zh-tw
        self.assertEqual(manifest["articles_missing"], ["紅連結作品"])      # 紅連結記下來、不去 parse；製作公司欄的連結沒有被當成條目
        self.assertNotIn("紅連結作品", FakeApi.parsed)
        self.assertNotIn("某公司", FakeApi.parsed)
        self.assertEqual(manifest["yearly_lists"], {"2026": {"title": "2026年日本動畫列表", "revid": 8, "ts": "2026-10-09T00:00:00Z", "links": 4}})
        self.assertEqual(manifest["latest_source_revision"], "2026-10-09T00:00:00Z")      # 清單頁的時間算進版號的日期
        self.assertTrue(manifest["version"].startswith("20261009-"))

    def test_a_changed_pack_changes_the_version(self):
        manual = os.path.join(self.tmp, "manual2.tsv")
        open(manual, "w", encoding="utf-8").write(open(self.manual, encoding="utf-8").read() + "艾倫葉卡\t某作品\t角色\n")
        more = build(FakeApi(), self.groups, self.excl, manual, readings=lambda w: fake_readings(w) | {"艾倫葉卡": (["ㄞˋ", "ㄌㄨㄣˊ", "ㄧㄝˋ", "ㄎㄚˇ"], False)}, exclude_tsv=self.none, years=(),
                        decode=lambda pairs, prof, packs=None: [w for w, _ in pairs])[1]
        base = self.build(self.excl)[1]
        self.assertEqual(more["version"][:8], base["version"][:8])            # 來源頁沒變，日期一樣
        self.assertNotEqual(more["version"], base["version"])                 # 內容變了，版號就變

    def test_cached_missingtitle_is_replayed_offline(self):
        d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, d, True)
        api = B.Api(d, offline=True)
        key = B.Api.key(dict(action="parse", page="已刪除", format="json", formatversion="2", maxlag="5"))
        open(os.path.join(d, key + ".json"), "w").write('{"error": {"code": "missingtitle"}}')
        with self.assertRaises(RuntimeError) as c:
            api.wiki(action="parse", page="已刪除")
        self.assertEqual(c.exception.args[0]["code"], "missingtitle")

    def test_a_manual_words_fourth_column_adds_a_reading(self):
        manual = os.path.join(self.tmp, "manual3.tsv")
        open(manual, "w", encoding="utf-8").write("奇希莉卡\t無職轉生\t角色\tㄑㄧˊ ㄒㄧ ㄌㄧˋ ㄍㄚˇ\n")
        files = build(FakeApi(), self.groups, self.excl, manual, readings=fake_readings, exclude_tsv=self.none, years=(),
                        decode=lambda pairs, prof, packs=None: [w for w, _ in pairs])[0]
        self.assertIn("ㄑㄧˊ-ㄒㄧ-ㄌㄧˋ-ㄍㄚˇ\t奇希莉卡\t", files["acg-add.tsv"])         # 另外的讀音
        self.assertIn("ㄑㄧˊ-ㄒㄧ-ㄌㄧˋ-ㄎㄚˇ\t奇希莉卡\t", files["acg-add.tsv"])         # 讀音工具的讀音也還在
        bad = os.path.join(self.tmp, "manual4.tsv")
        open(bad, "w", encoding="utf-8").write("奇希莉卡\t無職轉生\t角色\tㄑㄧˊ ㄒㄧ\n")
        with self.assertRaises(SystemExit):
            build(FakeApi(), self.groups, self.excl, bad, readings=fake_readings, exclude_tsv=self.none, years=(), decode=lambda pairs, prof, packs=None: [w for w, _ in pairs])

    def test_manual_words_carry_their_own_source_tag(self):
        files, *_ = self.build(self.excl)
        self.assertIn("奇希莉卡\tmanual\t無職轉生\t", files["acg-sources.tsv"])

    def test_same_cache_twice_is_identical(self):
        a = self.build(self.excl)
        b = self.build(self.excl)
        self.assertEqual(a[0], b[0])
        self.assertEqual(a[1], b[1])
        self.assertEqual(B.collisions_text(a[2], a[1]), B.collisions_text(b[2], b[1]))
        out = [tempfile.mkdtemp(), tempfile.mkdtemp()]
        for d in out:
            self.addCleanup(shutil.rmtree, d, True)
        for d, r in zip(out, (a, b)):
            B.write_all(r[0], r[1], d)
        for name in ("acg-add.tsv", "acg-sources.tsv", "acg.json"):
            self.assertEqual(open(os.path.join(out[0], name), "rb").read(), open(os.path.join(out[1], name), "rb").read())
        m = json.load(open(os.path.join(out[0], "acg.json"), encoding="utf-8"))
        for name, meta in m["files"].items():
            self.assertEqual(hashlib.sha256(open(os.path.join(out[0], name), "rb").read()).hexdigest(), meta["sha256"])

    def test_collisions_are_listed_without_a_disposition(self):
        # 夾具裡 風之谷（作品標題）與 豐之谷（轉換組）都在詞包、同讀音、來源數相同；開了詞包第一名是 豐之谷（假解碼器：不開是 風之谷），
        # 所以風之谷被換掉，列為未處置（正式資料由 acg-collisions.tsv 處置）。其他詞開不開都解成自己。
        displace = lambda pairs, prof, packs=None: [("豐之谷" if packs else "風之谷") if w in ("豐之谷", "風之谷") else w for w, _ in pairs]
        _, manifest, col, _, _, _ = self.build(self.none, decode=displace)
        self.assertIn("ㄈㄥ ㄓ ㄍㄨˇ", col)
        self.assertNotIn("ㄉㄧㄥˋ ㄩㄢˊ ㄊㄤˊ", col)                   # 碇源堂：開不開第一名都沒變
        self.assertNotIn("ㄧㄥˊ ㄏㄨㄛˇ ㄔㄨㄥˊ ㄓ ㄇㄨˋ", col)         # 螢火蟲之墓：同上
        self.assertEqual(manifest["unresolved_collision_readings"], 1)      # 豐之谷／風之谷 那一個，沒有處置檔

    def test_a_collision_counts_only_when_the_pack_changes_the_top1(self):
        # 開了詞包第一名沒變的（只多一個候選），不列為衝突；第一名被換掉的才列。
        reading = {"芭芭": ("ㄅㄚ", "ㄅㄚ"), "豐之谷": ("ㄈㄥ", "ㄓ", "ㄍㄨˇ")}
        def decode(pairs, prof, packs=None):
            out = []
            for w, _ in pairs:
                if w == "芭芭":
                    out.append("巴巴")                         # 開不開都是 巴巴
                else:
                    out.append("豐之谷" if packs else "風之谷")  # 開了被換掉
            return out
        col = B.detect_collisions(["芭芭", "豐之谷"], reading, [], {"巴巴", "風之谷"}, decode=decode)
        self.assertNotIn("ㄅㄚ ㄅㄚ", col)
        self.assertIn("ㄈㄥ ㄓ ㄍㄨˇ", col)

    def test_a_pack_word_that_displaces_an_existing_lexicon_word_is_a_type_c_collision(self):
        reading = {"歐兜邁": ("ㄡ", "ㄉㄡ", "ㄇㄞˋ"), "甲甲甲": ("ㄅㄚ", "ㄅㄚ", "ㄅㄚ"), "乙乙乙": ("ㄆㄚ", "ㄆㄚ", "ㄆㄚ")}
        def decode(pairs, prof, packs=None):
            if not packs:
                return ["歐兜賣" if w == "歐兜邁" else ("丙丙丙" if w == "甲甲甲" else w) for w, _ in pairs]
            return [w for w, _ in pairs]                       # 開了之後第一名都是 w 自己
        # 歐兜賣 是既有詞庫的詞 → c；丙丙丙 不在既有詞庫也不在參考名單 → 不列；乙乙乙 開不開都一樣 → 不列
        col = B.detect_collisions(["歐兜邁", "甲甲甲", "乙乙乙"], reading, [], set(), decode=decode, existing={"歐兜賣"})
        self.assertEqual(col, {"ㄡ ㄉㄡ ㄇㄞˋ": [("歐兜邁", "c", "chat", "歐兜賣", "歐兜邁"), ("歐兜邁", "c", "formal", "歐兜賣", "歐兜邁")]})

    def test_type_c_words_are_dropped_by_rule_and_the_rest_is_rerun(self):
        # 詞包詞擠掉既有詞（朋友 在基底）→ 丟掉詞包詞，不需要 acg-collisions.tsv 的列。
        def decode(pairs, prof, packs=None):       # 阿庫雷特：不開是 朋友；開了而且詞包裡有它就是它自己
            pack = open(os.path.join(packs, "acg-add.tsv"), encoding="utf-8").read() if packs else ""
            return [w if (w != "阿庫雷特" or w in pack) else "朋友" for w, _ in pairs] if packs else ["朋友" if w == "阿庫雷特" else w for w, _ in pairs]
        files, manifest, col, _, _, dropped = build(FakeApi(), self.groups, self.none, self.manual, decode=decode, readings=fake_readings, exclude_tsv=self.none, years=())
        self.assertNotIn("阿庫雷特", {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()})
        self.assertEqual([(w, o) for _, w, o, _ in dropped], [("阿庫雷特", "朋友")])
        self.assertEqual((manifest["dropped_by_lexicon_rule"], manifest["unresolved_collision_readings"]), (1, 0))

    def test_a_decision_covers_only_the_words_it_names(self):
        # 夾具：開了詞包，阿庫雷特 的第一名被換成 奇希莉卡（詞包內同音），在 阿庫雷特 的讀音上有一筆衝突。
        def decode(pairs, prof, packs=None):
            return ["奇希莉卡" if packs and w == "阿庫雷特" else w for w, _ in pairs]
        def run(row):
            c = os.path.join(self.tmp, "c.tsv")
            open(c, "w", encoding="utf-8").write(row)
            return build(FakeApi(), self.groups, c, self.manual, decode=decode, readings=fake_readings, exclude_tsv=self.none, years=())[2]
        r = "ㄚ ㄎㄨˋ ㄌㄟˊ ㄊㄜˋ"
        self.assertIn(r, run(f"{r}\t某個舊詞\t+另一個舊詞\t別的詞已處置\n"))   # 同讀音但沒點名 阿庫雷特：新詞照樣列出
        self.assertIn(r, run(f"{r}\t阿庫雷特\t+某個舊詞\t點名了\n"))           # 點名了阿庫雷特，但開了之後的第一名奇希莉卡沒被點名：新詞搶走第一名，照樣列出
        self.assertIn(r, run(f"{r}\t阿庫雷特\t+奇希莉卡\t兩個都點名，但保留的詞阿庫雷特不是第一名\n"))      # 保留的詞必須是第一名，點名第二個不夠
        self.assertNotIn(r, run(f"{r}\t奇希莉卡\t+阿庫雷特\t保留的詞奇希莉卡是第一名\n"))

    def test_the_keep_word_is_the_first_row_whose_keep_word_is_in_the_pack(self):
        # 同一個讀音兩列：第一列點名的詞都不在詞包 → 以後面的列為準（`first_named`：名次最前、還在詞包的點名的詞）
        def decode(pairs, prof, packs=None):
            return ["奇希莉卡" if packs and w == "阿庫雷特" else w for w, _ in pairs]
        r = "ㄚ ㄎㄨˋ ㄌㄟˊ ㄊㄜˋ"
        c = os.path.join(self.tmp, "c2.tsv")
        def run(rows):
            open(c, "w", encoding="utf-8").write(rows)
            return build(FakeApi(), self.groups, c, self.manual, decode=decode, readings=fake_readings, exclude_tsv=self.none, years=())[2]
        self.assertNotIn(r, run(f"{r}\t某個舊詞\t+另一個舊詞\t第一列的保留的詞不在詞包\n{r}\t奇希莉卡\t+阿庫雷特\t第二列\n"))
        self.assertIn(r, run(f"{r}\t某個舊詞\t+另一個舊詞\t第一列都不在詞包\n{r}\t阿庫雷特\t+某個舊詞\t第二列保留阿庫雷特但第一名是奇希莉卡\n"))
        # 第一列的保留的詞不在詞包、但 + 後面的詞在：排序上它排在第二列之前，所以它才是該有的第一名
        self.assertNotIn(r, run(f"{r}\t某個舊詞\t+奇希莉卡\t第一列的保留的詞不在詞包\n{r}\t阿庫雷特\t+某個舊詞\t第二列\n"))

    def test_the_required_first_word_is_the_first_named_word_in_ordering(self):
        # 兩列的保留的詞都在詞包：第一列的保留的詞名次在前，所以它必須是第一名（`first_named`）
        def decode(pairs, prof, packs=None):
            return ["奇希莉卡" if packs and w == "阿庫雷特" else w for w, _ in pairs]
        r = "ㄚ ㄎㄨˋ ㄌㄟˊ ㄊㄜˋ"
        c = os.path.join(self.tmp, "c3.tsv")
        def run(rows):
            open(c, "w", encoding="utf-8").write(rows)
            return build(FakeApi(), self.groups, c, self.manual, decode=decode, readings=fake_readings, exclude_tsv=self.none, years=())[2]
        both = f"{r}\t阿庫雷特\t+某個舊詞\t第一列\n{r}\t奇希莉卡\t+阿庫雷特\t第二列\n"
        self.assertIn(r, run(both))                    # 第一名是奇希莉卡，但第一列的保留的詞阿庫雷特才該是第一名
        self.assertNotIn(r, run(f"{r}\t奇希莉卡\t+阿庫雷特\t第一列\n{r}\t阿庫雷特\t+某個舊詞\t第二列\n"))    # 順序反過來就對了
        rank = B.collision_rank([[r, "阿庫雷特", "+某個舊詞", ""], [r, "奇希莉卡", "+阿庫雷特", ""]])
        self.assertEqual(B.first_named(rank, {"阿庫雷特", "奇希莉卡"}), {r: "阿庫雷特"})
        self.assertEqual(B.first_named(rank, {"奇希莉卡"}), {r: "奇希莉卡"})              # 第一個不在詞包就看後面的

    def test_a_row_may_not_keep_a_word_and_name_it_as_the_other_word(self):
        bad = os.path.join(self.tmp, "self.tsv")
        open(bad, "w", encoding="utf-8").write("ㄅㄚ\t甲甲\t+甲甲\t自己點名自己\n")
        with self.assertRaises(SystemExit):
            B.read_collisions(bad)

    def test_excluded_strings_leave_the_pack_and_the_reference_list(self):
        excl = os.path.join(self.tmp, "exclude.tsv")
        open(excl, "w", encoding="utf-8").write("# e\n碇源堂\t測試排除\n不在來源裡\t沒抽到的字串不計\n")
        files, manifest, _, _, ref, _ = self.build(self.excl, excl)
        words = {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}
        self.assertNotIn("碇源堂", words)
        self.assertNotIn("碇源堂", ref)
        self.assertIn("螢火蟲之墓", words)
        self.assertEqual(manifest["excluded_by_exclude_tsv"], 1)
        self.assertEqual(self.build(self.excl)[1]["excluded_by_exclude_tsv"], 0)   # 沒有排除檔
        bad = os.path.join(self.tmp, "bad-exclude.tsv")
        open(bad, "w", encoding="utf-8").write("碇源堂\n")                    # 少了理由
        with self.assertRaises(SystemExit):
            self.build(self.excl, bad)

    def test_the_committed_exclusions_are_applied_to_the_committed_pack(self):
        pack = second_column(os.path.join(B.PACKS, "acg-add.tsv"))
        rows = B.read_tsv(os.path.join(B.PACKS, "acg-exclude.tsv"))
        self.assertGreater(len(rows), 0)
        for w, why in rows:
            self.assertNotIn(w, pack, w)
            self.assertTrue(why)

    def test_the_committed_dispositions_are_applied_to_the_committed_pack(self):
        pack = second_column(os.path.join(B.PACKS, "acg-add.tsv"))
        rows = B.read_tsv(os.path.join(B.PACKS, "acg-collisions.tsv"))
        self.assertGreater(len(rows), 100)
        for reading, keep, exclude, why in rows:
            if exclude.startswith("+"):                # 兩個都留：兩個詞都在詞包裡
                self.assertIn(keep, pack, keep)
                self.assertIn(exclude[1:], pack, exclude)
            else:
                self.assertNotIn(exclude, pack, exclude)
            self.assertTrue(why)
        self.assertIn("風之谷", pack)
        self.assertNotIn("豐之谷", pack)

    def test_every_decided_readings_keep_word_is_first_with_the_committed_pack(self):
        # 每個有處置列的讀音，只要詞包改變了第一名，新的第一名就必須是 `first_named`（名次最前、還在詞包的點名的詞；聊天與書面；出貨的詞包與真的解碼器）。
        # 詞包沒有改變第一名（詞庫的詞或解碼器拼出的字串原本就贏）的讀音不算：保留的詞贏不了語言模型是已知的限制。
        rank = B.collision_rank(B.read_tsv(os.path.join(B.PACKS, "acg-collisions.tsv")))
        first = B.first_named(rank, second_column(os.path.join(B.PACKS, "acg-add.tsv")))         # 和建置工具同一個定義
        self.assertGreater(len(first), 100)
        pairs = [(k, r.split()) for r, k in first.items()]
        for prof in ("chat", "formal"):
            on, off = B.top1(pairs, prof, B.PACKS), B.top1(pairs, prof)
            bad = [(k, g) for (k, _), g, o in zip(pairs, on, off) if g != k and g != o and (k, prof) not in B.FIRST_NAMED_EXCEPTIONS]
            self.assertEqual(bad, [], prof)


class DecodeThreads(unittest.TestCase):
    def test_the_build_decodes_on_every_core(self):
        # 建置的解碼都經過 top1；只開 1 個執行緒時 32 核的 VM 只用到一個核心
        seen = []

        def run(cmd, **_):
            seen.append(cmd)
            raise RuntimeError

        with mock.patch.object(B.subprocess, "run", run), mock.patch.object(B, "eval_bin", lambda: "shanjie-eval"):
            with self.assertRaises(RuntimeError):
                B.top1([("詞", ["ㄘˊ"])], "chat")
        self.assertEqual(seen[0][seen[0].index("--threads") + 1], str(B.THREADS))
        if not os.environ.get("SHANJIE_THREADS"):
            self.assertEqual(B.THREADS, 1 if sys.platform == "darwin" else os.cpu_count())


class TopOneKneserNeyTest(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §5.6: the pinned rule model decodes with --no-kn and --no-names; the shipped data/lm (--recheck) decodes like the shipped App."""

    def flags(self, lm):
        seen = []
        def fake_run(cmd, **kw):
            seen.append(cmd)
            with open(cmd[cmd.index("--dump") + 1], "w", encoding="utf-8") as f:
                f.write("1\t1\t甲\t-1.0\n")
        with mock.patch.object(B.subprocess, "run", fake_run), mock.patch.object(B, "eval_bin", lambda: "shanjie-eval"):
            self.assertEqual(B.top1([("甲", ["ㄐㄧㄚˇ"])], "chat", lm=lm), ["甲"])
        return seen[0]

    def test_rule_model_turns_kneser_ney_and_names_off_and_the_shipped_model_does_not(self):
        rule = self.flags(B.RULE_LM_DIR + "/bigram.sjlm")
        self.assertIn("--no-kn", rule)
        self.assertIn("--no-names", rule)
        shipped = self.flags(B.LM)
        self.assertNotIn("--no-kn", shipped)
        self.assertNotIn("--no-names", shipped)


# ---- A3 (docs/spec/lexicon-and-packs.md §5.8): fake HTML and a fake decoder, no network

R_A3 = "ㄚ ㄎㄨˋ ㄌㄟˊ ㄊㄜˋ"          # 阿庫雷特 的讀音
A3_LIST = ("<h2>人物</h2><ul><li>碇真次郎（シンジロウ）</li></ul>"
           "<h2>魯迪的親人</h2><dl>"
           "<dt>洛琪希·米格路迪亞（ロキシー・ミグルディア，Roxy Migurdia）</dt>"       # 兩個部分都通過
           "<dt>吉爾卡們·吉爾卡特（ギルカ）</dt>"                                      # 第一部分被 ROLE_END 擋掉，第二部分通過
           "<dt>洛爾克·貝爾戈（主角）</dt>"                                             # 全名緊接的括號沒有原名：兩部分都不收
           "<dt>洛爾克 貝爾戈（ロルク）</dt></dl>"                                      # 空白分隔照舊不收
           "<ul><li>賽妮絲（セニス）</li><li>米達利亞女王（ミダ）</li><li>阿爾法王子（アル）</li><li>貝塔王子（ベタ）</li></ul>")
A3_PARSES = dict(PARSES, **{
    "風之谷角色列表": {"title": "風之谷角色列表", "displaytitle": "風之谷角色列表", "text": A3_LIST, "links": []},
    "風之谷": dict(PARSES["風之谷"], text=ARTICLE + "<h2>劇情</h2><ul><li>艾德溫（エドウィン）</li></ul>"),      # 作品條目：非人物小標題下的名字不收
})
A3_READINGS = {"洛琪希": "ㄌㄨㄛˋ ㄑㄧˊ ㄒㄧ", "米格路迪亞": "ㄇㄧˇ ㄍㄜˊ ㄌㄨˋ ㄉㄧˊ ㄧㄚˋ", "吉爾卡特": "ㄐㄧˊ ㄦˇ ㄎㄚˇ ㄊㄜˋ", "賽妮絲": "ㄙㄞˋ ㄋㄧ ㄙ",
               "阿爾法王子": "ㄚ ㄦˇ ㄈㄚˇ ㄨㄤˊ ㄗˇ", "貝塔王子": "ㄅㄟˋ ㄊㄚˇ ㄨㄤˊ ㄗˇ", "米達利亞女王": "ㄇㄧˇ ㄉㄚˊ ㄌㄧˋ ㄧㄚˋ ㄋㄩˇ ㄨㄤˊ", "艾德溫": "ㄞˋ ㄉㄜˊ ㄨㄣ",
               "吉爾卡們": "ㄐㄧˊ ㄦˇ ㄎㄚˇ ㄇㄣ˙", "洛爾克": "ㄌㄨㄛˋ ㄦˇ ㄎㄜˋ", "貝爾戈": "ㄅㄟˋ ㄦˇ ㄍㄜ"}


class A3Api(FakeApi):
    parses = A3_PARSES


def a3_readings(words):
    return fake_readings(words) | {w: (A3_READINGS[w].split(), False) for w in words if w in A3_READINGS}


def identity(pairs, prof, packs=None):
    return [w for w, _ in pairs]


class A3(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp()
        cls.addClassCleanup(shutil.rmtree, cls.tmp, True)
        w = lambda name, text: (open(os.path.join(cls.tmp, name), "w", encoding="utf-8").write(text), os.path.join(cls.tmp, name))[1]
        cls.groups, cls.manual, cls.none = w("g.tsv", GROUPS), w("m.tsv", "# m\n奇希莉卡\t無職轉生\t角色\n"), os.path.join(cls.tmp, "none.tsv")
        cls.v040 = w("v040.txt", "阿爾法王子\n")
        cls.sha = hashlib.sha256("阿爾法王子\n".encode()).hexdigest()

    def build(self, a3=True, v040=None, sha=None, kb=None, decode=identity, info=None):
        return build(A3Api(), self.groups, self.none, self.manual, decode=decode, readings=a3_readings, exclude_tsv=self.none, years=(), a3=a3,
                     v040_words=v040 or self.v040, v040_sha=sha or self.sha, keep_both_tsv=kb or self.none, info=info)

    def test_names_of_splits_interpunct_and_takes_the_whole_page_only_for_a_list(self):
        html = "<h2>魯迪的親人</h2><dl><dt>洛琪希·米格路迪亞（ロキシー）</dt><dt>洛琪希/米格 路迪亞（ロキシー）</dt></dl><h2>登場人物</h2><ul><li>艾蓮娜（エレナ）</li></ul>"
        got = [(n.name, n.full, n.outside) for n in B.names_of(html, whole_page=True)]
        self.assertEqual(got, [("洛琪希", "洛琪希·米格路迪亞", True), ("米格路迪亞", "洛琪希·米格路迪亞", True), ("艾蓮娜", None, False)])
        self.assertEqual([n.name for n in B.names_of(html)], ["洛琪希", "米格路迪亞", "艾蓮娜"][2:])           # 作品條目：段落外的不收
        self.assertEqual([n.name for n in B.names_of(html, whole_page=True, a3=False)], ["艾蓮娜"])             # A3 關掉：間隔號與整頁都不做
        self.assertEqual([n.name for n in B.names_of("<h2>登場人物</h2><ul><li>洛·米（ロ）</li></ul>")], [])      # 部分太短（單字）

    def test_whole_page_skips_back_matter_and_navigation_boxes(self):
        """整頁模式不收頁尾的參考、外部連結小節與導覽框；人物小標題下的照收。"""
        html = ("<h2>主要角色</h2><ul><li>艾蓮娜</li></ul><h2>其他</h2><ul><li>卡羅爾</li></ul>"
                "<h2>參考資料</h2><ul><li>網際網路電影資料庫</li></ul><h2>外部連結</h2><ul><li>集換式卡牌遊戲</li></ul>"
                "<h2>關聯項目</h2><div class=\"navbox\"><ul><li>神奇寶貝鑽石</li></ul></div>"       # 不是頁尾小標題：只靠導覽框過濾
                "<h2>印第安那黃蜂隊（應參考於克里夫蘭印地安人隊）</h2><dl><dt>史戴西</dt></dl>")                 # 內文小標題提到「參考」：照收
        self.assertEqual([n.name for n in B.names_of(html, whole_page=True)], ["艾蓮娜", "卡羅爾", "史戴西"])
        self.assertTrue(B.is_back("註釋與參考資料") and B.is_back("相關參見") and not B.is_back("印第安那黃蜂隊（應參考於克里夫蘭印地安人隊）"))

    def test_strict_ok_reads_the_original_after_the_whole_name(self):
        snip = "洛琪希·米格路迪亞（ロキシー・ミグルディア）"
        self.assertTrue(B.strict_ok("洛琪希", "dt", snip, set(), "洛琪希·米格路迪亞"))
        self.assertFalse(B.strict_ok("洛琪希", "dt", snip, set()))                              # 沒給全名：名字後面接的是 ·，不是括號
        self.assertFalse(B.strict_ok("洛琪希", "dt", "洛琪希·米格路迪亞（主角）", set(), "洛琪希·米格路迪亞"))

    def test_interpunct_parts_and_list_pages_are_collected_and_each_part_is_filtered(self):
        files, _, _, unread, ref, _ = self.build()
        words = {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}
        self.assertTrue({"洛琪希", "米格路迪亞", "吉爾卡特", "賽妮絲", "阿爾法王子"} <= words)       # 間隔號的兩個部分；列表條目非人物小標題下的名字
        for w in ("吉爾卡們", "洛爾克", "貝爾戈"):
            self.assertNotIn(w, words)                  # 被濾掉的部分；全名沒有原名括號；空白分隔
            self.assertNotIn(w, unread)
        self.assertIn("洛爾克", ref)                    # 參考名單含所有抽出來的人名（沒有原名的也在）
        self.assertNotIn("艾德溫", words)               # 作品條目的非人物小標題
        self.assertIn("洛琪希\tchar\t洛琪希·米格路迪亞@風之谷角色列表@6\t", files["acg-sources.tsv"])      # 出處記全名
        self.assertIn("賽妮絲\tchar\t風之谷角色列表@6\t", files["acg-sources.tsv"])

    def test_a3_off_is_the_old_extraction_and_leaves_out_the_new_manual_words(self):
        files, *_ = self.build(a3=False)
        words = {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}
        self.assertTrue(words.isdisjoint({"洛琪希", "米格路迪亞", "吉爾卡特", "賽妮絲", "阿爾法王子", "貝塔王子"}))
        manual = os.path.join(self.tmp, "m2.tsv")
        open(manual, "w", encoding="utf-8").write("獄門疆\t咒術迴戰\tx\n奇希莉卡\t無職轉生\t角色\n")
        for on in (True, False):
            files = build(A3Api(), self.groups, self.none, manual, decode=identity, readings=lambda w: a3_readings(w) | {"獄門疆": (["ㄩˋ", "ㄇㄣˊ", "ㄐㄧㄤ"], False)}, exclude_tsv=self.none,
                          years=(), a3=on, v040_words=self.v040, v040_sha=self.sha, keep_both_tsv=self.none)[0]
            self.assertEqual("獄門疆" in {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}, on)

    def test_title_end_blocks_only_new_words(self):
        files, _, _, unread, ref, _ = self.build()
        words = {l.split("\t")[1] for l in files["acg-add.tsv"].splitlines()}
        self.assertIn("阿爾法王子", words)                                  # v0.4.0 的詞：照留
        for w in ("貝塔王子", "米達利亞女王"):
            self.assertNotIn(w, words)                                     # 新詞：擋掉
            self.assertNotIn(w, unread)
            self.assertIn(w, ref)
        # 詞表固定取自提交的 v0.4.0 詞表（雜湊另外釘住，test_a_missing_or_changed_v040_word_list_stops_the_build），換一份就跟著換
        other = os.path.join(self.tmp, "v040b.txt")                            # 換一份詞表：擋或留跟著詞表走
        open(other, "w", encoding="utf-8").write("貝塔王子\n")
        words2 = {l.split("\t")[1] for l in self.build(v040=other, sha=hashlib.sha256("貝塔王子\n".encode()).hexdigest())[0]["acg-add.tsv"].splitlines()}
        self.assertIn("貝塔王子", words2)
        self.assertNotIn("阿爾法王子", words2)

    def test_a_missing_or_changed_v040_word_list_stops_the_build(self):
        with self.assertRaises(SystemExit):
            self.build(sha="0" * 64)
        with self.assertRaises(SystemExit):
            self.build(v040=os.path.join(self.tmp, "nonexistent.txt"))
        self.assertEqual(len(B.load_v040()), 30019)                          # 提交進版控的那份：雜湊相符

    def test_the_rule_model_hash_is_checked_and_the_build_decoder_uses_it(self):
        d = os.path.join(self.tmp, "rule")
        with self.assertRaises(SystemExit) as c:                            # 缺檔
            B.check_rule_lm(d)
        self.assertIn("gh release download model-v4", str(c.exception))
        os.makedirs(d)
        for n in B.RULE_LM_SHA:
            open(os.path.join(d, n), "w").write("wrong")
        with self.assertRaises(SystemExit):                                 # 雜湊不符
            B.check_rule_lm(d)
        with mock.patch.object(B, "top1", return_value=[]) as t:
            B.rule_decoder("/rule/bigram.sjlm")([("甲", ["ㄅ"])], "chat", "/p")
        self.assertEqual(t.call_args.kwargs["lm"], "/rule/bigram.sjlm")
        self.assertEqual(t.call_args.args[1:], ("chat", "/p"))
        import inspect
        self.assertEqual(inspect.signature(B.top1).parameters["lm"].default, B.LM)       # 預設照舊是出貨的 data/lm

    def test_shipped_words_rank_before_new_words_of_the_same_reading(self):
        n = {"新詞": 9, "舊詞": 1}
        reading = {"新詞": ["ㄅ", "ㄅ"], "舊詞": ["ㄅ", "ㄅ"]}
        self.assertEqual(B.ordered(["新詞", "舊詞"], n.get), ["新詞", "舊詞"])                              # 沒有 shipped：來源數多的在前
        self.assertEqual(B.ordered(["新詞", "舊詞"], n.get, shipped={"舊詞"}), ["舊詞", "新詞"])              # 已出貨的先於新詞，不論來源數
        rank = B.collision_rank([["ㄅ ㄅ", "新詞", "+舊詞", ""]])
        self.assertEqual(B.ordered(["舊詞", "新詞"], n.get, rank, reading, shipped={"舊詞"}), ["新詞", "舊詞"])   # 處置列的名次還是最優先

    def test_new_words_on_a_shipped_reading_get_a_lower_score_and_shipped_ranks_are_untouched(self):
        sc = {2: -7.0}
        reading = {"舊甲": ["ㄅ", "ㄅ"], "舊乙": ["ㄅ", "ㄅ"], "新詞": ["ㄅ", "ㄅ"], "別的": ["ㄆ", "ㄆ"]}
        score = lambda rows: {l.split("\t")[1]: float(l.split("\t")[2]) for l in rows}
        plain = score(B.pack_rows(["舊甲", "舊乙", "新詞", "別的"], reading, sc))
        with_shipped = score(B.pack_rows(["舊甲", "舊乙", "新詞", "別的"], reading, sc, shipped={"舊甲", "舊乙"}))
        self.assertEqual((with_shipped["舊甲"], with_shipped["舊乙"]), (plain["舊甲"], plain["舊乙"]))          # 已出貨的分數和沒有新詞時一樣
        self.assertAlmostEqual(plain["新詞"] - with_shipped["新詞"], B.NEW_BEHIND_SHIPPED)                    # 新詞在已出貨的讀音上另外減分
        self.assertEqual(with_shipped["別的"], plain["別的"])                                                 # 沒有已出貨的詞的讀音：不動
        named = score(B.pack_rows(["新詞", "舊甲", "舊乙", "別的"], reading, sc, shipped={"舊甲", "舊乙"}, first={"ㄅ ㄅ": "新詞"}))
        self.assertGreater(named["新詞"], max(named["舊甲"], named["舊乙"]))                                   # docs/spec/lexicon-and-packs.md §5.4, §5.6：處置列要它排第一的新詞不減分

    def test_a_new_word_that_resolves_to_a_shipped_word_is_fine_but_not_the_other_way(self):
        r, shipped = "ㄅ ㄅ", frozenset({"舊甲", "舊乙"})
        e = lambda w, n: {r: [(w, "a", "chat", "原本", n)]}
        none = lambda found: B.open_collisions(found, set(), {}, set(), shipped)
        self.assertEqual(none(e("新詞", "舊甲")), {})                      # 新詞的第一名是已出貨的詞：已出貨的選字沒變
        self.assertEqual(none(e("新詞", "新乙")), e("新詞", "新乙"))        # 新詞的第一名是另一個新詞：照樣列出
        self.assertEqual(none(e("舊甲", "新詞")), e("舊甲", "新詞"))        # 已出貨的詞被新詞搶走第一名：列出
        self.assertEqual(none(e("舊甲", "舊乙")), {})                      # 第一名是已出貨的詞：已出貨讀音的選字沒變（recheck --base 另外比新舊詞包）
        self.assertEqual(B.open_collisions(e("新詞", "新乙"), set(), {}, {(r, "新詞"), (r, "新乙")}, shipped), {})      # 全是新詞的讀音：keep-both
        self.assertEqual(B.open_collisions(e("新詞", "舊甲"), set(), {}, set(), frozenset()), e("新詞", "舊甲"))     # 沒有 shipped（A3 關掉）：不豁免
        kb = {(r, "新詞")}
        self.assertEqual(B.open_collisions(e("新詞", "拼出來的"), set(), {}, kb, shipped, {(r, "新詞")}), {})                   # 第一名是解碼器拼出來的字串（不是詞包詞）：keep-both 詞豁免
        self.assertEqual(B.open_collisions(e("新詞", "拼出來的"), set(), {}, set(), shipped, {(r, "新詞")}), e("新詞", "拼出來的"))   # 不是 keep-both 詞：列出
        self.assertEqual(B.open_collisions(e("新詞", "新乙"), set(), {}, kb, shipped, {(r, "新詞"), (r, "新乙")}), e("新詞", "新乙"))      # 第一名是別的詞包詞（第三個詞）：列出

    def test_in_a_build_the_shipped_word_keeps_first_place_over_a_new_word(self):
        shared = lambda words: a3_readings(words) | {w: (R_A3.split(), False) for w in words if w in ("阿庫雷特", "奇希莉卡")}
        v040 = os.path.join(self.tmp, "v040c.txt")
        open(v040, "w", encoding="utf-8").write("阿庫雷特\n")
        sha = hashlib.sha256("阿庫雷特\n".encode()).hexdigest()
        def run(decode):
            return build(A3Api(), self.groups, self.none, self.manual, decode=decode, readings=shared, exclude_tsv=self.none, years=(), v040_words=v040, v040_sha=sha, keep_both_tsv=self.none)
        files, _, col, *_ = run(lambda pairs, prof, packs=None: ["阿庫雷特" if packs and w == "奇希莉卡" else w for w, _ in pairs])
        score = {l.split("\t")[1]: float(l.split("\t")[2]) for l in files["acg-add.tsv"].splitlines() if l.startswith(R_A3.replace(" ", "-") + "\t")}
        self.assertGreater(score["阿庫雷特"], score["奇希莉卡"])           # 舊的分數高：新詞只是候選（來源數兩邊相同時字串順序本來是奇希莉卡在前）
        self.assertNotIn(R_A3, col)                                       # 新詞的第一名是已出貨的詞：不列
        col = run(lambda pairs, prof, packs=None: ["奇希莉卡" if packs and w == "阿庫雷特" else w for w, _ in pairs])[2]
        self.assertIn(R_A3, col)                                          # 已出貨的詞被新詞搶走：列出

    def kb(self, rows):
        path = os.path.join(self.tmp, "kb.tsv")
        open(path, "w", encoding="utf-8").write(rows)
        return path

    def test_keep_both_words_are_exempt_only_when_the_first_place_is_a_keep_both_word_too(self):
        take = lambda pairs, prof, packs=None: ["奇希莉卡" if packs and w == "阿庫雷特" else w for w, _ in pairs]
        steal = lambda pairs, prof, packs=None: ["艾倫葉卡" if packs and w == "阿庫雷特" else w for w, _ in pairs]       # 第三個詞包詞（同讀音）拿到第一名
        away = lambda pairs, prof, packs=None: ["拼出來的字串" if packs and w == "阿庫雷特" else w for w, _ in pairs]     # 第一名不是詞包詞
        manual = os.path.join(self.tmp, "m3.tsv")
        open(manual, "w", encoding="utf-8").write("奇希莉卡\t無職轉生\t角色\n艾倫葉卡\t某作品\t角色\n")
        three = lambda words: a3_readings(words) | {"艾倫葉卡": (R_A3.split(), False)}
        both = self.kb(f"{R_A3}\t阿庫雷特\n{R_A3}\t奇希莉卡\n")
        run = lambda decode, kb=None: build(A3Api(), self.groups, self.none, manual, decode=decode, readings=three, exclude_tsv=self.none, years=(), v040_words=self.v040, v040_sha=self.sha,
                                           keep_both_tsv=kb or self.none)[2]
        self.assertIn(R_A3, run(take))                       # 沒有 keep-both：照樣列出
        self.assertNotIn(R_A3, run(take, both))              # 兩個都是 keep-both 詞：豁免（也不做 first_named 檢查）
        self.assertIn(R_A3, run(steal, both))                # 第三個詞（不是 keep-both 詞）拿到第一名：列為未處置
        self.assertNotIn(R_A3, run(away, both))              # 第一名不是這個讀音的詞包詞（解碼器拼的）：keep-both 詞豁免

    def test_every_keep_both_word_must_be_in_the_built_pack(self):
        with self.assertRaises(SystemExit):
            self.build(kb=self.kb(f"{R_A3}\t阿庫雷特\n{R_A3}\t某某某某\n"))          # 詞不在輸出的 acg-add.tsv
        exclude = os.path.join(self.tmp, "ex.tsv")
        open(exclude, "w", encoding="utf-8").write("阿庫雷特\t測試\n")                 # 從輸出拿掉其中一個詞
        with self.assertRaises(SystemExit):
            build(A3Api(), self.groups, self.none, self.manual, decode=identity, readings=a3_readings, exclude_tsv=exclude, years=(), v040_words=self.v040, v040_sha=self.sha,
                  keep_both_tsv=self.kb(f"{R_A3}\t阿庫雷特\n"))
        with self.assertRaises(SystemExit):
            B.read_keep_both(self.kb("ㄚ\t阿庫雷特\n"))                              # 音節數和字數對不上

    def test_the_committed_lists(self):
        pack = {}
        for l in open(os.path.join(B.PACKS, "acg-add.tsv"), encoding="utf-8"):
            k, w, *_ = l.split("\t")
            pack.setdefault(w, set()).add(k.replace("-", " "))
        kept = B.read_tsv(os.path.join(B.PACKS, "acg-kept-c.tsv"))
        self.assertEqual(len(kept), 175)                                      # docs/spec/lexicon-and-packs.md §5.6 的 178 個，加 A4 的「多莉」，減 A4 讀音改了之後不再同音的 4 個
        self.assertTrue(all(w in pack and r in pack[w] for r, w, _ in kept))
        both = B.read_keep_both(os.path.join(B.PACKS, "acg-keep-both.tsv"))
        self.assertEqual((len(both), len({r for r, _ in both})), (229, 127))       # docs/spec/lexicon-and-packs.md §5.6 的 49 個詞、28 組讀音，加 A3 修正輪的 120 個詞、69 組讀音（全是新詞的讀音，與 3 組新舊詞包第一名相同的），加 docs/spec/lexicon-and-packs.md §5.6 的 66 個詞、32 組讀音；加 A4 的 22 列、10 組讀音（其中 ㄞˋ ㄌㄧˋ ㄎㄚˇ 原本就有，只多艾麗卡）與 ㄞˋ ㄌㄧˋ ㄕㄚ 的 2 個詞（「麗」改讀 ㄌㄧˋ 後通語 SJ-LM-6-9.1M 詞表裡的寫法靠語料排前，先不處理）；pack-oov 把 A4 那 10 組讀音的 22 列移回 acg-collisions.tsv 的研究順序（ㄞˋ ㄌㄧˋ ㄎㄚˇ 原本那三列也拿掉，改由處置列決定）
        self.assertTrue({(r, w) for r, w in both if w in ("坂木", "阪木", "加米", "嘉米", "愛莉卡", "艾莉卡", "艾利卡")} and len(both) >= 49)
        self.assertTrue(all(r in pack.get(w, ()) for r, w in both), sorted((r, w) for r, w in both if r not in pack.get(w, ())))
        dropped = B.model_v6_dropped()
        self.assertEqual(len(dropped), 106)                                   # docs/spec/lexicon-and-packs.md §5.6：A2 規則排除的類型 (c)，105 個加第二輪的 1 個
        removed = B.approved_removed()
        self.assertEqual(len(removed), 19)                                    # docs/spec/lexicon-and-packs.md §5.4, §5.6：來源消失的 15 個、瀬能葵、本条二亞、塞德利克、奧菲莉婭
        self.assertTrue(set(B.load_v040()) - dropped - removed <= set(pack))   # v0.4.0 的詞一個都不能少，A2 規則排除的與 A4 核准拿掉的除外
        self.assertFalse((dropped | removed) & set(pack))
        self.assertIn("ㄩˋ ㄇㄣˊ ㄐㄧㄤ", pack["獄門疆"])                          # docs/spec/lexicon-and-packs.md §5.2
        self.assertEqual(pack["虎杖悠仁"], {"ㄏㄨˇ ㄓㄤˋ ㄧㄡ ㄖㄣˊ"})          # 讀音覆寫「虎 ㄏㄨˇ」之後工具也選三聲，手動詞留著的 ㄏㄨ 那一列就沒了
        self.assertNotIn("艾文斯", pack)                                           # docs/spec/lexicon-and-packs.md §5.4：新詞若在 model-v5 擠下詞庫的詞就不收（kb 例外只給已出貨的詞）


if __name__ == "__main__":
    unittest.main()
