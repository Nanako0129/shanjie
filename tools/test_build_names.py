"""Tests for tools/build_names.py (docs/spec/lexicon-and-packs.md §3.2, §3.7). Run: python3 -m unittest tools.test_build_names   (from the repo root).
No network. Fixtures: tools/testdata/names/ holds items and rows cropped verbatim from the real NSI files and MOE name lists (public data, see
LICENSES/data.md); every Wikipedia/Wikidata response below is SYNTHETIC, hand-made in the real API shape (formatversion=2), not fetched.
The simplified-character sets are patched to tiny stand-ins so the tests do not need the OpenCC files (CI has none). The build runs against
a fake API, a fake reading tool and a fake decoder; one test runs the real evaluation CLI (built on demand with cargo, needs data/lm)."""
import contextlib
import hashlib
import io
import json
import math
import os
import subprocess
import sys
import tempfile
import unittest
import urllib.request
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import build_names as B  # noqa: E402

DATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "testdata", "names")
COMMIT = "0123456789abcdef0123456789abcdef01234567"


def put(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def get(path):
    with open(path, "rb") as f:
        return f.read()


def fixture(name):
    with open(os.path.join(DATA, name), "rb") as f:
        return f.read()


@contextlib.contextmanager
def tiny_simplified():
    """is_simplified's tables reduced to 库 统 捞 汉 (simplified) and 庫 統 撈 漢 (traditional); 台 is a marker with no traditional partner, like the real table."""
    with mock.patch.object(B.bc, "MARKERS", set("库统捞汉台")), mock.patch.object(B.bc, "TRAD_ONLY", set("庫統撈漢")), \
            mock.patch.object(B.bc, "TRAD_SIMP_ONLY", set("库统捞汉")):
        yield


class Rules(unittest.TestCase):
    def test_location_set(self):
        self.assertTrue(B.is_taiwan({"include": ["tw"]}))
        self.assertTrue(B.is_taiwan({"include": ["cn", "tw"], "exclude": ["hk", "mo"]}))
        self.assertFalse(B.is_taiwan({"include": ["001"]}), "001 is the whole world, not Taiwan")
        self.assertFalse(B.is_taiwan({"include": ["001"], "exclude": ["cn", "tw"]}))
        self.assertFalse(B.is_taiwan({"include": ["tw"], "exclude": ["tw"]}))
        self.assertFalse(B.is_taiwan({}))

    def test_nsi_brands_of_the_real_cafe_sample(self):
        with tiny_simplified():
            got = B.nsi_brands(json.loads(fixture("nsi-cafe.json"))["items"])
        # 50嵐 and 85度C have a digit in every name: the name is None (a name with a digit or letter is dropped whole), the brand is still a Taiwan brand.
        # Chatime, Starbucks and Quickly are not Taiwan brands (001 with tw excluded).
        self.assertEqual([(n, q) for n, q, _ in got], [(None, "Q106926258"), (None, "Q4644852"), ("快樂檸檬", "Q109968422"), ("貢茶", "Q5581670"), ("星乃珈琲店", "Q88396880")])

    def test_nsi_name_order_and_filters(self):
        with tiny_simplified():
            tags = {"name": "乙乙", "brand": "甲甲", "brand:zh": "丙丙", "brand:zh-Hant": "丁丁", "name:zh": "戊戊", "name:zh-TW": "己己", "name:zh-Hant": "庚庚"}
            for k in B.NAME_KEYS:        # the spec's order: each key is taken only when every key before it is gone
                self.assertEqual(B.nsi_name(tags), tags[k], k)
                del tags[k]
            self.assertEqual(B.NAME_KEYS, ["name:zh-Hant", "name:zh-TW", "name:zh", "brand:zh-Hant", "brand:zh", "name", "brand"])
            self.assertIsNone(B.nsi_name(tags))
            self.assertEqual(B.nsi_name({"brand:zh": "麥味登", "name": "Mai Wei Deng"}), "麥味登", "Taiwan brands often have only name:zh or brand:zh")
            self.assertEqual(B.nsi_name({"name:zh": "海底捞火锅", "brand:zh": "海底撈火鍋"}), "海底撈火鍋", "a value with simplified-only characters is skipped, the next one is taken")
            self.assertIsNone(B.nsi_name({"name:zh": "海底捞火锅", "name": "Haidilao Hot Pot"}))
            self.assertIsNone(B.nsi_name({"name": "らーめん山頭火"}), "a Japanese name is not all Han")
            self.assertIsNone(B.nsi_name({"name:zh": "CoCo壹番屋", "name": "CoCo壱番屋"}), "a Latin letter anywhere: not taken, nothing is cut out of it")
            self.assertEqual(B.nsi_name({"name:zh": "食其家", "name": "すき家"}), "食其家", "the Japanese name is never used when a Chinese one exists")

    def test_taiwan_names_with_the_marker_character_are_not_simplified(self):
        with tiny_simplified():
            self.assertFalse(B.simplified("台糖"), "is_simplified alone says True for 台糖, 台塑, 台北")
            self.assertTrue(B.bc.is_simplified("台糖"))
            self.assertTrue(B.simplified("库邦"))

    def test_moe_takes_only_numeric_rows_of_the_latest_year(self):
        year, names = B.moe_names(fixture("moe-u1_new.csv"))
        self.assertEqual((year, names), (115, ["國立政治大學", "國立清華大學", "國立臺灣大學", "淡江大學", "朝陽科技大學"]))
        year, names = B.moe_names(fixture("moe-high.csv"))
        self.assertEqual((year, names), (115, ["國立華僑高級中等學校", "私立淡江高中", "國立鳳新高中", "國立高科實驗高中"]), "the stray line 高中部尚未招生 has no numeric 學年度")
        self.assertEqual(B.moe_names("學年度,學校名稱\n9,甲甲\n10,乙乙\n高中部尚未招生\n".encode())[1], ["乙乙"], "10 > 9 numerically, not as text")
        with self.assertRaises(SystemExit):
            B.moe_names("學年度,學校名稱\n高中部尚未招生\n".encode())
        with self.assertRaises(SystemExit):
            B.moe_names("a,b\n1,2\n".encode())

    def test_company_suffix(self):
        self.assertEqual(B.strip_company("統一超商股份有限公司"), "統一超商")
        self.assertEqual(B.strip_company("蝦皮有限公司"), "蝦皮")
        self.assertEqual(B.strip_company("遠東集團"), "遠東")
        self.assertEqual(B.strip_company("好公司"), "好公司", "nothing meaningful would be left")

    def test_abbreviation(self):
        self.assertTrue(B.is_abbreviation("政大", "國立政治大學"))
        self.assertTrue(B.is_abbreviation("台大", "國立臺灣大學"), "台 and 臺 are the same character here")
        self.assertTrue(B.is_abbreviation("北一女", "臺北市立第一女子高級中學"))
        self.assertFalse(B.is_abbreviation("國立政治大學", "國立政治大學"))
        self.assertFalse(B.is_abbreviation("清大", "國立政治大學"))
        self.assertFalse(B.is_abbreviation("NCCU", "國立政治大學"))

    def test_scores_of_every_length(self):
        sc = B.bap.scores(B.bap.base_lexicon())
        self.assertEqual(sorted(sc), list(range(2, 11)))


class Fetching(unittest.TestCase):
    def api(self, **kw):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        return B.NamesApi(d, kw.pop("offline", False), kw.pop("commit", COMMIT))

    def test_allow_list(self):
        ok = ["https://zh.wikipedia.org/w/api.php?action=query", "https://www.wikidata.org/w/api.php?x=1",
              f"https://raw.githubusercontent.com/osmlab/name-suggestion-index/{COMMIT}/data/brands/amenity/cafe.json",
              "https://stats.moe.gov.tw/files/opendata/u1_new.csv", "https://data.gov.tw/x/y.csv"]
        for u in ok:
            self.assertTrue(B.allowed(u, COMMIT), u)
        bad = ["http://zh.wikipedia.org/w/api.php", "https://en.wikipedia.org/w/api.php", "https://zh.wikipedia.org/wiki/酷澎", "https://query.wikidata.org/sparql?query=x",
               f"https://raw.githubusercontent.com/osmlab/name-suggestion-index/{'f' * 40}/data/brands/amenity/cafe.json",
               "https://raw.githubusercontent.com/osmlab/name-suggestion-index/main/data/brands/amenity/cafe.json",
               f"https://raw.githubusercontent.com/someone/else/{COMMIT}/data/brands/a.json", "https://stats.moe.gov.tw/files/x.zip", "https://evil.example/w/api.php",
               "https://zh.wikipedia.org@evil.example/w/api.php", "https://zh.wikipedia.org:8443/w/api.php"]
        for u in bad:
            self.assertFalse(B.allowed(u, COMMIT), u)
        self.assertFalse(B.allowed(ok[2], ""), "no pinned commit: raw.githubusercontent.com is refused")

    def test_open_data_hosts_allow_list_positive_and_negative(self):
        self.assertEqual(len(B.OPEN_DATA_HOSTS), 23)
        self.assertEqual(len(B.OPEN_DATA_SPECS), 47)
        for host in B.OPEN_DATA_HOSTS:
            self.assertTrue(B.allowed(f"https://{host}/dataset/file.json", COMMIT), host)
            self.assertFalse(B.allowed(f"http://{host}/dataset/file.json", COMMIT), host)
            self.assertFalse(B.allowed(f"https://{host}:8443/dataset/file.json", COMMIT), host)
            self.assertFalse(B.allowed(f"https://user@{host}/dataset/file.json", COMMIT), host)
        for spec in B.OPEN_DATA_SPECS:
            self.assertTrue(B.allowed(spec.url, COMMIT), spec.dataset_id)
        self.assertFalse(B.allowed("https://stats.moe.gov.tw/files/x.zip", COMMIT))
        self.assertFalse(B.allowed("https://data.gov.tw/files/x.zip", COMMIT))
        h = B._Redirect(COMMIT)
        req = h.redirect_request(urllib.request.Request("https://data.taipei/a"), None, 302, "Found", {}, "https://info.nhi.gov.tw/api/x")
        self.assertEqual(req.full_url, "https://info.nhi.gov.tw/api/x")
        with self.assertRaises(SystemExit):
            h.redirect_request(urllib.request.Request("https://data.taipei/a"), None, 302, "Found", {}, "https://stats.moe.gov.tw/files/x.zip")

    def test_urls_outside_the_allow_list_are_refused_before_any_request(self):
        api = self.api()
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("network")):
            with self.assertRaises(SystemExit):
                api.json_url("https://query.wikidata.org/sparql?query=x")
            with self.assertRaises(SystemExit):
                api.text("https://example.com/a.csv")
            with self.assertRaises(SystemExit):
                api.json_url("https://raw.githubusercontent.com/osmlab/name-suggestion-index/main/data/brands/amenity/cafe.json")

    def test_a_redirect_leaving_the_allow_list_is_refused(self):
        h = B._Redirect(COMMIT)
        with self.assertRaises(SystemExit):
            h.redirect_request(urllib.request.Request("https://stats.moe.gov.tw/files/a.csv"), None, 302, "Found", {}, "https://evil.example/a.csv")
        req = h.redirect_request(urllib.request.Request("https://data.gov.tw/a.csv"), None, 302, "Found", {}, "https://stats.moe.gov.tw/a.csv")
        self.assertEqual(req.full_url, "https://stats.moe.gov.tw/a.csv")

    def test_request_cap_stops_the_run_and_cache_hits_do_not_count(self):
        api = self.api()

        class R:
            def __init__(s, body):
                s.body = body

            def read(s):
                return s.body
        with mock.patch.object(B, "MAX_REQUESTS", 2), mock.patch.object(B.bap.time, "sleep"), \
                mock.patch.object(urllib.request, "urlopen", side_effect=lambda *a, **k: R(b'{"query": {}}')) as op:
            api.wiki(action="query", titles="a")
            api.wiki(action="query", titles="b")
            api.wiki(action="query", titles="a")             # cached: does not count, does not reach the network
            self.assertEqual(op.call_count, 2)
            with self.assertRaises(SystemExit) as cm:
                api.wiki(action="query", titles="c")
            self.assertIn("stop", str(cm.exception))
            self.assertEqual(op.call_count, 2)

    def test_cache_size_cap_stops_the_run(self):
        api = self.api()
        api.size = B.MAX_CACHE + 1
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("network")):
            with self.assertRaises(SystemExit):
                api.wiki(action="query", titles="a")

    def test_offline_without_a_cache_stops(self):
        api = self.api(offline=True)
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("network")):
            for call in (lambda: api.wiki(action="query", titles="a"), lambda: api.wikidata(action="wbgetentities", ids="Q1"),
                         lambda: api.text("https://stats.moe.gov.tw/files/opendata/u1_new.csv"),
                         lambda: api.json_url(f"https://raw.githubusercontent.com/osmlab/name-suggestion-index/{COMMIT}/data/brands/amenity/cafe.json")):
                with self.assertRaises(SystemExit) as cm:
                    call()
                self.assertIn("--offline", str(cm.exception))

    def test_text_is_cached_and_read_back_offline(self):
        api = self.api()
        url = "https://stats.moe.gov.tw/files/opendata/u1_new.csv"

        class R:
            def read(s):
                return fixture("moe-u1_new.csv")
        with mock.patch.object(B.time, "sleep"), mock.patch.object(urllib.request, "urlopen", return_value=R()) as op:
            self.assertEqual(api.text(url), fixture("moe-u1_new.csv"))
            self.assertEqual(api.text(url), fixture("moe-u1_new.csv"))
            self.assertEqual(op.call_count, 1)
        offline = B.NamesApi(api.cache, True, COMMIT)
        self.assertEqual(offline.text(url), fixture("moe-u1_new.csv"))


# ---------------------------------------------------------------- the build against a fake API (SYNTHETIC wiki and Wikidata responses)

PARSE = {   # page → (actual title, displaytitle as the zh-tw variant shows it, revid); SYNTHETIC
    "五十嵐": ("五十嵐", "五十嵐", 101), "貢茶": ("貢茶", "<span class=\"mw-page-title-main\">貢茶</span>", 102), "85度C": ("85度C", "85度C", 103),
    "统一超商股份有限公司": ("统一超商股份有限公司", "統一超商股份有限公司", 201), "麥味登 (公司)": ("麥味登 (公司)", "麥味登 (公司)", 202),
    "库邦": ("库邦", "酷澎", 203), "國立政治大學": ("國立政治大學", "國立政治大學", 301),
    "政大": ("政大", "政大", 401), "政治大學": ("政治大學", "政治大學", 402), "台大": ("台大", "臺大", 403),
}
SITELINKS = {"Q106926258": ("五十嵐", 9001), "Q5581670": ("貢茶", 9002), "Q4644852": ("85度C", 9003)}     # SYNTHETIC wbgetentities answers; others have no zhwiki article
CATEGORY = {   # category → (pages, subcategories); a category absent here does not exist
    "Category:台灣手搖茶飲品牌": (["统一超商股份有限公司", "Coupang", "库邦"], ["Category:台灣餐飲子類"]),
    "Category:台灣餐飲子類": (["麥味登 (公司)"], []),
}
REDIRECTS = {"國立政治大學": ["政大", "政治大學", "NCCU", "國立政治大學校長"], "國立臺灣大學": ["台大"]}


NOTE_TA = {"库邦"}


class FakeApi:
    """The parts of NamesApi that build() calls, answering from the fixtures above."""

    def __init__(self):
        self.calls = []

    def json_url(self, url):
        name = url.rsplit("/", 1)[1]
        return json.loads(fixture("nsi-" + name))

    def text(self, url):
        return fixture({"u1": "moe-u1_new.csv", "high": "moe-high.csv"}[url])

    def wikidata(self, **p):
        self.calls.append(("wikidata", p["ids"]))
        return {"entities": {q: ({"type": "item", "id": q, "lastrevid": SITELINKS[q][1], "sitelinks": {"zhwiki": {"site": "zhwiki", "title": SITELINKS[q][0], "badges": []}}} if q in SITELINKS
                                 else {"type": "item", "id": q, "lastrevid": 1, "sitelinks": {}}) for q in p["ids"].split("|")}}

    def wiki(self, **p):
        a = p["action"]
        if a == "parse":
            self.calls.append(("parse", p["page"]))
            assert p["variant"] == "zh-tw", "every Wikipedia title is read as its zh-tw display title"
            assert ("redirects" in p) == (p["page"] not in ("政大", "政治大學", "台大", "高醫")), "an abbreviation page is parsed itself, not followed to the target"
            if p["page"] not in PARSE:
                raise RuntimeError({"code": "missingtitle"})
            t, d, r = PARSE[p["page"]]
            return {"parse": {"title": t, "pageid": r, "revid": r, "displaytitle": d}}
        if p.get("list") == "categorymembers":
            pages, subs = CATEGORY[p["cmtitle"]]
            ms = [{"pageid": 1, "ns": 0, "title": t} for t in pages] if p["cmtype"] == "page" else [{"pageid": 2, "ns": 14, "title": t} for t in subs]
            if p["cmtype"] == "page" and len(ms) > 1 and "cmcontinue" not in p:       # the continue protocol: first answer is truncated
                return {"continue": {"cmcontinue": "page|x", "continue": "-||"}, "query": {"categorymembers": ms[:1]}}
            return {"query": {"categorymembers": ms[1:] if "cmcontinue" in p else ms}}
        if "inprop" in p:
            self.calls.append(("query_titles", p["titles"], "redirects" in p))
            pages = []
            for title in p["titles"].split("|"):
                if title not in PARSE:
                    pages.append({"title": title, "missing": True})
                else:
                    t, d, r = PARSE[title]
                    pg = {"title": t, "pageid": r, "revisions": [{"revid": r}], "varianttitles": {"zh-tw": t if title in NOTE_TA else d}}
                    if "redirects" in p and title in NOTE_TA:
                        pg["templates"] = [{"ns": 10, "title": "Template:NoteTA"}]
                    pages.append(pg)
            return {"query": {"pages": pages}}
        if p.get("prop") == "info":
            return {"query": {"pages": [{"title": t, "pageid": 5} if t in CATEGORY else {"title": t, "missing": True} for t in p["titles"].split("|")]}}
        if p.get("prop") == "redirects":
            return {"query": {"pages": [dict({"title": t}, **({"redirects": [{"pageid": 9, "ns": 0, "title": r} for r in REDIRECTS[t]]} if t in REDIRECTS else {})) for t in p["titles"].split("|")]}}
        if "converttitles" in p:
            return {"query": {"pages": [{"title": t} for t in p["titles"].split("|")]}}       # every school has an article of the same title
        raise AssertionError(p)


def fake_readings(special=None):
    """Words → (syllables, CHECK); every character gets its own syllable so no two words collide unless `special` says so."""
    special = special or {}

    def read(words):
        return {w: (special.get(w) or [f"s{ord(c)}" for c in w], False) for w in words}
    return read


def identity_decode(winners=None):
    """Without the names layer every pair decodes to itself; with it (a packs directory) a reading in `winners` decodes to the given word."""
    winners = winners or {}

    def dec(pairs, profile, packs_dir=None):
        return [winners.get(" ".join(s), w) if packs_dir else w for w, s in pairs]
    return dec


class Build(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, self.tmp, True)
        self.manual = self.write("manual.tsv", "# comment\n酷澎\t使用者回報\tㄎㄨˋ ㄆㄥˊ\n")

    def write(self, name, text):
        p = os.path.join(self.tmp, name)
        with open(p, "w", encoding="utf-8") as f:
            f.write(text)
        return p

    def build(self, have=(), readings_tsv="", collisions="", readings=None, decode=None, manual=None, api=None, decode_acg=None, acg_add=None, **kw):
        inputs = [manual or self.manual, self.write("readings.tsv", readings_tsv), self.write("collisions.tsv", collisions)]
        before = [get(p) for p in inputs]
        kw.setdefault("creators_tsv", None)
        kw.setdefault("stores_tsv", None)
        kw.setdefault("schools_tsv", None)
        kw.setdefault("kept_c_tsv", None)
        files, manifest, col, unread, ldrop, check = B.build(
            api or FakeApi(), COMMIT, manual_tsv=inputs[0], readings_tsv=inputs[1], collisions_tsv=inputs[2],
            have=have if isinstance(have, set) else set(have), decode=decode or identity_decode(), decode_acg=decode_acg or decode or identity_decode(), acg_add=acg_add or self.write("no-acg-add.tsv", ""), readings=readings or fake_readings(), nsi_categories=[("amenity", "cafe"), ("amenity", "restaurant"), ("amenity", "fast_food")],
            wiki_categories=["Category:台灣手搖茶飲品牌", "Category:不存在的分類"], moe_files={"u1_new.csv": "u1", "high.csv": "high"}, **kw)
        self.assertEqual([get(p) for p in inputs], before, "the build only reads names-manual.tsv, names-readings.tsv and names-collisions.tsv")
        self.files, self.manifest, self.col, self.unread, self.ldrop, self.check = files, manifest, col, unread, ldrop, check
        self.words = [l.split("\t")[1] for l in files["names-add.tsv"].splitlines()]
        return files

    def sources_of(self, word):
        return {l.split("\t")[1]: l.split("\t")[2] for l in self.files["names-sources.tsv"].splitlines()[1:] if l.split("\t")[0] == word}

    def test_every_source_lands_with_its_filters(self):
        with tiny_simplified():
            self.build()
        w = set(self.words)
        self.assertLessEqual({"快樂檸檬", "貢茶", "星乃珈琲店", "食其家", "麥當勞"}, w, "NSI names (name:zh and the zh-Hant order)")
        self.assertNotIn("50嵐", w, "a digit anywhere drops the whole name")
        self.assertIn("五十嵐", w, "the Chinese Wikipedia title of a brand with a QID is taken as well as the NSI name")
        self.assertEqual(set(self.sources_of("貢茶")), {"nsi", "nsi-wikipedia"}, "same string from two routes: one row, both sources")
        self.assertIn("wikidata:Q5581670@9002", self.sources_of("貢茶")["nsi-wikipedia"])
        self.assertIn("zhwiki:貢茶@102", self.sources_of("貢茶")["nsi-wikipedia"])
        self.assertEqual({"統一超商", "麥味登", "酷澎"} - w, set(), "category members: zh-tw display title, company suffix and disambiguation stripped")
        self.assertEqual(set(self.sources_of("酷澎")), {"category", "manual"}, "库邦 shows as 酷澎 in zh-tw")
        self.assertNotIn("统一超商股份有限公司", w)
        self.assertLessEqual({"國立政治大學", "淡江大學", "朝陽科技大學", "國立華僑高級中等學校", "國立高科實驗高中"}, w, "school names, latest year only")
        self.assertLessEqual({"政大", "政治大學", "臺大"}, w, "abbreviations are the redirects of the school article; 台大 is shown as 臺大")
        self.assertEqual(self.sources_of("臺大")["school-abbr"], "zhwiki:台大->國立臺灣大學@403")
        self.assertTrue({"NCCU", "國立政治大學校長", "Coupang", "85度C", "Mister Donut"}.isdisjoint(w), "Latin letters drop the whole name; longer or non-subsequence redirects are not abbreviations")
        self.assertTrue({"Chatime", "Starbucks", "Quickly", "海底撈火鍋"}.isdisjoint(w), "001 and exclude-tw brands are not Taiwan brands")
        self.assertEqual(self.manifest["categories"]["Category:不存在的分類"], {"exists": False})
        self.assertEqual(self.manifest["categories"]["Category:台灣手搖茶飲品牌"], {"exists": True, "pages": 4, "subcategories": 1}, "the truncated first answer is continued")
        self.assertEqual(self.manifest["moe"]["u1_new.csv"]["year"], 115)
        self.assertEqual(self.manifest["moe"]["u1_new.csv"]["sha256"], hashlib.sha256(fixture("moe-u1_new.csv")).hexdigest())
        self.assertEqual(self.manifest["nsi_taiwan_brands"]["amenity/cafe"], 5)
        self.assertEqual(self.manifest["dropped"]["title_not_han"], 1)

    def test_list_articles_in_categories_are_not_names(self):
        """2026-10-11 抽樣：分類成員裡的「…列表」條目（臺灣鐵道公司組織列表）不是名字，不收。"""
        pages, subs = CATEGORY["Category:台灣手搖茶飲品牌"]
        PARSE["台灣機車公司列表"] = ("台灣機車公司列表", "台灣機車公司列表", 77)
        CATEGORY["Category:台灣手搖茶飲品牌"] = (pages + ["台灣機車公司列表"], subs)
        try:
            with tiny_simplified():
                self.build()
        finally:
            CATEGORY["Category:台灣手搖茶飲品牌"] = (pages, subs)
            del PARSE["台灣機車公司列表"]
        self.assertNotIn("台灣機車公司列表", self.words)
        self.assertNotIn("台灣機車公司", self.words, "the company suffix is not stripped off a list title")
        self.assertEqual(self.manifest["dropped"]["list_article"], 1)

    def test_company_suffix_is_only_removed_for_category_sources(self):
        items = json.loads(fixture("nsi-cafe.json"))
        items["items"][0]["tags"].update({"name:zh": "五十嵐有限公司", "brand:wikidata": ""})
        api = FakeApi()
        api.json_url = lambda url: items if url.endswith("/cafe.json") else json.loads(fixture("nsi-" + url.rsplit("/", 1)[1]))
        with tiny_simplified():
            self.build(api=api)
        self.assertIn("五十嵐有限公司", self.words)
        self.assertIn("統一超商", self.words)

    def test_words_in_any_of_the_four_files_under_any_reading_are_not_taken(self):
        with tiny_simplified():
            self.build(have={"快樂檸檬", "政大", "麥味登"})
        self.assertTrue({"快樂檸檬", "政大", "麥味登"}.isdisjoint(self.words))
        self.assertIn("貢茶", self.words)
        self.assertEqual(self.manifest["dropped"]["in_lexicon"], 3)

    def test_known_words_reads_all_four_files_whatever_the_reading(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        put(os.path.join(d, "mcbpmf-data.txt"), "ㄅㄚ 八 -1.0\nㄅㄚ 巴 -2.0\nㄅㄚˊ 拔 -2.0\n")      # 巴 is not the first word of its reading
        put(os.path.join(d, "overlay-add.tsv"), "ㄇㄚˋ\t罵\t-5.0\twikt\n")
        put(os.path.join(d, "sandhi-add.tsv"), "ㄅㄨˋ-ㄏㄠˇ\t不好\t-4.0\tsandhi\n")
        acg = os.path.join(d, "acg-add.tsv")
        put(acg, "ㄐㄧㄠˋ-ㄏㄨˊ\t叫胡\t-6.0\tacg\n")
        mem = os.path.join(d, "meme-add.tsv")     # not there: the real data/packs/meme-add.tsv is not this test's input
        self.assertEqual(B.known_words(d, acg, mem), {"八", "巴", "拔", "罵", "不好", "叫胡"})
        # a name equal to any of them is dropped by the build and caught by the end-of-build check
        with self.assertRaises(SystemExit):
            B.check_disjoint(["叫胡", "酷澎"], B.known_words(d, acg, mem))
        B.check_disjoint(["酷澎"], B.known_words(d, acg, mem))

    def test_end_of_build_check_stops_when_the_dedupe_is_missing(self):
        # mutation: the dedupe is removed (the set claims to hold nothing when asked by `in` / `&`, but iterates honestly, which is what
        # the end-of-build check reads); the build must then abort instead of writing a word that is already in the lexicon
        class Blind(set):
            __contains__ = lambda self, w: False
            __and__ = lambda self, o: set()
        with tiny_simplified():
            self.build(have={"貢茶"})
            self.assertNotIn("貢茶", self.words)
            with self.assertRaises(SystemExit):
                self.build(have=Blind({"貢茶"}))
        with self.assertRaises(SystemExit):
            B.check_disjoint(["貢茶", "麥味登"], {"貢茶"})

    def test_committed_names_add_shares_no_word_with_the_four_files(self):
        B.check_committed()          # the files in the repo

    def test_committed_names_add_scores_are_finite_and_syllables_match_characters(self):
        """A NaN or inf score, or a reading whose syllable count differs from the character count, would load into the lexicon."""
        rows = [l.rstrip("\n").split("\t") for l in open(os.path.join(B.LEX, "names-add.tsv"), encoding="utf-8")]
        self.assertGreater(len(rows), 1000)
        self.assertEqual({len(r) for r in rows}, {4})
        bad_score = [r for r in rows if not math.isfinite(float(r[2]))]
        bad_len = [r for r in rows if len(r[0].split("-")) != len(r[1])]
        self.assertEqual((bad_score, bad_len), ([], []))

    def test_committed_check_fails_when_acg_add_gains_a_names_word(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        for f in ("mcbpmf-data.txt", "overlay-add.tsv", "sandhi-add.tsv"):
            put(os.path.join(d, f), "ㄅㄚ 八 -1.0\n" if f.startswith("mcbpmf") else "")
        put(os.path.join(d, "names-add.tsv"), "ㄎㄨˋ-ㄆㄥˊ\t酷澎\t-7.2\tnames\n")
        acg = os.path.join(d, "acg-add.tsv")
        put(acg, "")
        B.check_committed(d, acg)
        put(acg, "ㄎㄨˋ-ㄆㄥˊ\t酷澎\t-7.0\tacg\n")
        with self.assertRaises(SystemExit):
            B.check_committed(d, acg)

    def test_score_of_a_six_character_name_is_the_length_six_percentile_plus_two(self):
        with tiny_simplified():
            self.build()
        sc = B.bap.scores(B.bap.base_lexicon())
        rows = [l.split("\t") for l in self.files["names-add.tsv"].splitlines()]
        six = [r for r in rows if len(r[1]) == 6 and "ㄧ" not in r[0] and "ㄅㄨ" not in r[0]]
        self.assertTrue(six)
        for r in six:
            self.assertAlmostEqual(float(r[2]), sc[6] + 2, places=7, msg=r)    # docs/spec/lexicon-and-packs.md §3.3: scores()[n] + NAMES_BONUS (2)
        self.assertEqual({r[3] for r in rows}, {"names"})

    def test_names_readings_replace_the_tool_reading_and_must_have_one_syllable_per_character(self):
        wrong = ["ㄓㄠ", "ㄧㄤˊ", "ㄎㄜ", "ㄐㄧˋ", "ㄉㄚˋ", "ㄒㄩㄝˊ"]       # what tools/readings.py really returns for 朝陽科技大學 (2026-10-10)
        right = "ㄔㄠˊ ㄧㄤˊ ㄎㄜ ㄐㄧˋ ㄉㄚˋ ㄒㄩㄝˊ"
        with tiny_simplified():
            self.build(readings=fake_readings({"朝陽科技大學": wrong}))
            self.assertIn("ㄓㄠ-ㄧㄤˊ-ㄎㄜ-ㄐㄧˋ-ㄉㄚˋ-ㄒㄩㄝˊ\t朝陽科技大學\t", self.files["names-add.tsv"])
            self.build(readings=fake_readings({"朝陽科技大學": wrong}), readings_tsv=f"# header\n朝陽科技大學\t{right}\n")
            self.assertIn("ㄔㄠˊ-ㄧㄤˊ-ㄎㄜ-ㄐㄧˋ-ㄉㄚˋ-ㄒㄩㄝˊ\t朝陽科技大學\t", self.files["names-add.tsv"])
            self.assertNotIn("ㄓㄠ-ㄧㄤˊ", self.files["names-add.tsv"])
            with self.assertRaises(SystemExit):
                self.build(readings_tsv="朝陽科技大學\tㄔㄠˊ ㄧㄤˊ ㄎㄜ\n")
            with self.assertRaises(SystemExit):
                self.build(readings_tsv="不在名單\tㄅ ㄅ ㄅ\n")        # checked even for a name that is not in the list

    def test_manual_reading_is_used_and_checked(self):
        with tiny_simplified():
            self.build()
            self.assertIn("ㄎㄨˋ-ㄆㄥˊ\t酷澎\t", self.files["names-add.tsv"])
            with self.assertRaises(SystemExit):
                self.build(manual=self.write("bad.tsv", "酷澎\t備註\tㄎㄨˋ\n"))

    def test_unreadable_names_are_left_out_and_listed(self):
        def read(words):
            return {w: v for w, v in fake_readings()(words).items() if w != "麥當勞"}
        with tiny_simplified():
            self.build(readings=read)
        self.assertNotIn("麥當勞", self.words)
        self.assertEqual(self.unread, ["麥當勞"])

    def test_same_sound_inside_the_list_is_reported_until_it_is_dispositioned(self):
        same = {"貢茶": ["ㄍㄨㄥˋ", "ㄔㄚˊ"], "五十嵐": ["ㄍㄨㄥˋ", "ㄔㄚˊ"]}      # SYNTHETIC: two names pretending to sound alike
        dec = identity_decode({"ㄍㄨㄥˋ ㄔㄚˊ": "貢茶"})
        with tiny_simplified():
            self.build(readings=fake_readings(same), decode=dec)
            self.assertEqual(list(self.col), ["ㄍㄨㄥˋ ㄔㄚˊ"])
            self.assertEqual(self.manifest["unresolved_collision_readings"], 1)
            self.assertIn("ㄍㄨㄥˋ ㄔㄚˊ\t五十嵐\ta\t", B.collisions_text(self.col, self.ldrop))
            self.build(readings=fake_readings(same), decode=dec, collisions="ㄍㄨㄥˋ ㄔㄚˊ\t貢茶\t五十嵐\t已處置\n")
            self.assertEqual(self.col, {})
            self.assertEqual(self.manifest["unresolved_collision_readings"], 0)
            self.assertNotIn("五十嵐", self.words)
            self.assertIn("貢茶", self.words)

    def test_a_name_that_displaces_an_existing_word_is_dropped(self):
        same = {"貢茶": ["ㄍㄨㄥˋ", "ㄔㄚˊ"]}
        names_win = identity_decode({"ㄍㄨㄥˋ ㄔㄚˊ": "貢茶"})

        def dec(pairs, profile, packs_dir=None):
            if packs_dir:
                return names_win(pairs, profile, packs_dir)
            return ["供茶" if " ".join(s) == "ㄍㄨㄥˋ ㄔㄚˊ" else w for w, s in pairs]       # without the names layer the existing word 供茶 is first
        with tiny_simplified():
            self.build(have={"供茶"}, readings=fake_readings(same), decode=dec)
        self.assertNotIn("貢茶", self.words)
        self.assertEqual([x[1] for x in self.ldrop], ["貢茶"])
        self.assertEqual(self.manifest["dropped"]["type_c_dropped"], 1)

    def pack_case(self, collisions=""):
        """旗農 (names) and 奇儂 (ACG pack) share a reading and a score; the pack is on by default, so the names word must not silently take first place."""
        same = {"貢茶": ["ㄍㄨㄥˋ", "ㄔㄚˊ"]}
        pack = self.write("acg-add.tsv", "ㄍㄨㄥˋ-ㄔㄚˊ\t供茶\t-7.17149945\tacg\n")
        pk = lambda path: {l.split("\t")[0]: (l.split("\t")[1], float(l.split("\t")[2])) for l in open(path, encoding="utf-8") if l.strip()}

        def dec(pairs, profile, packs_dir=None):       # the pack is always on here; the names layer (packs_dir) adds rows; the higher score wins, a tie goes to the names word
            best = dict(pk(pack))
            if packs_dir:
                for k, (w, sc) in pk(os.path.join(packs_dir, "acg-add.tsv")).items():
                    if k not in best or sc >= best[k][1]:
                        best[k] = (w, sc)
            return [best[("-".join(s))][0] if "-".join(s) in best else w for w, s in pairs]
        with tiny_simplified():
            self.build(readings=fake_readings(same), decode=lambda p, prof, d=None: [w for w, _ in p], decode_acg=dec, acg_add=pack, collisions=collisions)

    def test_a_name_that_displaces_an_acg_pack_word_is_an_unresolved_a_row(self):
        self.pack_case()
        self.assertEqual(list(self.col), ["ㄍㄨㄥˋ ㄔㄚˊ"])
        self.assertEqual({(w, c, o, n) for w, c, _, o, n in self.col["ㄍㄨㄥˋ ㄔㄚˊ"]}, {("貢茶", "a", "供茶", "貢茶")})
        self.assertIn("貢茶", self.words, "reported for review; the build neither drops it nor lets the pack word be displaced silently")
        self.assertIn("ㄍㄨㄥˋ ㄔㄚˊ\t貢茶\ta\t", B.collisions_text(self.col, self.ldrop))

    def test_names_collisions_tsv_resolves_a_name_against_a_pack_word(self):
        self.pack_case("ㄍㄨㄥˋ ㄔㄚˊ\t供茶\t貢茶\t已處置\n")        # keep the pack word, drop the name
        self.assertEqual(self.col, {})
        self.assertNotIn("貢茶", self.words)
        self.pack_case("ㄍㄨㄥˋ ㄔㄚˊ\t供茶\t+貢茶\t已處置\n")       # keep both, the pack word first: the name is scored one TIE below it
        self.assertEqual(self.col, {})
        self.assertIn("貢茶", self.words)
        score = [float(l.split("\t")[2]) for l in self.files["names-add.tsv"].splitlines() if l.split("\t")[1] == "貢茶"]
        self.assertEqual(score, [round(-7.17149945 - B.bap.TIE, 8)])
        self.pack_case("ㄍㄨㄥˋ ㄔㄚˊ\t貢茶\t+供茶\t已處置\n")       # keep both, the name first: it may take first place
        self.assertEqual(self.col, {})
        self.assertIn("貢茶", self.words)

    def test_two_builds_from_the_same_inputs_are_byte_identical(self):
        col = "# 處置\nㄍㄨㄥˋ ㄔㄚˊ\t貢茶\t五十嵐\t理由\n"
        with tiny_simplified():
            a = self.build(collisions=col)
            b = self.build(collisions=col)
        self.assertEqual(a, b)
        out = os.path.join(self.tmp, "out")
        B.write_all(a, self.manifest, out)
        first = {f: get(os.path.join(out, f)) for f in os.listdir(out)}
        B.write_all(b, self.manifest, out)
        self.assertEqual(first, {f: get(os.path.join(out, f)) for f in os.listdir(out)})
        self.assertEqual(sorted(first), ["names-add.tsv", "names-sources.tsv", "names.json"])

    def test_manifest_has_the_version_counts_and_filters(self):
        with tiny_simplified():
            self.build()
        m = self.manifest
        self.assertTrue(m["version"].startswith("nsi01234567-moe115.115-"))
        self.assertEqual(m["nsi_commit"], COMMIT)
        self.assertEqual(m["words"], len(self.words))
        self.assertEqual(m["rows"], len(self.files["names-add.tsv"].splitlines()))
        self.assertEqual(set(m["sources"]), {"nsi", "nsi-wikipedia", "category", "school", "school-abbr", "opendata", "hospital-abbr", "manual"})
        self.assertEqual(m["nhi_as_of"], B.NHI_AS_OF)
        self.assertEqual(m["skipped_subcategories"], [])
        self.assertEqual(m["opendata"], {})
        self.assertIn("not_han_or_length", m["dropped"])
        self.assertEqual(m["unresolved_collision_readings"], 0)


PRE_APPEND_NAMES_ADD_SHA256 = "cf154d284e8fc705ef8be8ba6e9dd5efc97c0b97edc8b00c5926c1cb49d5fb04"   # names-add.tsv before any creator row (docs/spec/lexicon-and-packs.md §3.2–§3.4, §3.7)


class AppendCreators(unittest.TestCase):
    """docs/spec/lexicon-and-packs.md §3.5: --append-creators on synthetic small files (scores are injected; the base only supplies syllables),
    and on copies of the committed files (the committed ones are never touched)."""
    BASE = "ㄊㄨㄥˇ 統 -1.0\nㄕㄣˊ 神 -1.0\nㄍㄨㄟˇ 鬼 -1.0\nㄍㄨㄛˊ 國 -1.0\nㄉㄨㄥˋ 動 -1.0\nㄉㄨㄥˋ 洞 -1.0\nㄍㄨㄟˇ 詭 -1.0\nㄅㄚ 八 -1.0\nㄅㄚ 巴 -1.0\nㄊㄨㄥˇ-ㄕㄣˊ 統神 -2.0\n"
    ADD = "ㄎㄨˋ-ㄆㄥˊ\t酷澎\t-5.0\tnames\nㄅㄚ-ㄅㄚ\t爸爸\t-5.5\tnames\n"
    SRCS = "word\tsource_kind\tsources\tqid\tnote\n酷澎\tcategory\tx\t\t\n爸爸\tmanual\ty\t\tPOLY\n"
    SCORES = {2: -5.0, 3: -6.0}

    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, self.d, True)
        for n, t in (("mcbpmf-data.txt", self.BASE), ("overlay-add.tsv", "ㄅㄚ-ㄅㄚ\t八八\t-5.0\toverlay\nㄍㄨㄛˊ-ㄉㄨㄥˋ\t國洞\t-5.0\tslang\n"), ("sandhi-add.tsv", ""),
                     ("names-add.tsv", self.ADD), ("names-sources.tsv", self.SRCS), ("acg.tsv", "ㄕㄣˊ-ㄍㄨㄟˇ\t神鬼\t-5.0\tacg\n"), ("it.tsv", "ㄊㄨㄥˇ-ㄕㄣˊ\t統神神\t-5.0\tit\n")):
            put(os.path.join(self.d, n), t)
        self.manifest = {"files": {}, "rows": 2, "words": 2, "sources": {"category": 1, "manual": 1}, "version": "nsiabc-moe115-00000000", "dropped": {"a": 1}}
        put(os.path.join(self.d, "names.json"), json.dumps(self.manifest, ensure_ascii=False, indent=1, sort_keys=True) + "\n")
        self.creators = os.path.join(self.d, "names-creators.tsv")
        self.stores = os.path.join(self.d, "names-stores.tsv")
        self.schools = os.path.join(self.d, "names-schools.tsv")
        self.meme = os.path.join(self.d, "meme.tsv")

    def run_append(self, text, stores=None, schools=None):
        """text／stores／schools 是 None 就沒有那個來源檔（刪掉舊的）。"""
        for path, t in ((self.creators, text), (self.stores, stores), (self.schools, schools)):
            if t is None:
                if os.path.exists(path):
                    os.remove(path)
            else:
                put(path, t)
        with contextlib.redirect_stderr(io.StringIO()) as err:
            n = B.append_creators(self.d, self.creators, os.path.join(self.d, "acg.tsv"), os.path.join(self.d, "it.tsv"), scores=self.SCORES, stores=self.stores, schools=self.schools, meme_add=self.meme)
        self.err = err.getvalue()
        return n

    def rows(self):
        return [l.split("\t") for l in get(os.path.join(self.d, "names-add.tsv")).decode().splitlines()]

    def test_appends_tagged_rows_after_the_untouched_old_ones_and_updates_the_manifest(self):
        n = self.run_append("# note\n國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\t論壇 A 222\n鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 143\n")
        self.assertEqual(n, 2)
        raw = get(os.path.join(self.d, "names-add.tsv")).decode()
        self.assertTrue(raw.startswith(self.ADD), "existing rows are kept byte for byte, in place")
        self.assertEqual(raw[len(self.ADD):], "ㄍㄨㄛˊ-ㄉㄨㄥˋ\t國動\t-5.0\tcreator\nㄍㄨㄟˇ-ㄍㄨㄟˇ\t鬼鬼\t-5.0\tcreator\n")
        srcs = get(os.path.join(self.d, "names-sources.tsv")).decode()
        self.assertTrue(srcs.startswith(self.SRCS))
        self.assertEqual(srcs[len(self.SRCS):], "國動\tcreator\t論壇 A 222\t\t\n鬼鬼\tcreator\t論壇 A 143\t\t\n")
        m = json.loads(get(os.path.join(self.d, "names.json")))
        self.assertEqual((m["words"], m["rows"], m["sources"]["creator"], m["dropped"]), (4, 4, 2, {"a": 1}))
        self.assertEqual(m["files"]["names-add.tsv"], {"sha256": hashlib.sha256(raw.encode()).hexdigest(), "bytes": len(raw.encode()), "lines": 4})
        self.assertTrue(m["version"].startswith("nsiabc-moe115-") and m["version"].endswith(m["files"]["names-add.tsv"]["sha256"][:8]))

    def test_the_second_word_of_a_reading_is_demoted_by_slang_behind_and_a_third_by_two(self):
        self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n國洞洞\tㄍㄨㄛˊ ㄉㄨㄥˋ ㄉㄨㄥˋ\tb\n")   # different reading: no demotion
        self.assertEqual([r[2] for r in self.rows()[2:]], ["-5.0", "-6.0"])
        put(os.path.join(self.d, "names.json"), json.dumps(self.manifest, ensure_ascii=False, indent=1, sort_keys=True) + "\n")
        self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\ta\n詭詭\tㄍㄨㄟˇ ㄍㄨㄟˇ\tb\n神神\tㄕㄣˊ ㄕㄣˊ\tc\n鬼詭\tㄍㄨㄟˇ ㄍㄨㄟˇ\td\n")
        got = {r[1]: float(r[2]) for r in self.rows()[2:]}
        self.assertEqual(got, {"鬼鬼": -5.0, "詭詭": -5.0 - B.SLANG_BEHIND, "神神": -5.0, "鬼詭": -5.0 - 2 * B.SLANG_BEHIND})
        self.assertEqual(B.SLANG_BEHIND, B.bo.SLANG_BEHIND)

    def test_the_same_word_may_have_a_second_row_with_another_reading_and_a_neutral_tone_is_accepted(self):
        n = self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n國動\tㄍㄨㄛˊ ㄉㄨㄥ˙\tb\n")     # 動 is in the base as ㄉㄨㄥˋ only: ㄉㄨㄥ˙ is the same syllable, neutral tone
        self.assertEqual(n, 1, "one word, two rows")
        self.assertEqual([(r[0], r[1], r[2]) for r in self.rows()[2:]], [("ㄍㄨㄛˊ-ㄉㄨㄥˋ", "國動", "-5.0"), ("ㄍㄨㄛˊ-ㄉㄨㄥ˙", "國動", "-5.0")], "deduction is per reading")
        srcs = get(os.path.join(self.d, "names-sources.tsv")).decode()
        self.assertEqual(srcs[len(self.SRCS):], "國動\tcreator\ta\t\t\n", "one provenance row per word")
        self.assertEqual(json.loads(get(os.path.join(self.d, "names.json")))["words"], 3)
        with self.assertRaises(SystemExit):     # a neutral tone does not rescue a syllable the base lacks for that character
            self.run_append("國動\tㄍㄨㄛˊ ㄍㄨㄛ˙\tx\n")

    def test_rerunning_replaces_the_creator_rows_instead_of_duplicating_them(self):
        text = "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n"
        self.run_append(text)
        first = {n: get(os.path.join(self.d, n)) for n in ("names-add.tsv", "names-sources.tsv", "names.json")}
        self.run_append(text)
        self.assertEqual(first, {n: get(os.path.join(self.d, n)) for n in first})
        self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\ta\n")
        self.assertEqual([r[1] for r in self.rows()], ["酷澎", "爸爸", "鬼鬼"], "a changed input replaces the old creator rows")
        self.assertEqual(json.loads(get(os.path.join(self.d, "names.json")))["words"], 3)

    def test_each_invalid_row_stops_the_run_with_its_line_number_and_writes_nothing(self):
        bad = {
            "a multi-character base word": "統神\tㄊㄨㄥˇ ㄕㄣˊ\tx\n",
            "in overlay-add.tsv": "八八\tㄅㄚ ㄅㄚ\tx\n",
            "a slang row": "國洞\tㄍㄨㄛˊ ㄉㄨㄥˋ\tx\n",
            "in names-add.tsv": "酷澎\tㄎㄨˋ ㄆㄥˊ\tx\n",
            "in the acg pack": "神鬼\tㄕㄣˊ ㄍㄨㄟˇ\tx\n",
            "in the it pack": "統神神\tㄊㄨㄥˇ ㄕㄣˊ ㄕㄣˊ\tx\n",
            "not Han": "Andy哥\tㄍㄨㄛˊ ㄉㄨㄥˋ ㄍㄨㄛˊ ㄉㄨㄥˋ\tx\n",
            "single character": "統\tㄊㄨㄥˇ\tx\n",
            "reading too short": "統神神\tㄊㄨㄥˇ ㄕㄣˊ\tx\n",
            "reading too long": "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ ㄉㄨㄥˋ\tx\n",
            "syllable not in the base": "國動\tㄍㄨㄛˊ ㄌㄧㄥˊ\tx\n",
            "a dropped tone": "國動\tㄍㄨㄛ ㄉㄨㄥˋ\tx\n",
            "a swapped syllable": "國動\tㄉㄨㄥˋ ㄍㄨㄛˊ\tx\n",
            "a syllable that is another character's": "國動\tㄍㄨㄟˇ ㄉㄨㄥˋ\tx\n",
            "a missing column": "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\n",
            "a repeated word": "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\tb\n",
        }
        before = {n: get(os.path.join(self.d, n)) for n in ("names-add.tsv", "names-sources.tsv", "names.json")}
        for what, text in bad.items():
            with self.subTest(what):
                with self.assertRaises(SystemExit) as cm:
                    self.run_append("# header\n" + text)
                self.assertRegex(str(cm.exception), r"names-creators\.tsv:[23]:")
                self.assertEqual(before, {n: get(os.path.join(self.d, n)) for n in before})

    def test_a_creator_reading_equal_to_a_names_layer_row_is_blocked_and_printed_not_fatal(self):
        n = self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n巴巴\tㄅㄚ ㄅㄚ\tb\n")
        self.assertEqual((n, [r[1] for r in self.rows()]), (1, ["酷澎", "爸爸", "國動"]))
        self.assertIn("blocked (string, reading, rival, reason): 巴巴\tㄅㄚ ㄅㄚ\t爸爸\tsame reading as a names-layer row", self.err)

    def test_stores_follow_creators_and_the_non_appended_rows_stay_byte_identical(self):
        n = self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n", "動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\t論壇 A 9\n")
        raw = get(os.path.join(self.d, "names-add.tsv")).decode()
        self.assertEqual((n, raw[len(self.ADD):]), (2, "ㄍㄨㄟˇ-ㄍㄨㄟˇ\t鬼鬼\t-5.0\tcreator\nㄉㄨㄥˋ-ㄍㄨㄛˊ\t動國\t-5.0\tstore\n"))
        self.assertEqual(get(os.path.join(self.d, "names-sources.tsv")).decode()[len(self.SRCS):], "鬼鬼\tcreator\t論壇 A 5\t\t\n動國\tstore\t論壇 A 9\t\t\n")
        m = json.loads(get(os.path.join(self.d, "names.json")))
        self.assertEqual((m["words"], m["rows"], m["sources"]["creator"], m["sources"]["store"]), (4, 4, 1, 1))
        self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n", "動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\t論壇 A 9\n")
        self.assertEqual(raw, get(os.path.join(self.d, "names-add.tsv")).decode(), "a rerun replaces both tags instead of duplicating")
        kept = "".join(l for l in B._lines(raw) if l.split("\t")[3].rstrip("\n") not in ("creator", "store"))
        self.assertEqual(kept, self.ADD)

    def test_only_a_store_file_or_only_a_creator_file(self):
        self.assertEqual(self.run_append(None, "動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\t論壇 A 9\n"), 1)
        self.assertEqual([r[3] for r in self.rows()], ["names", "names", "store"])
        m = json.loads(get(os.path.join(self.d, "names.json")))
        self.assertEqual(m["sources"], {"category": 1, "manual": 1, "store": 1})
        self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n", None)
        self.assertEqual([r[3] for r in self.rows()], ["names", "names", "creator"], "the missing store file produces no store rows")
        self.assertEqual(json.loads(get(os.path.join(self.d, "names.json")))["sources"], {"category": 1, "manual": 1, "creator": 1})

    def test_same_reading_combinations(self):
        # 1. new creator vs a names-layer row: blocked (爸爸 is names)
        # 2. new store vs a names-layer row: blocked
        # 3. store vs a creator: blocked (the creator is shipped)
        # 4. creator vs creator: the earlier row (the file is sorted by 論壇 A articles) keeps the place, the other is demoted
        # 5. store vs store: same
        # 6. a creator and a store with the same reading never both rank: the creator keeps the first place
        self.run_append("八巴\tㄅㄚ ㄅㄚ\t論壇 A 1\n詭詭\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 20\n鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 10\n",
                        "巴巴\tㄅㄚ ㄅㄚ\t論壇 A 50\n鬼詭\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 99\n詭神\tㄍㄨㄟˇ ㄕㄣˊ\t論壇 A 50\n鬼神\tㄍㄨㄟˇ ㄕㄣˊ\t論壇 A 5\n")
        got = {r[1]: (r[3], float(r[2])) for r in self.rows()[2:]}
        self.assertEqual(got, {"鬼鬼": ("creator", -5.0 - B.SLANG_BEHIND), "詭詭": ("creator", -5.0), "詭神": ("store", -5.0), "鬼神": ("store", -5.0 - B.SLANG_BEHIND)})
        self.assertEqual(self.err.count("blocked"), 3)
        for w, rival, why in (("八巴", "爸爸", "names-layer"), ("巴巴", "爸爸", "names-layer"), ("鬼詭", "詭詭", "creator")):
            self.assertRegex(self.err, rf"{w}\t[^\t]+\t{rival}\tsame reading as a {why}")
        # the rival of the blocked store is the creator that holds the reading (詭詭, the first row)
        self.assertEqual([r[1] for r in self.rows()[:2]], ["酷澎", "爸爸"])

    CREATORS_TXT = "鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n"
    STORES_TXT = "動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\t論壇 A 9\n"
    SCHOOLS_TXT = "# h\n神國\tㄕㄣˊ ㄍㄨㄛˊ\t論壇 A 7\n"

    def three_files(self):
        return {n: get(os.path.join(self.d, n)) for n in ("names-add.tsv", "names-sources.tsv", "names.json")}

    def test_school_list_rows_come_last_and_without_them_the_three_outputs_are_the_same(self):
        self.run_append(self.CREATORS_TXT, self.STORES_TXT)
        without = self.three_files()
        n = self.run_append(self.CREATORS_TXT, self.STORES_TXT, self.SCHOOLS_TXT)
        self.assertEqual(n, 3)
        with_rows = self.three_files()
        self.assertEqual(B.TAGS, ("names", "creator", "store", "school-list"))
        self.assertEqual([r[3] for r in self.rows()], ["names", "names", "creator", "store", "school-list"])
        self.assertEqual(with_rows["names-add.tsv"].decode()[len(without["names-add.tsv"].decode()):], "ㄕㄣˊ-ㄍㄨㄛˊ\t神國\t-5.0\tschool-list\n")
        self.assertEqual(with_rows["names-sources.tsv"].decode()[len(without["names-sources.tsv"].decode()):], "神國\tschool-list\t論壇 A 7\t\t\n")
        strip = lambda raw, col: "".join(l for l in B._lines(raw.decode()) if l.split("\t")[col].rstrip("\n") != "school-list")
        self.assertEqual((strip(with_rows["names-add.tsv"], 3), strip(with_rows["names-sources.tsv"], 1)), (without["names-add.tsv"].decode(), without["names-sources.tsv"].decode()), "byte for byte")
        m, m0 = json.loads(with_rows["names.json"]), json.loads(without["names.json"])
        self.assertEqual((m["sources"].pop("school-list"), m["words"], m["rows"]), (1, m0["words"] + 1, m0["rows"] + 1))
        self.assertEqual(m["sources"], m0["sources"], "the sources of names.json without the school-list key")
        self.run_append(self.CREATORS_TXT, self.STORES_TXT)     # the file gone again: the school-list rows go, the outputs are the earlier ones
        self.assertEqual(self.three_files(), without)

    def test_school_list_is_not_an_existing_source_kind(self):
        kinds = {"nsi", "nsi-wikipedia", "category", "school", "school-abbr", "opendata", "hospital-abbr", "manual"}
        self.assertNotIn(B.SCHOOL, kinds | set(B.TAGS[:3]))
        self.assertEqual(len(set(B.TAGS)), len(B.TAGS))
        with open(os.path.join(B.LEX, "names-sources.tsv"), encoding="utf-8") as f:
            seen = {l.split("\t")[1] for l in f.read().splitlines()[1:]}
        self.assertIn("school", seen, "the kind the new tag must not collide with is really in use")

    def test_only_a_school_list_file(self):
        self.assertEqual(self.run_append(None, None, self.SCHOOLS_TXT), 1)
        self.assertEqual([r[3] for r in self.rows()], ["names", "names", "school-list"])
        self.assertEqual(json.loads(get(os.path.join(self.d, "names.json")))["sources"], {"category": 1, "manual": 1, "school-list": 1})

    def test_a_school_list_row_with_the_reading_of_a_store_creator_or_names_row_is_not_admitted(self):
        n = self.run_append(self.CREATORS_TXT, self.STORES_TXT, "洞國\tㄉㄨㄥˋ ㄍㄨㄛˊ\ta\n詭詭\tㄍㄨㄟˇ ㄍㄨㄟˇ\tb\n巴巴\tㄅㄚ ㄅㄚ\tc\n神國\tㄕㄣˊ ㄍㄨㄛˊ\td\n")
        self.assertEqual((n, [r[1] for r in self.rows()]), (3, ["酷澎", "爸爸", "鬼鬼", "動國", "神國"]))
        for w, rival, why in (("洞國", "動國", "store"), ("詭詭", "鬼鬼", "creator"), ("巴巴", "爸爸", "names-layer")):
            self.assertRegex(self.err, rf"{w}\t[^\t]+\t{rival}\tsame reading as a {why}")
        self.assertEqual(self.err.count("blocked"), 3)
        # the store's own row is not touched by the school-list row that lost to it
        self.assertEqual([(r[1], r[2], r[3]) for r in self.rows()][3], ("動國", "-5.0", "store"))

    def test_school_list_rows_of_one_reading_are_demoted_like_the_other_tags_and_a_word_does_not_cross_tags(self):
        self.run_append("", None, "動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\ta\n洞國\tㄉㄨㄥˋ ㄍㄨㄛˊ\tb\n")
        self.assertEqual([(r[1], float(r[2])) for r in self.rows()[2:]], [("動國", -5.0), ("洞國", -5.0 - B.SLANG_BEHIND)])
        with self.assertRaises(SystemExit) as cm:      # a store word again under another reading (the neutral tone), and a creator word
            self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n", "動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\ta\n", "動國\tㄉㄨㄥ˙ ㄍㄨㄛˊ\tb\n")
        self.assertRegex(str(cm.exception), r"names-schools\.tsv:1: bad school-list row")
        with self.assertRaises(SystemExit):
            self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n", None, "國動\tㄍㄨㄛˊ ㄉㄨㄥ˙\tb\n")

    def test_school_list_rows_share_no_string_with_any_layer(self):
        put(self.meme, "ㄕㄣˊ-ㄍㄨㄛˊ\t神國\t-5.0\tmeme\n")
        for text, why in (("酷澎\tㄎㄨˋ ㄆㄥˊ\ta\n", "names-add.tsv"), ("八八\tㄅㄚ ㄅㄚ\ta\n", "overlay-add.tsv"), ("神鬼\tㄕㄣˊ ㄍㄨㄟˇ\ta\n", "acg pack"), ("統神神\tㄊㄨㄥˇ ㄕㄣˊ ㄕㄣˊ\ta\n", "it pack")):
            with self.subTest(why), self.assertRaises(SystemExit):
                self.run_append("", None, text)
        n = self.run_append("", None, "神國\tㄕㄣˊ ㄍㄨㄛˊ\ta\n洞國\tㄉㄨㄥˋ ㄍㄨㄛˊ\tb\n")      # 神國 is in the meme pack: printed, not fatal
        self.assertEqual((n, [r[1] for r in self.rows()[2:]]), (1, ["洞國"]))
        self.assertIn("神國\tㄕㄣˊ ㄍㄨㄛˊ\tmeme-add.tsv\talready in the meme pack", self.err)

    def test_a_string_in_the_meme_pack_is_not_taken_and_the_rest_still_is(self):
        put(self.meme, "ㄍㄨㄟˇ-ㄕㄣˊ\t鬼神\t-5.0\tmeme\n")
        n = self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n", "鬼神\tㄍㄨㄟˇ ㄕㄣˊ\t論壇 A 5\n動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\t論壇 A 9\n")
        self.assertEqual((n, [r[1] for r in self.rows()[2:]]), (2, ["鬼鬼", "動國"]))
        self.assertIn("鬼神\tㄍㄨㄟˇ ㄕㄣˊ\tmeme-add.tsv\talready in the meme pack", self.err)
        taken = B.known_words(self.d, os.path.join(self.d, "acg.tsv"), self.meme)
        self.assertIn("鬼神", taken)

    def test_the_new_rows_share_no_string_with_any_layer(self):
        put(self.meme, "ㄉㄨㄥˋ-ㄍㄨㄛˊ\t動國\t-5.0\tmeme\n")
        self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n", "詭詭\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 1\n詭神\tㄍㄨㄟˇ ㄕㄣˊ\t論壇 A 1\n動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\t論壇 A 9\n")
        added = {r[1] for r in self.rows() if r[3] in ("creator", "store")}
        others = B.known_words(self.d, os.path.join(self.d, "acg.tsv"), self.meme) | B.bo.pack_words(os.path.join(self.d, "it.tsv")) | {r[1] for r in self.rows() if r[3] == "names"}
        self.assertEqual((added & others, len(added)), (set(), 2), "鬼鬼 and 詭神 in; the meme string is out; 詭詭 is behind the creator's reading")

    def test_a_bad_store_row_stops_the_run_with_its_path_and_line(self):
        before = {n: get(os.path.join(self.d, n)) for n in ("names-add.tsv", "names-sources.tsv", "names.json")}
        with self.assertRaises(SystemExit) as cm:
            self.run_append("鬼鬼\tㄍㄨㄟˇ ㄍㄨㄟˇ\t論壇 A 5\n", "# h\n酷澎\tㄎㄨˋ ㄆㄥˊ\t論壇 A 1\n")
        self.assertRegex(str(cm.exception), r"names-stores\.tsv:2: bad store row")
        self.assertEqual(before, {n: get(os.path.join(self.d, n)) for n in before})

    def test_crlf_creator_files_are_read_like_lf_ones(self):
        self.assertEqual(self.run_append("# h\r\n國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\t論壇 A 1\r\n"), 1)
        self.assertEqual(get(os.path.join(self.d, "names-sources.tsv")).decode()[len(self.SRCS):], "國動\tcreator\t論壇 A 1\t\t\n")

    def test_a_fourth_column_adds_to_the_row_score(self):
        self.run_append("", "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n")
        plain = [l for l in get(os.path.join(self.d, "names-add.tsv")).decode().splitlines() if l.endswith("\tstore")]
        self.run_append("", "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\t1.0\n")
        boosted = [l for l in get(os.path.join(self.d, "names-add.tsv")).decode().splitlines() if l.endswith("\tstore")]
        self.assertEqual([round(float(b.split("\t")[2]) - float(p.split("\t")[2]), 6) for p, b in zip(plain, boosted)], [1.0] * len(plain))
        with self.assertRaises(SystemExit):
            self.run_append("", "國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\tmore\n")
        for bad in ("nan", "inf", "-0.5"):                                      # finite and >= 0
            with self.assertRaises(SystemExit, msg=bad):
                self.run_append("", f"國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\t{bad}\n")
        with self.assertRaises(SystemExit):                                     # a boost behind a same-reading row would tie or beat it
            self.run_append("", "詭神\tㄍㄨㄟˇ ㄕㄣˊ\ta\n鬼神\tㄍㄨㄟˇ ㄕㄣˊ\tb\t0.5\n")
        self.run_append("", "詭神\tㄍㄨㄟˇ ㄕㄣˊ\ta\t0.5\n鬼神\tㄍㄨㄟˇ ㄕㄣˊ\tb\n")       # on the first row it is fine

    def test_a_store_cannot_reuse_a_creator_word_under_another_reading(self):
        with self.assertRaises(SystemExit):
            self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n", "國動\tㄍㄨㄛˊ ㄉㄨㄥ˙\tb\n")   # a valid reading alone (the neutral tone)
        self.run_append("", "國動\tㄍㄨㄛˊ ㄉㄨㄥ˙\tb\n")                               # the same store row passes without the creator

    def test_a_creators_file_without_rows_or_absent_touches_nothing_even_old_creator_rows(self):
        self.run_append("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n")
        before = {n: get(os.path.join(self.d, n)) for n in ("names-add.tsv", "names-sources.tsv", "names.json")}
        for text in ("", "# nothing left\n\n"):
            self.assertEqual(self.run_append(text), 0)
            self.assertEqual(before, {n: get(os.path.join(self.d, n)) for n in before})
        B.append_creators(self.d, os.path.join(self.d, "absent.tsv"), os.path.join(self.d, "acg.tsv"), os.path.join(self.d, "it.tsv"), scores=self.SCORES,
                          stores=os.path.join(self.d, "absent-stores.tsv"), schools=os.path.join(self.d, "absent-schools.tsv"))        # not the repository's names-stores.tsv
        self.assertEqual(before, {n: get(os.path.join(self.d, n)) for n in before})

    def test_on_copies_of_the_committed_files_an_absent_or_empty_creators_file_changes_nothing(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        names = ("names-add.tsv", "names-sources.tsv", "names.json")
        for f in names + ("mcbpmf-data.txt", "overlay-add.tsv", "sandhi-add.tsv"):
            __import__("shutil").copy(os.path.join(B.LEX, f), d)
        before = {n: get(os.path.join(d, n)) for n in names}
        self.assertEqual(before, {n: get(os.path.join(B.LEX, n)) for n in names})
        for creators in (os.path.join(d, "absent.tsv"), os.path.join(d, "empty.tsv")):
            put(os.path.join(d, "empty.tsv"), "")
            B.append_creators(d, creators, B.ACG_ADD, stores=os.path.join(d, "absent-stores.tsv"), schools=os.path.join(d, "absent-schools.tsv"))   # all sources absent or empty
            self.assertEqual(before, {n: get(os.path.join(d, n)) for n in names}, creators)
        self.assertEqual(hashlib.sha256(before["names-add.tsv"]).hexdigest(), json.loads(before["names.json"])["files"]["names-add.tsv"]["sha256"])
        with open(os.path.join(B.LEX, "names-add.tsv"), encoding="utf-8", newline="") as f:
            kept = "".join(l for l in B._lines(f.read()) if l.split("\t")[3].rstrip("\n") not in B.TAGS[1:])
        self.assertEqual(hashlib.sha256(kept.encode()).hexdigest(), PRE_APPEND_NAMES_ADD_SHA256, "the rows other than creator, store and school-list are the pre-append file, byte for byte")
        if os.path.exists(B.CREATORS):      # once the real file exists, the committed names-add.tsv must carry exactly its words, creator rows last
            tags = [l.split("\t")[3].rstrip("\n") for l in get(os.path.join(B.LEX, "names-add.tsv")).decode().splitlines()]
            self.assertEqual(tags, sorted(tags, key=B.TAGS.index))


class MainRebuild(unittest.TestCase):
    """A full rebuild is rebuild + append: the creator rows must not vanish."""

    def run_main(self, creators_text, out_is_lex=True, stores_text=None, schools_text=None):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        creators = os.path.join(d, "names-creators.tsv")
        if creators_text is not None:
            put(creators, creators_text)
        stores = os.path.join(d, "names-stores.tsv")
        if stores_text is not None:
            put(stores, stores_text)
        schools = os.path.join(d, "names-schools.tsv")
        if schools_text is not None:
            put(schools, schools_text)
        argv = ["build_names.py", "--nsi-commit", "a" * 40, "--out", d, "--report", d]
        with mock.patch.object(B, "LEX", d if out_is_lex else os.path.join(d, "lexicon")), mock.patch.object(B, "CREATORS", creators), mock.patch.object(B, "STORES", stores), mock.patch.object(B, "SCHOOLS", schools), mock.patch.object(B, "NamesApi"), mock.patch.object(B.urllib.request, "install_opener"), \
                mock.patch.object(B, "build", return_value=({}, {}, [], [], [], [])), mock.patch.object(B, "write_all"), \
                mock.patch.object(B, "append_creators", return_value=0) as app, mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()):
            B.main()
        return app

    def test_appends_when_the_creators_file_has_rows_and_not_otherwise(self):
        self.run_main("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n").assert_called_once()
        self.run_main("國動\tㄍㄨㄛˊ ㄉㄨㄥˋ\ta\n", out_is_lex=False).assert_not_called()   # another --out: a NOTE, no append
        for text in (None, "", "# only a header\n"):
            self.run_main(text).assert_not_called()
        self.run_main(None, stores_text="動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\ta\n").assert_called_once()     # a store file alone is enough
        self.run_main(None, schools_text="動國\tㄉㄨㄥˋ ㄍㄨㄛˊ\ta\n").assert_called_once()    # so is a school-list file


class TwTitle(unittest.TestCase):
    def test_only_a_dict_missingtitle_means_no_article_anything_else_is_raised_as_it_was(self):
        class Raises:
            def __init__(self, arg):
                self.arg = arg

            def wiki(self, **p):
                raise RuntimeError(self.arg)
        self.assertIsNone(B.tw_title(Raises({"code": "missingtitle"}), "x", {}))
        with self.assertRaises(RuntimeError) as cm:
            B.tw_title(Raises("maxlag did not clear"), "x", {})
        self.assertEqual(cm.exception.args, ("maxlag did not clear",))
        with self.assertRaises(RuntimeError):
            B.tw_title(Raises({"code": "ratelimited"}), "x", {})


class RealDecode(unittest.TestCase):
    def test_decode_opens_the_acg_pack_only_when_asked(self):
        """The command line the real decode builds (the CLI itself is run by the next test)."""
        cmds = []

        def run(cmd, **kw):
            cmds.append(cmd)
            with open(cmd[cmd.index("--dump") + 1], "w", encoding="utf-8") as f:
                f.write("1\t1\t酷澎\t-1.0\n")
        with mock.patch.object(B.subprocess, "run", run), mock.patch.object(B.bap, "eval_bin", return_value="eval"):
            B.decode([("酷澎", ["ㄎㄨˋ", "ㄆㄥˊ"])], "chat")
            B.decode_acg([("酷澎", ["ㄎㄨˋ", "ㄆㄥˊ"])], "chat", "/x")
        self.assertNotIn("--packs", cmds[0])
        self.assertIn("--packs", cmds[1])
        self.assertEqual(cmds[1][cmds[1].index("--packs") + 1], "acg")
        self.assertIn("--extra-overlay", cmds[1])
        self.assertTrue(all("--no-names" in c for c in cmds), "the committed names layer stays out of every decode")


    def test_decode_uses_the_extra_overlay_option(self):
        """The real CLI: without the names layer 酷澎 loses to 酷朋; with a rows file passed as --extra-overlay it wins (needs data/lm and cargo).
        decode passes --no-names, so the committed layer (which has 酷澎 since model-v6) is not in either run."""
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        with open(os.path.join(d, "acg-add.tsv"), "w", encoding="utf-8") as f:
            f.write("ㄎㄨˋ-ㄆㄥˊ\t酷澎\t-3.0\tnames\n")      # a high score: with the real length-2 percentile (-7.17) the name still loses before model-v6
        pair = [("酷澎", ["ㄎㄨˋ", "ㄆㄥˊ"])]
        self.assertEqual(B.decode(pair, "chat"), ["酷朋"])
        self.assertEqual(B.decode(pair, "chat", d), ["酷澎"])


class OpenData(unittest.TestCase):
    OD_DIR = os.path.join(DATA, "opendata")

    def _fixture_specs(self):
        with open(os.path.join(self.OD_DIR, "SHA256SUMS"), encoding="utf-8") as f:
            rels = {l.split()[1] for l in f if l.strip()}
        return tuple(s for s in B.OPEN_DATA_SPECS if s.relpath in rels)

    def test_cropped_fixtures_all_five_categories_and_filters(self):
        specs = self._fixture_specs()
        self.assertEqual(len(specs), 26)
        tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, tmp, True)
        manual = os.path.join(tmp, "manual.tsv")
        readings = os.path.join(tmp, "readings.tsv")
        collisions = os.path.join(tmp, "collisions.tsv")
        acg = os.path.join(tmp, "acg.tsv")
        for p in (manual, readings, collisions, acg):
            put(p, "")
        # Synthetic Wikipedia redirect for 13-char hospital name (>10 char cap) -> 高醫
        old_parse = dict(PARSE)
        old_red = dict(REDIRECTS)
        PARSE["高醫"] = ("高醫", "高醫", 801)
        REDIRECTS["高雄醫學大學附設中和紀念醫院"] = ["高醫", "高醫院長"]
        try:
            with tiny_simplified():
                files, manifest, col, unread, ldrop, check = B.build(
                    FakeApi(), COMMIT, manual_tsv=manual, readings_tsv=readings, collisions_tsv=collisions,
                    have=set(), decode=identity_decode(), decode_acg=identity_decode(), acg_add=acg,
                    readings=fake_readings(), nsi_categories=[], wiki_categories=[], moe_files={},
                    open_data_specs=specs, open_data_dir=self.OD_DIR, creators_tsv=None, stores_tsv=None, schools_tsv=None,
                    kept_c_tsv=None, hospital_redirects=True,
                )
        finally:
            PARSE.clear()
            PARSE.update(old_parse)
            REDIRECTS.clear()
            REDIRECTS.update(old_red)

        words = {l.split("\t")[1] for l in files["names-add.tsv"].splitlines()}
        srcs = {}
        for l in files["names-sources.tsv"].splitlines()[1:]:
            p = l.split("\t")
            srcs.setdefault(p[0], {})[p[1]] = p[2]

        expected_emitted = {
            "崎頂站", "菁桐站", "東澳站", "動物園站", "捷運動物園站", "葫洲站", "捷運葫洲站", "輕軌機廠",
            "中和站", "捷運中和站", "泰山貴和站", "古亭站", "捷運古亭站",
            "部立苗栗醫院", "聖馬爾定醫院", "義大癌治療醫院", "佳里奇美醫院", "員榮醫院",
            "邁達特", "奇鋐科技", "犇亞證券", "華南金控", "新光人壽", "遠雄人壽", "兆豐產險", "臺灣銀行",
            "淡水禮萊國賓影城", "毓繡美術館", "佳里傳統夜市", "亞典蛋糕密碼館", "綠舞日式主題園區",
            "艋舺夜市", "中華路觀光夜市",
            "草漯", "小檜溪", "九份子", "長勝營區", "林美石磐步道", "錐麓古道", "錐麓斷崖", "林口新市鎮", "月港", "月津",
            "高醫",
        }
        self.assertLessEqual(expected_emitted, words)
        self.assertEqual(srcs["高醫"]["hospital-abbr"], "zhwiki:高醫->高雄醫學大學附設中和紀念醫院@801")
        # Filtering assertions
        for exact_bad in ("奇鋐", "久尹股份", "高醫院長", "廣州街", "普通老街小攤", "牛牛牛亞", "臺灣銀行城中分行"):
            self.assertNotIn(exact_bad, words)
        for substr_bad in ("三民高中", "臺北", "大同醫院", "牛牛牛", "手信坊", "蘆洲灰"):
            self.assertFalse(any(substr_bad in w for w in words), f"unexpected {substr_bad!r} in {words}")
        self.assertEqual(manifest["nhi_as_of"], B.NHI_AS_OF)
        self.assertEqual(len(manifest["opendata"]), 26)
        self.assertGreater(manifest["opendata"]["131734"]["emitted"], 0)
        self.assertGreater(manifest["opendata"]["53421"]["emitted"], 0)
        self.assertEqual(manifest["sources"]["opendata"], len(words) - 1)  # minus 高醫 (hospital-abbr only)
        self.assertEqual(manifest["sources"]["hospital-abbr"], 1)

    def test_trtc_131734_and_tainan_53421_verbatim_fixtures(self):
        specs = tuple(s for s in B.OPEN_DATA_SPECS if s.dataset_id in ("131734", "53421"))
        with tiny_simplified():
            meta, records, _ = B.load_open_data(self.OD_DIR, specs)
        by_id = {s.dataset_id: set(names) for s, names in records}
        self.assertGreater(meta["131734"]["emitted"], 0)
        self.assertLessEqual({"動物園站", "捷運動物園站", "大湖公園站", "捷運大湖公園站", "葫洲站", "捷運葫洲站"}, by_id["131734"])
        self.assertGreater(meta["53421"]["emitted"], 0)
        self.assertEqual(by_id["53421"], {"九份子", "長勝營區"})

    def test_mops_short_name_strips_suffixes_and_requires_three_han(self):
        spec = next(s for s in B.OPEN_DATA_SPECS if s.dataset_id == "28567")
        csv_bytes = (
            "\ufeff公司名稱,公司簡稱\n"
            "AB Corp,久尹股份\n"
            "AB Corp,太景*-KY\n"
            "AB Corp,詠勝昌*\n"
            "AB Corp,慧康生技*-KY\n"
            "AB Corp,華德動能-創\n"
            "(牛牛牛)亞證券股份有限公司,牛牛牛亞\n"
        ).encode("utf-8")
        rows, names = spec.parser(csv_bytes, spec)
        self.assertEqual(rows, 6)
        self.assertEqual(names, ["詠勝昌", "慧康生技", "華德動能"])

    def test_nhi_as_of_cutoff_is_clock_independent(self):
        spec = next(s for s in B.OPEN_DATA_SPECS if s.dataset_id == "39281")
        csv_bytes = (
            "\ufeff醫事機構代碼,醫事機構名稱,終止合約或歇業日期\n"
            "1,過去醫院,20241231\n"
            "2,剛好醫院,20261127\n"
            "3,未來醫院,20280229\n"
            "4,無期限醫院,\n"
        ).encode("utf-8")
        with mock.patch("datetime.date") as mdate:
            mdate.today.side_effect = AssertionError("must not read system clock")
            rows, names = spec.parser(csv_bytes, spec)
        self.assertEqual(rows, 4)
        self.assertEqual(names, ["剛好醫院", "未來醫院", "無期限醫院"])

    def test_sha256sums_verification_aborts_on_missing_or_mismatch(self):
        spec = next(s for s in B.OPEN_DATA_SPECS if s.dataset_id == "6848")
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        # 1. Missing SHA256SUMS
        with self.assertRaises(SystemExit):
            B.load_open_data(d, (spec,))
        # 2. Missing entry in SHA256SUMS
        put(os.path.join(d, "SHA256SUMS"), "")
        with self.assertRaises(SystemExit):
            B.load_open_data(d, (spec,))
        # 3. Missing data file
        put(os.path.join(d, "SHA256SUMS"), f"{'0' * 64}  {spec.relpath}\n")
        with self.assertRaises(SystemExit):
            B.load_open_data(d, (spec,))
        # 4. Hash mismatch
        p = os.path.join(d, spec.relpath)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        put(p, "\ufeff序號,觀光工廠名稱\n1,亞典蛋糕密碼館\n")
        with self.assertRaises(SystemExit):
            B.load_open_data(d, (spec,))

    def test_two_offline_runs_with_open_data_are_byte_identical(self):
        specs = self._fixture_specs()
        tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, tmp, True)
        manual = os.path.join(tmp, "manual.tsv")
        readings = os.path.join(tmp, "readings.tsv")
        collisions = os.path.join(tmp, "collisions.tsv")
        acg = os.path.join(tmp, "acg.tsv")
        for p in (manual, readings, collisions, acg):
            put(p, "")
        with tiny_simplified():
            f1, m1, *_ = B.build(FakeApi(), COMMIT, manual_tsv=manual, readings_tsv=readings, collisions_tsv=collisions,
                                 have=set(), decode=identity_decode(), decode_acg=identity_decode(), acg_add=acg,
                                 readings=fake_readings(), nsi_categories=[], wiki_categories=[], moe_files={},
                                 open_data_specs=specs, open_data_dir=self.OD_DIR, creators_tsv=None, stores_tsv=None, schools_tsv=None,
                                 hospital_redirects=False)
            f2, m2, *_ = B.build(FakeApi(), COMMIT, manual_tsv=manual, readings_tsv=readings, collisions_tsv=collisions,
                                 have=set(), decode=identity_decode(), decode_acg=identity_decode(), acg_add=acg,
                                 readings=fake_readings(), nsi_categories=[], wiki_categories=[], moe_files={},
                                 open_data_specs=specs, open_data_dir=self.OD_DIR, creators_tsv=None, stores_tsv=None, schools_tsv=None,
                                 hospital_redirects=False)
        self.assertEqual(f1, f2)
        self.assertEqual(m1, m2)


class WikiDepthAndBioFilter(unittest.TestCase):
    def test_constants_match_contract(self):
        self.assertEqual(B.MAX_REQUESTS, 3500)
        self.assertEqual(len(B.NSI_CATEGORIES), 32)
        self.assertEqual(len(B.WIKI_CATEGORIES), 30)
        self.assertEqual(sum(1 for _, d in B.WIKI_CATEGORIES if d == 1), 3)
        self.assertEqual(sum(1 for _, d in B.WIKI_CATEGORIES if d == 0), 27)
        self.assertIn("Category:臺灣醫院院長", B.EXCLUDED_SUBCATS)

    def test_depth1_skips_hospital_director_and_bio_subcats_and_depth0_does_not_expand(self):
        tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, tmp, True)
        manual = os.path.join(tmp, "manual.tsv")
        readings = os.path.join(tmp, "readings.tsv")
        collisions = os.path.join(tmp, "collisions.tsv")
        acg = os.path.join(tmp, "acg.tsv")
        for p in (manual, readings, collisions, acg):
            put(p, "")
        old_cat, old_parse = dict(CATEGORY), dict(PARSE)
        CATEGORY["Category:測試醫院母類"] = (["臺大醫院"], ["Category:臺灣醫院院長", "Category:台灣公司創辦人", "Category:一般醫院子類"])
        CATEGORY["Category:臺灣醫院院長"] = (["張院長"], [])
        CATEGORY["Category:台灣公司創辦人"] = (["王創辦人"], [])
        CATEGORY["Category:一般醫院子類"] = (["榮總醫院"], [])
        CATEGORY["Category:測試直屬類"] = (["林口步道"], ["Category:不應展開子類"])
        CATEGORY["Category:不應展開子類"] = (["不應收詞"], [])
        for t in ("臺大醫院", "張院長", "王創辦人", "榮總醫院", "林口步道", "不應收詞"):
            PARSE[t] = (t, t, 500)
        try:
            with tiny_simplified():
                files, manifest, *_ = B.build(
                    FakeApi(), COMMIT, manual_tsv=manual, readings_tsv=readings, collisions_tsv=collisions,
                    have=set(), decode=identity_decode(), decode_acg=identity_decode(), acg_add=acg,
                    readings=fake_readings(), nsi_categories=[],
                    wiki_categories=[("Category:測試醫院母類", 1), ("Category:測試直屬類", 0)],
                    moe_files={}, creators_tsv=None, stores_tsv=None, schools_tsv=None,
                )
        finally:
            CATEGORY.clear()
            CATEGORY.update(old_cat)
            PARSE.clear()
            PARSE.update(old_parse)
        words = {l.split("\t")[1] for l in files["names-add.tsv"].splitlines()}
        self.assertEqual(words, {"臺大醫院", "榮總醫院", "林口步道"})
        self.assertEqual(manifest["skipped_subcategories"], ["Category:台灣公司創辦人", "Category:臺灣醫院院長"])
        self.assertEqual(manifest["categories"]["Category:測試直屬類"]["subcategories"], 0)


class CreatorStoreReservation(unittest.TestCase):
    def test_existing_creator_store_words_and_readings_are_protected(self):
        tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, tmp, True)
        manual = os.path.join(tmp, "manual.tsv")
        readings = os.path.join(tmp, "readings.tsv")
        collisions = os.path.join(tmp, "collisions.tsv")
        acg = os.path.join(tmp, "acg.tsv")
        creators = os.path.join(tmp, "creators.tsv")
        stores = os.path.join(tmp, "stores.tsv")
        put(manual, "凱渥\t備註\tㄎㄞˇ ㄨㄛˋ\n凱臥\t備註\tㄎㄞˇ ㄨㄛˋ\n統神\t備註\tㄊㄨㄥˇ ㄕㄣˊ\n保留\t備註\tㄅㄠˇ ㄌㄧㄡˊ\n")
        put(creators, "統神\tㄊㄨㄥˇ ㄕㄣˊ\tnote\n")
        put(stores, "凱渥\tㄎㄞˇ ㄨㄛˋ\tnote\n")
        for p in (readings, collisions, acg):
            put(p, "")
        with tiny_simplified():
            files, manifest, *_ = B.build(
                FakeApi(), COMMIT, manual_tsv=manual, readings_tsv=readings, collisions_tsv=collisions,
                have=set(), decode=identity_decode(), decode_acg=identity_decode(), acg_add=acg,
                readings=fake_readings(), nsi_categories=[], wiki_categories=[], moe_files={},
                creators_tsv=creators, stores_tsv=stores,
            )
        words = {l.split("\t")[1] for l in files["names-add.tsv"].splitlines()}
        self.assertEqual(words, {"保留"})
        self.assertEqual(manifest["dropped"]["reserved_for_creator_store"], 3)


    def test_existing_school_list_words_and_readings_are_protected_and_counted(self):
        tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, tmp, True)
        paths = {n: os.path.join(tmp, n) for n in ("manual", "readings", "collisions", "acg", "creators", "stores", "schools")}
        put(paths["manual"], "凱渥\t備註\tㄎㄞˇ ㄨㄛˋ\n凱臥\t備註\tㄎㄞˇ ㄨㄛˋ\n北藝大\t備註\tㄅㄟˇ ㄧˋ ㄉㄚˋ\n保留\t備註\tㄅㄠˇ ㄌㄧㄡˊ\n")
        put(paths["schools"], "北藝大\tㄅㄟˇ ㄧˋ ㄉㄚˋ\tnote\n凱渥\tㄎㄞˇ ㄨㄛˋ\tnote\n")
        for n in ("readings", "collisions", "acg", "creators", "stores"):
            put(paths[n], "")
        with tiny_simplified():
            files, manifest, *_ = B.build(
                FakeApi(), COMMIT, manual_tsv=paths["manual"], readings_tsv=paths["readings"], collisions_tsv=paths["collisions"],
                have=set(), decode=identity_decode(), decode_acg=identity_decode(), acg_add=paths["acg"],
                readings=fake_readings(), nsi_categories=[], wiki_categories=[], moe_files={},
                creators_tsv=paths["creators"], stores_tsv=paths["stores"], schools_tsv=paths["schools"],
            )
        self.assertEqual({l.split("\t")[1] for l in files["names-add.tsv"].splitlines()}, {"保留"})
        self.assertEqual(manifest["dropped"]["reserved_for_creator_store"], 3, "北藝大 and 凱渥 by string, 凱臥 by the reading of 凱渥")


class NineFileDisjointness(unittest.TestCase):
    def test_known_words_and_check_committed_cover_all_nine_files(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        put(os.path.join(d, "mcbpmf-data.txt"), "ㄅㄚ 八 -1.0\n")
        put(os.path.join(d, "overlay-add.tsv"), "ㄇㄚˋ\t罵\t-5.0\twikt\n")
        put(os.path.join(d, "sandhi-add.tsv"), "ㄅㄨˋ-ㄏㄠˇ\t不好\t-4.0\tsandhi\n")
        put(os.path.join(d, "names-add.tsv"), "ㄎㄨˋ-ㄆㄥˊ\t酷澎\t-5.0\tnames\n")
        for fn, w in (("acg-add.tsv", "叫胡"), ("it-add.tsv", "輝達"), ("meme-add.tsv", "早安"), ("beauty-add.tsv", "小紅書"), ("quotes-add.tsv", "真香")):
            put(os.path.join(d, fn), f"ㄘㄜˋ-ㄕˋ\t{w}\t-5.0\tpack\n")
        got = B.known_words(d, os.path.join(d, "acg-add.tsv"), os.path.join(d, "meme-add.tsv"))
        self.assertEqual(got, {"八", "罵", "不好", "叫胡", "輝達", "早安", "小紅書", "真香"})
        B.check_committed(d, os.path.join(d, "acg-add.tsv"), os.path.join(d, "meme-add.tsv"))
        for conflict_fn in ("it-add.tsv", "beauty-add.tsv", "quotes-add.tsv"):
            p = os.path.join(d, conflict_fn)
            old = get(p)
            put(p, old.decode() + "ㄎㄨˋ-ㄆㄥˊ\t酷澎\t-5.0\tpack\n")
            with self.assertRaises(SystemExit, msg=conflict_fn):
                B.check_committed(d, os.path.join(d, "acg-add.tsv"), os.path.join(d, "meme-add.tsv"))
            with open(p, "wb") as f:
                f.write(old)


class RateLimitRetry(unittest.TestCase):
    def api(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        return B.NamesApi(d, False, COMMIT)

    def _http_err(self, code, retry_after=None):
        import email.message
        hdrs = email.message.Message()
        if retry_after is not None:
            hdrs["Retry-After"] = str(retry_after)
        return B.urllib.error.HTTPError("https://zh.wikipedia.org/w/api.php", code, "Too Many Requests", hdrs, io.BytesIO(b""))

    def test_http_429_and_503_sleep_retry_after_and_succeed(self):
        class Ok:
            def __init__(self, body):
                self.body = body

            def read(self):
                return self.body

        api = self.api()
        sleeps = []
        seq = [self._http_err(429, "19"), Ok(b'{"query": {"ok": 1}}')]
        with mock.patch.object(B.time, "sleep", side_effect=sleeps.append), \
                mock.patch.object(urllib.request, "urlopen", side_effect=seq) as op, \
                contextlib.redirect_stderr(io.StringIO()) as err:
            got = api.wiki(action="query", titles="a")
        self.assertEqual(got, {"query": {"ok": 1}})
        self.assertEqual(op.call_count, 2)
        self.assertIn(20, sleeps)
        self.assertIn("HTTP 429", err.getvalue())
        self.assertEqual(api.requests, 2)
        # Cached now: third call hits cache with 0 network calls
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("network")):
            self.assertEqual(api.wiki(action="query", titles="a"), {"query": {"ok": 1}})

    def test_retry_after_clamping_and_text_retry(self):
        class Ok:
            def __init__(self, body):
                self.body = body

            def read(self):
                return self.body

        api = self.api()
        sleeps = []
        seq = [self._http_err(503, "2"), self._http_err(429, "300"), self._http_err(429, None), Ok(b"a,b\n1,2\n")]
        with mock.patch.object(B.time, "sleep", side_effect=sleeps.append), \
                mock.patch.object(urllib.request, "urlopen", side_effect=seq), \
                contextlib.redirect_stderr(io.StringIO()):
            got = api.text("https://stats.moe.gov.tw/files/opendata/u1_new.csv")
        self.assertEqual(got, b"a,b\n1,2\n")
        for expected in (6, 121, 16):
            self.assertIn(expected, sleeps)

    def test_non_retryable_http_error_raises_immediately(self):
        api = self.api()
        with mock.patch.object(B.time, "sleep"), \
                mock.patch.object(urllib.request, "urlopen", side_effect=self._http_err(404)):
            with self.assertRaises(B.urllib.error.HTTPError):
                api.wiki(action="query", titles="missing")


class TwTitlesBatch(unittest.TestCase):
    def test_batch_reduces_parse_calls_handles_noteta_missing_and_follow_false(self):
        api = FakeApi()
        old_parse = dict(PARSE)
        titles = [f"詞條{i:02d}" for i in range(60)]
        for idx, t in enumerate(titles):
            PARSE[t] = (t, f"{t}顯示", 1000 + idx)
        try:
            memo = {}
            res = B.tw_titles_batch(api, titles + ["库邦", "不存在"], memo, follow=True)
            self.assertEqual(res["库邦"], ("酷澎", "库邦", 203))
            self.assertIsNone(res["不存在"])
            self.assertEqual(res["詞條00"], ("詞條00顯示", "詞條00", 1000))
            query_calls = [c for c in api.calls if c[0] == "query_titles"]
            parse_calls = [c for c in api.calls if c[0] == "parse"]
            self.assertEqual(len(query_calls), 2, "62 titles batched at 50/call -> 2 query calls")
            self.assertTrue(all(c[2] is True for c in query_calls))
            self.assertEqual(parse_calls, [("parse", "库邦")], "only NoteTA page falls back to action=parse")

            api.calls.clear()
            res2 = B.tw_titles_batch(api, ["台大", "政大"], memo, follow=False)
            self.assertEqual(res2["台大"], ("臺大", "台大", 403))
            self.assertEqual(res2["政大"], ("政大", "政大", 401))
            q2 = [c for c in api.calls if c[0] == "query_titles"]
            self.assertEqual(len(q2), 1)
            self.assertFalse(q2[0][2], "follow=False must not pass redirects=1")
        finally:
            PARSE.clear()
            PARSE.update(old_parse)

    def test_batch_noteta_live_then_offline_reproducible_and_continue(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)

        class Ok:
            def __init__(self, obj):
                self.body = json.dumps(obj, ensure_ascii=False).encode("utf-8")

            def read(self):
                return self.body

        def fake_open(req, timeout=120):
            url = req.full_url
            if "action=parse" in url:
                return Ok({"parse": {"title": "库邦", "revid": 203, "displaytitle": "酷澎"}})
            return Ok({
                "query": {
                    "pages": [
                        {"title": "一般詞", "pageid": 10, "revisions": [{"revid": 10}], "varianttitles": {"zh-tw": "一般詞"}},
                        {"title": "库邦", "pageid": 203, "revisions": [{"revid": 203}], "varianttitles": {"zh-tw": "庫邦"}, "templates": [{"ns": 10, "title": "Template:NoteTA"}]},
                    ]
                }
            })

        live = B.NamesApi(d, offline=False, commit=COMMIT)
        with mock.patch.object(B.time, "sleep"), mock.patch.object(urllib.request, "urlopen", side_effect=fake_open):
            got_live = B.tw_titles_batch(live, ["一般詞", "库邦"], {}, follow=True)
        self.assertEqual(got_live, {"一般詞": ("一般詞", "一般詞", 10), "库邦": ("酷澎", "库邦", 203)})

        # Offline rerun on the exact same cache MUST hit 100% cache with 0 network calls even after NoteTA wrote a single-page parse cache file
        offline = B.NamesApi(d, offline=True, commit=COMMIT)
        with mock.patch.object(urllib.request, "urlopen", side_effect=AssertionError("network")):
            got_off = B.tw_titles_batch(offline, ["一般詞", "库邦"], {}, follow=True)
        self.assertEqual(got_off, got_live)

        # Test normalized + redirect chain + continuation merging templates across pages
        class ContApi:
            def __init__(self):
                self.parse_calls = []

            def wiki(self, **kw):
                if kw["action"] == "parse":
                    self.parse_calls.append(kw["page"])
                    return {"parse": {"title": "目標", "revid": 88, "displaytitle": "目標繁"}}
                if "tlcontinue" not in kw:
                    return {
                        "continue": {"tlcontinue": "1|Template:NoteTA", "continue": "||"},
                        "query": {
                            "normalized": [{"from": "a_b", "to": "A b"}],
                            "redirects": [{"from": "A b", "to": "目標"}],
                            "pages": [{"title": "目標", "pageid": 88, "revisions": [{"revid": 88}], "varianttitles": {"zh-tw": "目標舊"}}],
                        },
                    }
                return {
                    "query": {
                        "pages": [{"title": "目標", "pageid": 88, "templates": [{"ns": 10, "title": "Template:NoteTA"}]}]
                    }
                }

        capi = ContApi()
        memo2 = {}
        got2 = B.tw_titles_batch(capi, ["a_b"], memo2, follow=True)
        self.assertEqual(got2["a_b"], ("目標繁", "目標", 88))
        self.assertEqual(capi.parse_calls, ["a_b"])


class KeptC(unittest.TestCase):
    def test_kept_c_exempts_type_c_across_profiles_preserves_type_a_and_drops_unlisted_c(self):
        tmp = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, tmp, True)
        manual = os.path.join(tmp, "manual.tsv")
        readings = os.path.join(tmp, "readings.tsv")
        collisions = os.path.join(tmp, "collisions.tsv")
        acg = os.path.join(tmp, "acg.tsv")
        kept_c = os.path.join(tmp, "kept-c.tsv")
        # 甲甲 and 乙乙 share reading ㄍㄨㄥˋ ㄔㄚˊ (displaces existing 供茶); 丙丙 shares ㄎㄞˇ ㄨㄛˋ (displaces 凱臥, NOT in kept-c)
        put(manual, "甲甲\t備註\tㄍㄨㄥˋ ㄔㄚˊ\n乙乙\t備註\tㄍㄨㄥˋ ㄔㄚˊ\n丙丙\t備註\tㄎㄞˇ ㄨㄛˋ\n")
        put(kept_c, "# 讀音\t保留\t被擠下\nㄍㄨㄥˋ ㄔㄚˊ\t甲甲\t供茶\n")
        for p in (readings, collisions, acg):
            put(p, "")

        # Real detect_collisions uses chat & formal: make 甲甲 type (c) in BOTH chat & formal, 乙乙 type (a) on same reading, 丙丙 type (c)
        def dec(pairs, profile, packs_dir=None):
            if not packs_dir:
                return [{"ㄍㄨㄥˋ ㄔㄚˊ": "供茶", "ㄎㄞˇ ㄨㄛˋ": "凱臥"}.get(" ".join(s), w) for w, s in pairs]
            return ["甲甲" if " ".join(s) == "ㄍㄨㄥˋ ㄔㄚˊ" else w for w, s in pairs]

        with tiny_simplified():
            files, manifest, col, unread, ldrop, check = B.build(
                FakeApi(), COMMIT, manual_tsv=manual, readings_tsv=readings, collisions_tsv=collisions,
                have={"供茶", "凱臥"}, decode=dec, decode_acg=dec, acg_add=acg,
                readings=fake_readings(), nsi_categories=[], wiki_categories=[], moe_files={},
                creators_tsv=None, stores_tsv=None, schools_tsv=None, kept_c_tsv=kept_c,
            )
        words = {l.split("\t")[1] for l in files["names-add.tsv"].splitlines()}
        self.assertIn("甲甲", words, "exempted by kept-c")
        self.assertNotIn("丙丙", words, "unlisted type (c) is still dropped")
        self.assertEqual([x[1] for x in ldrop], ["丙丙"])
        self.assertEqual(manifest["dropped"]["type_c_dropped"], 1)
        self.assertEqual(manifest["kept_c"], 1, "counts distinct (reading, word) pairs, not chat+formal rows")
        self.assertIn("ㄍㄨㄥˋ ㄔㄚˊ", col, "type (a) on the same reading must still be reported")
        self.assertTrue(all(e[0] == "乙乙" and e[1] == "a" for e in col["ㄍㄨㄥˋ ㄔㄚˊ"]))

    def test_read_kept_c_rejects_malformed_and_duplicate_rows(self):
        d = tempfile.mkdtemp()
        self.addCleanup(__import__("shutil").rmtree, d, True)
        self.assertEqual(B.read_kept_c(None), set())
        self.assertEqual(B.read_kept_c(os.path.join(d, "absent.tsv")), set())
        bad_cases = {
            "wrong columns": "ㄍㄨㄥˋ ㄔㄚˊ\t甲甲\n",
            "hyphenated reading": "ㄍㄨㄥˋ-ㄔㄚˊ\t甲甲\t供茶\n",
            "wrong syllable count": "ㄍㄨㄥˋ\t甲甲\t供茶\n",
            "non-han word": "ㄍㄨㄥˋ ㄔㄚˊ\tAB\t供茶\n",
            "empty displaced": "ㄍㄨㄥˋ ㄔㄚˊ\t甲甲\t \n",
            "duplicate": "ㄍㄨㄥˋ ㄔㄚˊ\t甲甲\t供茶\nㄍㄨㄥˋ ㄔㄚˊ\t甲甲\t共查\n",
        }
        for label, text in bad_cases.items():
            p = os.path.join(d, "bad.tsv")
            put(p, text)
            with self.subTest(label), self.assertRaises(SystemExit) as cm:
                B.read_kept_c(p)
            self.assertIn(p, str(cm.exception))


if __name__ == "__main__":
    unittest.main()
