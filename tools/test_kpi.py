"""Tests for tools/kpi.py (docs/spec/evaluation.md §8.3). Run: python3 -m unittest tools/test_kpi.py (from the repo root).
Synthetic JSON in temp dirs and fake CLI scripts; no builds, no real models, no private data."""
import argparse, contextlib, hashlib, io, json, os, subprocess, sys, tempfile, types, unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench  # noqa: E402
import kpi  # noqa: E402

H1, H2 = "1" * 64, "2" * 64


def acc(top1, n=100):
    return {"n": n, "top1": top1}


def v2_version(version, top1=80, vs_prev=None, speed=None, lytune=None):
    r = {"version": version, "accuracy": {"discordtune/chat": acc(top1)}}
    if lytune is not None:
        r["accuracy"]["lytune/formal"] = acc(lytune, 50)
    if vs_prev is not None:
        r["vs_prev"] = {"discordtune/chat": vs_prev}
    if speed is not None:
        r["speed"] = speed
    return r


def v2_file(date, versions, h=H1, load=(0.5, 0.5)):
    return {"date": date, "sets": {"discordtune": {"sha256": h, "private": True}, "lytune": {"sha256": H1, "private": False}},
            "versions": versions, "env": {"load_avg_start": load[0], "load_avg_end": load[1]}}


SPEED = {"p95_us": 6822.2, "rss_mb": 426.4, "rerank_p95_ms": 23.4}


class Tmp(unittest.TestCase):
    def setUp(self):
        self._td = tempfile.TemporaryDirectory()
        self.td = self._td.name
        self.addCleanup(self._td.cleanup)
        self.res, self.kp = os.path.join(self.td, "results"), os.path.join(self.td, "kpi")
        os.makedirs(self.res)
        os.makedirs(self.kp)

    def put(self, d, name, data):
        with open(os.path.join(d, name), "w", encoding="utf-8") as f:
            json.dump(data, f, ensure_ascii=False)

    def table(self):
        """-> {version: {column title (before <br>) or title+<br>+detail: cell}}"""
        lines = [l for l in kpi.render(self.res, self.kp).split("\n") if l.startswith("| ")]
        head = [c.strip() for c in lines[0].strip("|").split(" | ")]
        return head, {r[0]: dict(zip(head[1:], r[1:])) for r in ([c.strip() for c in l.strip("|").split(" | ")] for l in lines[1:])}

    def col(self, rows, prefix):
        """cells of the version rows in the one column whose header starts with `prefix`"""
        k = [h for h in next(iter(rows.values())) if h.startswith(prefix)]
        self.assertEqual(len(k), 1, k)
        return {v: r[k[0]] for v, r in rows.items()}


class TableRules(Tmp):
    def test_version_comes_from_the_file_where_it_is_the_newer_side(self):
        # v0.4.1 is the older side of file A (top1 70) and the newer side of file B (top1 90): the table must say 90
        self.put(self.res, "v2-A.json", v2_file("2026-10-01", [v2_version("v0.4.1", 70), v2_version("v0.4.2", 75, {"fixed": 1, "broken": 1})]))
        self.put(self.res, "v2-B.json", v2_file("2026-10-02", [v2_version("v0.4.0", 60), v2_version("v0.4.1", 90, {"fixed": 1, "broken": 1})]))
        _, rows = self.table()
        c = self.col(rows, "discordtune 聊天 top1")
        self.assertTrue(c["v0.4.1"].startswith("90.00%"), c)
        self.assertTrue(c["v0.4.2"].startswith("75.00%"), c)
        self.assertTrue(c["v0.4.0"].startswith("60.00%"), c)  # only on an older side: its one file

    def test_error_ratio_is_broken_over_fixed_and_dash_without_fixed(self):
        self.put(self.res, "v2-A.json", v2_file("2026-10-01", [v2_version("v0.4.0"), v2_version("v0.4.1", vs_prev={"fixed": 4, "broken": 1})]))
        self.put(self.res, "v2-B.json", v2_file("2026-10-02", [v2_version("v0.4.1"), v2_version("v0.4.2", vs_prev={"fixed": 0, "broken": 3})]))
        self.put(self.res, "v2-C.json", v2_file("2026-10-03", [v2_version("v0.4.2"), v2_version("v0.4.3", vs_prev={"error": "x"})]))
        _, rows = self.table()
        c = self.col(rows, "error ratio")
        self.assertEqual(c["v0.4.1"], "0.25（1/4）")  # broken / fixed, not fixed / broken
        self.assertEqual(c["v0.4.2"], "—")  # nothing fixed
        self.assertEqual(c["v0.4.3"], "—")  # the cell has no counts
        self.assertEqual(c["v0.4.0"], "—")  # no previous version

    def test_speed_only_when_load_is_low_at_the_start(self):
        for name, load, shown in (("a", (2.0, 0.5), True), ("b", (2.01, 0.5), False), ("c", (0.5, 4.25), True), ("d", (37.52, 31.4), False)):
            self.put(self.res, f"v2-{name}.json", v2_file("2026-10-01", [v2_version("v0." + name, speed=SPEED)], load=load))
        _, rows = self.table()
        c = self.col(rows, "速度與記憶體")
        self.assertIn("RSS 426 MB", c["v0.a"])  # exactly 2.0 at the start still counts
        self.assertEqual(c["v0.b"], "—（負載 2.01）")  # two decimals: 2.01 is not shown as the threshold itself
        self.assertIn("RSS 426 MB", c["v0.c"])  # a high load at the end (bench's own accuracy cells) does not count against it
        self.assertEqual(c["v0.d"], "—（負載 37.52）")  # the start's load is the one shown

    def window_file(self, name, tm=(False, False), after=4.25, start=0.5, before=3.0, keys=("speed_tm_before", "speed_tm_after")):
        """A result that recorded the machine's state around the speed measurement (bench.speed_window)."""
        d = v2_file("2026-11-20", [v2_version("v0." + name, speed=SPEED)], load=(start, 9.0))
        d["env"].update({"speed_load_before": before, "speed_load_after": after})
        d["env"].update({k: v for k, v in zip(("speed_tm_before", "speed_tm_after"), tm) if k in keys})
        self.put(self.res, f"v2-{name}.json", d)

    def test_speed_by_the_window_around_the_speed_measurement(self):
        # docs/spec/evaluation.md §8.2's table, one row each; the load at the start of the run is not looked at (37.5 here)
        self.window_file("a", tm=(False, False), after=5.0, start=37.5)          # exactly the limit still counts
        self.window_file("b", tm=(False, False), after=5.01)
        self.window_file("c", tm=(True, False))                                 # backing up before
        self.window_file("d", tm=(False, True))                                 # backing up after
        self.window_file("e", tm=(True, False), after=9.99)                     # a backup comes first as the reason
        self.window_file("f", tm=(None, False))                                 # unknown: the numbers, with the note
        self.window_file("g", tm=(False, None), after=6.0)                      # unknown and over the limit: the load is the reason
        self.window_file("h", keys=())                                          # no Time Machine fields at all: unknown
        self.window_file("i", tm=(None, True))
        self.window_file("j", tm=(False, False), before=40.0)                   # the load before is recorded, not judged
        _, rows = self.table()
        c = self.col(rows, "速度與記憶體")
        numbers = "按鍵 p95 6.82 ms／重排 p95 23.4 ms／RSS 426 MB"
        self.assertEqual(c["v0.a"], numbers)
        self.assertEqual(c["v0.b"], "—（速度段後負載 5.01）")
        self.assertEqual(c["v0.c"], "—（備份中）")
        self.assertEqual(c["v0.d"], "—（備份中）")
        self.assertEqual(c["v0.e"], "—（備份中）")
        self.assertEqual(c["v0.f"], numbers + "（備份狀態未知）")
        self.assertEqual(c["v0.g"], "—（速度段後負載 6.00）")
        self.assertEqual(c["v0.h"], numbers + "（備份狀態未知）")
        self.assertEqual(c["v0.i"], "—（備份中）")
        self.assertEqual(c["v0.j"], numbers)

    def test_a_result_without_the_window_fields_keeps_the_start_rule(self):
        d = v2_file("2026-10-01", [v2_version("v0.a", speed=SPEED)], load=(2.01, 0.5))
        d["env"].update({"speed_tm_before": False, "speed_tm_after": False, "speed_load_before": 0.1})   # not the field that selects the rule
        self.put(self.res, "v2-a.json", d)
        _, rows = self.table()
        self.assertEqual(self.col(rows, "速度與記憶體")["v0.a"], "—（負載 2.01）")

    def test_speed_columns_split_per_machine(self):
        for name, machine in (("a", "Mac17,3"), ("b", "gcp-c4d")):
            d = v2_file("2026-10-01", [v2_version("v0." + name, speed=SPEED)])
            d["env"]["machine"] = machine
            self.put(self.res, f"v2-{name}.json", d)
        head, rows = self.table()
        cols = [h for h in head if h.startswith("速度與記憶體")]
        self.assertEqual(len(cols), 2, head)
        a, b = (next(h for h in cols if m in h) for m in ("Mac17,3", "gcp-c4d"))
        self.assertEqual((rows["v0.b"][a], rows["v0.a"][b]), ("—", "—"))
        self.assertIn("RSS", rows["v0.a"][a])

    def test_version_without_replay_gets_dashes_not_an_error(self):
        self.put(self.res, "v2-A.json", v2_file("2026-10-01", [v2_version("v0.4.0")]))
        self.put(self.kp, "v0.4.0.json", {"version": "v0.4.0"})  # a kpi file without a replay field
        _, rows = self.table()
        for p in ("錯字回報重播 top1", "錯字回報重播 學習開改壞", "按鍵分數 KySS（dev302", "按鍵分數 KySS（錯字", "顯示後被改掉", "保留集口語", "保留集新聞", "wikitune-clean"):
            self.assertEqual(self.col(rows, p), {"v0.4.0": "—"}, p)

    def test_split_columns_when_v2_set_hashes_differ(self):
        self.put(self.res, "v2-A.json", v2_file("2026-10-01", [v2_version("v0.4.0", 60), v2_version("v0.4.1", 70, {"fixed": 1, "broken": 1})], h=H1))
        self.put(self.res, "v2-B.json", v2_file("2026-10-02", [v2_version("v0.4.1"), v2_version("v0.4.2", 80, {"fixed": 1, "broken": 1})], h=H2))
        head, rows = self.table()
        cols = [h for h in head if h.startswith("discordtune 聊天 top1")]
        self.assertEqual(len(cols), 2, head)
        self.assertTrue(any("#11111111" in h for h in cols) and any("#22222222" in h for h in cols))
        a = next(h for h in cols if "#11111111" in h)
        b = next(h for h in cols if "#22222222" in h)
        self.assertEqual((rows["v0.4.1"][a][:6], rows["v0.4.1"][b]), ("70.00%", "—"))  # a number never sits in the other set's column
        self.assertEqual((rows["v0.4.2"][a], rows["v0.4.2"][b][:6]), ("—", "80.00%"))

    def test_split_columns_when_kpi_rows_hashes_differ(self):
        def replay(h, k):
            blk = {"rows_sha256": h, "n": 10, "off": {"top1": k, "kyss": 0.9, "rewrites": 1}}
            return {"replay": {"user-reported": {**blk, "learn_broken": 2}, "dev302": blk}, "wikitune_clean": {"n": 20, "top1": k, "rows_sha256": h}}
        self.put(self.kp, "v0.4.6.json", replay(H1, 5))
        self.put(self.kp, "v0.4.7.json", replay(H2, 6))
        head, rows = self.table()
        for p, n in (("錯字回報重播 top1", 2), ("錯字回報重播 學習開改壞", 2), ("按鍵分數 KySS（dev302", 2), ("顯示後被改掉", 2), ("wikitune-clean", 2)):
            cols = [h for h in head if h.startswith(p)]
            self.assertEqual(len(cols), n, (p, head))
            ca, cb = (next(h for h in cols if x in h) for x in ("#11111111", "#22222222"))
            self.assertEqual((rows["v0.4.6"][cb], rows["v0.4.7"][ca]), ("—", "—"), p)
            self.assertNotEqual(rows["v0.4.6"][ca], "—", p)
            self.assertNotEqual(rows["v0.4.7"][cb], "—", p)

    def test_replay_cells(self):
        blk = {"rows_sha256": H1, "n": 80, "off": {"top1": 50, "kyss": 0.91234, "rewrites": 4}, "learn_broken": 3, "learn_fixed": 1}
        self.put(self.kp, "v0.4.7.json", {"replay": {"user-reported": blk, "dev302": {**blk, "n": 302}}})
        _, rows = self.table()
        self.assertEqual(self.col(rows, "錯字回報重播 top1")["v0.4.7"], "62.50%（50/80）")
        self.assertEqual(self.col(rows, "錯字回報重播 學習開改壞")["v0.4.7"], "3")
        self.assertEqual(self.col(rows, "按鍵分數 KySS（錯字")["v0.4.7"], "0.9123")
        self.assertEqual(self.col(rows, "顯示後被改掉")["v0.4.7"], "1.3 次／百列（4/302）")  # dev302 rewrites per 100 rows, a count not a share of rows

    def test_holdout_halves_from_kpi_json(self):
        self.put(self.kp, "v0.4.7.json", {"holdout_talk_chat": {"n": 150, "top1": 120, "fixed": 3, "broken": 1, "p": 0.6, "rows_sha256": H1},
                                          "holdout_news_formal": {"n": 150, "top1": 135, "fixed": 2, "broken": 0, "p": 0.5, "rows_sha256": H1}})
        head, rows = self.table()
        self.assertEqual(self.col(rows, "保留集口語半邊（聊天）")["v0.4.7"], "80.00%（120/150）")
        self.assertEqual(self.col(rows, "保留集新聞半邊（書面）")["v0.4.7"], "90.00%（135/150）")

    def test_holdout_columns_split_by_rows_hash_even_with_equal_n(self):
        for v, h in (("v0.4.7", H1), ("v0.4.8", H2)):  # two shards, both 150 rows
            self.put(self.kp, v + ".json", {"holdout_talk_chat": {"n": 150, "top1": 120, "rows_sha256": h}, "holdout_news_formal": {"n": 150, "top1": 135, "rows_sha256": h}})
        head, rows = self.table()
        for p in ("保留集口語半邊", "保留集新聞半邊"):
            cols = [h for h in head if h.startswith(p)]
            self.assertEqual(len(cols), 2, head)
            a, b = (next(h for h in cols if x in h) for x in ("#11111111", "#22222222"))
            self.assertEqual((rows["v0.4.7"][a] != "—", rows["v0.4.7"][b], rows["v0.4.8"][a], rows["v0.4.8"][b] != "—"), (True, "—", "—", True), p)

    def test_news_half_from_a_private_file_gets_its_own_column(self):
        # the news half moved from eval/holdout/news.txt to a private rows file (docs/spec/evaluation.md §5.1): the talk half keeps its hash, the news half's changes
        self.put(self.kp, "v0.5.0.json", {"holdout_talk_chat": {"n": 150, "top1": 120, "rows_sha256": H1}, "holdout_news_formal": {"n": 150, "top1": 135, "rows_sha256": H1}})
        self.put(self.kp, "v0.6.0.json", {"holdout_talk_chat": {"n": 150, "top1": 121, "rows_sha256": H1}, "holdout_news_formal": {"n": 150, "top1": 130, "rows_sha256": H2}})
        head, rows = self.table()
        self.assertEqual(len([h for h in head if h.startswith("保留集口語半邊")]), 1, head)
        cols = [h for h in head if h.startswith("保留集新聞半邊")]
        self.assertEqual(len(cols), 2, head)
        a, b = (next(h for h in cols if x in h) for x in ("#11111111", "#22222222"))
        self.assertEqual((rows["v0.5.0"][a] != "—", rows["v0.5.0"][b], rows["v0.6.0"][a], rows["v0.6.0"][b] != "—"), (True, "—", "—", True))

    def test_table_is_byte_identical_across_runs(self):
        for i, h in enumerate((H1, H2, "3" * 64)):  # several column groups, so an unordered iteration would show
            self.put(self.res, f"v2-{i}.json", v2_file(f"2026-10-0{i + 1}", [v2_version(f"v0.4.{i}"), v2_version(f"v0.4.{i + 1}", 70, {"fixed": 2, "broken": 1}, SPEED)], h=h))
            self.put(self.kp, f"v0.4.{i}.json", {"wikitune_clean": {"n": 5, "top1": 4, "rows_sha256": h}})
        outs, jsons = [], []
        for seed in ("1", "2", "3"):  # different string-hash seeds: any set/dict-of-str ordering leaking into the output changes it
            out, js = os.path.join(self.td, f"kpi{seed}.md"), os.path.join(self.td, f"kpi{seed}.json")
            subprocess.run([sys.executable, kpi.__file__, "table", "--results", self.res, "--kpi", self.kp, "--out", out, "--json", js], check=True,
                           env={**os.environ, "PYTHONHASHSEED": seed, "PYTHONDONTWRITEBYTECODE": "1"})
            outs.append(open(out, "rb").read())
            jsons.append(open(js, "rb").read())
        self.assertTrue(outs[0] == outs[1] == outs[2])
        self.assertTrue(jsons[0] == jsons[1] == jsons[2])
        self.assertGreater(len(outs[0]), 500)
        self.assertGreater(len(jsons[0]), 100)


class SiteData(Tmp):
    """`table` also writes the public-set part of the same data to site/data/kpi.json (docs/spec/evaluation.md §8.4)."""

    PRIVATE = ("discordtune", "wikitune", "lytune", "holdout_news", "news", "error_ratio", "wikitune_clean")

    def setUp(self):
        super().setUp()
        replay = {"user-reported": {"rows_sha256": H1, "n": 80, "off": {"top1": 70, "kyss": 0.9722, "rewrites": 78, "picks_per100": 2.11, "tag": "t", "guard_rows": 1},
                                    "on": {"top1": 71, "kyss": 0.9763, "rewrites": 78, "picks_per100": 1.94}, "learn_fixed": 1, "learn_broken": 0},
                  "dev302": {"rows_sha256": H2, "n": 302, "off": {"top1": 280, "kyss": 0.9852, "rewrites": 265, "picks_per100": 1.13}}}
        self.put(self.res, "v2-a.json", v2_file("2026-10-13", [v2_version("v0.5.0"), v2_version("v0.6.0", 82, {"fixed": 3, "broken": 1}, SPEED, lytune=60)], load=(0.5, 4.25)))   # busy only at the end: still counts
        self.put(self.res, "v2-b.json", v2_file("2026-10-20", [v2_version("v0.6.0"), v2_version("v0.6.1", 83, {"fixed": 2, "broken": 0}, SPEED)], load=(3.0, 0.5)))
        self.put(self.kp, "v0.6.0.json", {"replay": replay, "holdout_talk_chat": {"n": 150, "top1": 124, "rows_sha256": H1, "fixed": 0, "broken": 0, "p": 1.0},
                                           "holdout_news_formal": {"n": 150, "top1": 128, "rows_sha256": H2}, "wikitune_clean": {"n": 5, "top1": 4, "rows_sha256": H2}})
        self.put(self.kp, "v0.6.1.json", {"holdout_news_formal": {"n": 150, "top1": 128, "rows_sha256": H2}})
        self.js = os.path.join(self.td, "site", "kpi.json")   # the directory does not exist yet: table creates it

    def table(self):
        out = os.path.join(self.td, "kpi.md")
        kpi.cmd_table(argparse.Namespace(results=self.res, kpi=self.kp, out=out, json=self.js))
        return open(out, "rb").read(), open(self.js, "rb").read()

    def test_public_numbers_only(self):
        md, raw = self.table()
        text, j = raw.decode(), json.loads(raw)
        for w in self.PRIVATE:
            self.assertNotIn(w, text, w)
        self.assertEqual([v["version"] for v in j["versions"]], ["v0.6.1", "v0.6.0", "v0.5.0"])   # the table's order, newest first
        v0 = next(v for v in j["versions"] if v["version"] == "v0.6.0")
        self.assertEqual(v0["replay"]["user-reported"], {"rows_sha256": H1, "n": 80, "learn_fixed": 1, "learn_broken": 0,
                                                         "off": {"top1": 70, "kyss": 0.9722, "rewrites": 78, "picks_per100": 2.11},
                                                         "on": {"top1": 71, "kyss": 0.9763, "rewrites": 78, "picks_per100": 1.94}})
        self.assertEqual(v0["holdout_talk_chat"], {"n": 150, "top1": 124, "rows_sha256": H1, "fixed": 0, "broken": 0, "p": 1.0})
        self.assertEqual(next(v for v in j["versions"] if v["version"] == "v0.5.0"), {"version": "v0.5.0"})   # no number, no key

    def test_speed_follows_the_tables_load_rule(self):
        md, raw = self.table()
        j = {v["version"]: v for v in json.loads(raw)["versions"]}
        self.assertEqual(j["v0.6.0"]["speed"], {"machine": None, "load_avg_start": 0.5, "idle": True, "p95_us": 6822.2, "rerank_p95_ms": 23.4, "rss_mb": 426.4})
        self.assertEqual(j["v0.6.1"]["speed"], {"machine": None, "load_avg_start": 3.0, "idle": False})   # busy at the start: no numbers
        self.assertIn("負載 3.00", md.decode())
        self.assertIn("按鍵 p95 6.82 ms", md.decode())

    def test_speed_rows_of_the_window_rule(self):
        def window(version, date, tm, after, before=3.0, both=True):
            d = v2_file(date, [v2_version("v0.6.1"), v2_version(version, 84, {"fixed": 1, "broken": 0}, SPEED)], load=(9.0, 9.0))
            d["env"].update({"speed_load_before": before, "speed_load_after": after})
            if both:
                d["env"].update({"speed_tm_before": tm[0], "speed_tm_after": tm[1]})
            self.put(self.res, f"v2-{version}.json", d)
        window("v0.7.0", "2026-11-01", (False, False), 4.25)
        window("v0.7.1", "2026-11-02", (False, True), 1.0)
        window("v0.7.2", "2026-11-03", (False, False), 5.5)
        window("v0.7.3", "2026-11-04", (None, False), 2.0)
        window("v0.7.4", "2026-11-05", None, 2.0, both=False)
        md, raw = self.table()
        j = {v["version"]: v for v in json.loads(raw)["versions"]}
        base = {"machine": None, "rule": "window", "speed_load_before": 3.0}
        numbers = {"p95_us": 6822.2, "rerank_p95_ms": 23.4, "rss_mb": 426.4}
        self.assertEqual(j["v0.7.0"]["speed"], {**base, "idle": True, "speed_load_after": 4.25, "speed_tm_before": False, "speed_tm_after": False, **numbers})
        self.assertEqual(j["v0.7.1"]["speed"], {**base, "idle": False, "speed_load_after": 1.0, "speed_tm_before": False, "speed_tm_after": True})
        self.assertEqual(j["v0.7.2"]["speed"], {**base, "idle": False, "speed_load_after": 5.5, "speed_tm_before": False, "speed_tm_after": False})
        self.assertEqual(j["v0.7.3"]["speed"], {**base, "idle": True, "speed_load_after": 2.0, "speed_tm_before": None, "speed_tm_after": False, **numbers})
        self.assertEqual(j["v0.7.4"]["speed"], {**base, "idle": True, "speed_load_after": 2.0, "speed_tm_before": None, "speed_tm_after": None, **numbers})
        # the rows of the start rule are as they always were: no `rule` key, the load at the start
        self.assertEqual(j["v0.6.0"]["speed"], {"machine": None, "load_avg_start": 0.5, "idle": True, **numbers})
        self.assertEqual(j["v0.6.1"]["speed"], {"machine": None, "load_avg_start": 3.0, "idle": False})
        text = md.decode()
        for cell in ("—（備份中）", "—（速度段後負載 5.50）", "MB（備份狀態未知）", "—（負載 3.00）"):
            self.assertIn(cell, text)

    def test_the_markdown_is_what_render_makes_of_the_same_files(self):
        md, _ = self.table()
        self.assertEqual(md.decode(), kpi.render(self.res, self.kp))

    def test_numbers_in_the_json_are_the_ones_in_the_markdown(self):
        md, raw = (x.decode() for x in self.table())
        v = next(v for v in json.loads(raw)["versions"] if v["version"] == "v0.6.0")
        self.assertIn(f"{v['replay']['dev302']['off']['kyss']:.4f}", md)
        self.assertIn(f"{v['holdout_talk_chat']['top1']}/{v['holdout_talk_chat']['n']}", md)
        self.assertIn(f"{v['replay']['user-reported']['off']['top1']}/{v['replay']['user-reported']['n']}", md)

    def test_the_full_table_goes_to_shanjie_tables_or_nowhere(self):
        args = lambda out: argparse.Namespace(results=self.res, kpi=self.kp, out=out, json=self.js)
        err = io.StringIO()
        with mock.patch.dict(os.environ), contextlib.redirect_stderr(err):
            os.environ.pop("SHANJIE_TABLES", None)
            kpi.cmd_table(args(None))
        self.assertTrue(os.path.isfile(self.js))
        self.assertIn("kpi.md not written", err.getvalue())
        self.assertFalse(any(f.endswith(".md") for _, _, fs in os.walk(self.td) for f in fs))
        d = os.path.join(self.td, "tables")
        with mock.patch.dict(os.environ, {"SHANJIE_TABLES": d}):
            kpi.cmd_table(args(None))
        self.assertEqual(open(os.path.join(d, "kpi.md"), encoding="utf-8").read(), kpi.render(self.res, self.kp))

    def test_a_path_inside_the_repository_is_refused_before_anything_is_written(self):
        out = os.path.join(bench.ROOT, "docs", "kpi-refused-by-test.md")   # inside the repository, never a real file
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit) as cm:
            kpi.cmd_table(argparse.Namespace(results=self.res, kpi=self.kp, out=out, json=self.js))
        self.assertEqual(cm.exception.code, 1)
        self.assertIn("inside this repository", err.getvalue())
        self.assertFalse(os.path.exists(self.js) or os.path.exists(out))


# ---------- replay ----------
SPEC = bench.VERSIONS2["v0.4.3"]  # bigram + classes + tinylm


def make_root(td, names=("bigram.sjlm", "classes.sjc", "tinylm.sjtl")):  # (a version that ships the colloquial table adds "colloquial.sjlm")
    root = os.path.join(td, "root")
    os.makedirs(os.path.join(root, "data/lm"))
    for n in names:
        body = n.encode()
        open(os.path.join(root, "data/lm", n), "wb").write(body)
        open(os.path.join(root, "data", n + ".sha256"), "w").write(hashlib.sha256(body).hexdigest() + "  " + n + "\n")
    return root


class WikituneThreads(unittest.TestCase):
    """kpi run is sent to remote machines that must be filled: the wikitune-clean cell passes --threads <usable cores>, except to a
    CLI that predates the flag."""

    def cmd_for(self, takes_threads):
        seen = []
        v = types.SimpleNamespace(dir="/x")
        with mock.patch.object(kpi, "usable_cores", return_value=16), \
             mock.patch.object(kpi, "cli_takes_threads", return_value=takes_threads), \
             mock.patch.object(bench, "cell_cmd", return_value=["cli"]), \
             mock.patch.object(bench, "sh", side_effect=lambda cmd, **kw: seen.append(cmd) or ""), \
             mock.patch.object(bench, "parse_summary", side_effect=RuntimeError("stop after the command")):
            with self.assertRaises(RuntimeError):
                kpi.wikitune_cell(v, "rows", "rowstats")
        return seen

    def test_the_cell_decodes_on_every_usable_core(self):
        self.assertEqual(self.cmd_for(True), [["cli", "--threads", "16"]])

    def test_an_old_cli_gets_no_threads_flag(self):
        self.assertEqual(self.cmd_for(False), [["cli"]])

    def test_usable_cores_follows_the_affinity_mask(self):
        if not hasattr(os, "sched_getaffinity"):
            self.skipTest("no sched_getaffinity on this platform")
        with mock.patch.object(os, "sched_getaffinity", return_value={0, 1, 2}):
            self.assertEqual(kpi.usable_cores(), 3)

    def test_cli_takes_threads_reads_the_exported_source(self):
        with tempfile.TemporaryDirectory() as d:
            os.makedirs(os.path.join(d, "cli/src"))
            with open(os.path.join(d, "cli/src/main.rs"), "w") as f:
                f.write('match a { "--threads" => {} }')
            self.assertTrue(kpi.cli_takes_threads(d))
            with open(os.path.join(d, "cli/src/main.rs"), "w") as f:
                f.write('match a { "--lm" => {} }')
            self.assertFalse(kpi.cli_takes_threads(d))
        self.assertFalse(kpi.cli_takes_threads("/nonexistent"))


class ReplayModels(Tmp):
    def test_matching_models_pass(self):
        root = make_root(self.td)
        self.assertEqual(set(kpi.check_models(root, SPEC)), {"bigram.sjlm", "classes.sjc", "tinylm.sjtl"})

    def test_the_colloquial_table_is_a_model_only_for_a_version_that_ships_it(self):
        root = make_root(self.td, ("bigram.sjlm", "classes.sjc", "tinylm.sjtl", "colloquial.sjlm"))
        self.assertEqual(set(kpi.check_models(root, dict(SPEC, colloquial=True))), {"bigram.sjlm", "classes.sjc", "tinylm.sjtl", "colloquial.sjlm"})
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("colloquial.sjlm", err.getvalue())

    def test_the_chat_trigram_table_is_a_model_only_for_a_version_that_ships_it(self):
        """docs/spec/decoder.md §3.6: `"tri_chat"` adds trigram-chat.sjt3 next to trigram.sjt3, and the replay's models line lists it right after trigram.sjt3."""
        names = ("bigram.sjlm", "classes.sjc", "kn.sjkn", "trigram.sjt3", "trigram-chat.sjt3", "tinylm.sjtl")
        root = make_root(self.td, names)
        spec = dict(SPEC, kn=True, tri=True, tri_chat=True)
        models = kpi.check_models(root, spec)
        self.assertEqual(set(models), set(names))
        h = lambda n: hashlib.sha256(n.encode()).hexdigest()[:8]
        self.assertEqual(kpi.models_line(models), f"models: bigram.sjlm:{h('bigram.sjlm')} classes.sjc:{h('classes.sjc')} kn.sjkn:{h('kn.sjkn')} "
                         f"trigram.sjt3:{h('trigram.sjt3')} trigram-chat.sjt3:{h('trigram-chat.sjt3')} tinylm.sjtl:{h('tinylm.sjtl')}")
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, dict(spec, tri_chat=False))
        self.assertIn("trigram-chat.sjt3", err.getvalue())

    def test_hash_mismatch_fails(self):
        root = make_root(self.td)
        open(os.path.join(root, "data/lm/classes.sjc"), "wb").write(b"changed")
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("classes.sjc", err.getvalue())

    def test_extra_model_file_fails(self):
        root = make_root(self.td, ("bigram.sjlm", "classes.sjc", "tinylm.sjtl", "kn.sjkn"))  # v0.4.3 does not ship kn.sjkn
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("kn.sjkn", err.getvalue())

    def test_unshipped_model_extension_fails_even_with_a_sha256_file(self):
        root = make_root(self.td, ("bigram.sjlm", "classes.sjc", "tinylm.sjtl", "extra.sjtl"))
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("extra.sjtl", err.getvalue())

    def test_listed_non_model_file_passes_and_stays_out_of_models(self):
        """data/lm/colloquial-attribution.tsv (tracked by data/colloquial-attribution.tsv.sha256) is allowed and does not enter the returned models dict."""
        root = make_root(self.td, ("bigram.sjlm", "classes.sjc", "tinylm.sjtl", "colloquial.sjlm"))
        body = b"source\tcount\n"
        with open(os.path.join(root, "data/lm/colloquial-attribution.tsv"), "wb") as f:
            f.write(body)
        with open(os.path.join(root, "data/colloquial-attribution.tsv.sha256"), "w", encoding="utf-8") as f:
            f.write(hashlib.sha256(body).hexdigest() + "  data/lm/colloquial-attribution.tsv\n")
        models = kpi.check_models(root, dict(SPEC, colloquial=True))
        self.assertEqual(set(models), {"bigram.sjlm", "classes.sjc", "tinylm.sjtl", "colloquial.sjlm"})
        self.assertNotIn("colloquial-attribution.tsv", models)

    def test_listed_non_model_file_with_wrong_hash_fails(self):
        root = make_root(self.td)
        with open(os.path.join(root, "data/lm/colloquial-attribution.tsv"), "wb") as f:
            f.write(b"changed")
        with open(os.path.join(root, "data/colloquial-attribution.tsv.sha256"), "w", encoding="utf-8") as f:
            f.write(hashlib.sha256(b"expected").hexdigest() + "  data/lm/colloquial-attribution.tsv\n")
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("data/lm/colloquial-attribution.tsv does not match data/colloquial-attribution.tsv.sha256", err.getvalue())

    def test_unlisted_extra_non_model_file_fails(self):
        root = make_root(self.td)
        # No data/<name>.sha256 at all: refused.
        stray = os.path.join(root, "data/lm/notes.tsv")
        with open(stray, "wb") as f:
            f.write(b"stray")
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("notes.tsv", err.getvalue())
        # A .sha256 file pointing outside data/lm/ does not whitelist data/lm/notes.tsv.
        with open(os.path.join(root, "data/notes.tsv.sha256"), "w", encoding="utf-8") as f:
            f.write(hashlib.sha256(b"stray").hexdigest() + "  data/other/notes.tsv\n")
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("notes.tsv", err.getvalue())
        os.remove(stray)
        # A subdirectory in data/lm/ is refused even if a .sha256 file shares its name.
        os.mkdir(os.path.join(root, "data/lm/notes.tsv"))
        with open(os.path.join(root, "data/notes.tsv.sha256"), "w", encoding="utf-8") as f:
            f.write(hashlib.sha256(b"").hexdigest() + "  data/lm/notes.tsv\n")
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("notes.tsv", err.getvalue())

    def test_missing_model_file_fails(self):
        root = make_root(self.td)
        os.remove(os.path.join(root, "data/lm/tinylm.sjtl"))  # its data/tinylm.sjtl.sha256 is there: the model file itself is missing
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("data/lm/tinylm.sjtl is missing", err.getvalue())

    def test_missing_hash_file_fails_clearly(self):
        root = make_root(self.td)
        os.remove(os.path.join(root, "data/tinylm.sjtl.sha256"))
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
            kpi.check_models(root, SPEC)
        self.assertIn("data/tinylm.sjtl.sha256 is missing", err.getvalue())


def git(root, *a):
    return subprocess.run(["git", "-C", root, "-c", "user.name=t", "-c", "user.email=t@t", *a], check=True, capture_output=True, text=True).stdout.strip()


class ReplayGit(Tmp):
    def setUp(self):
        super().setUp()
        self.repo = os.path.join(self.td, "repo")
        os.makedirs(self.repo)
        git(self.repo, "init", "-q")
        open(os.path.join(self.repo, "a.txt"), "w").write("1")
        git(self.repo, "add", "a.txt")
        git(self.repo, "commit", "-q", "-m", "one")
        self.first = git(self.repo, "rev-parse", "HEAD")

    def head(self, version="v9.9.9"):
        with contextlib.redirect_stderr(io.StringIO()):
            return kpi.git_clean_head(self.repo, version)

    def test_clean_tree_returns_head(self):
        self.assertEqual(self.head(), self.first)

    def test_untracked_results_do_not_block(self):  # what bench.py / kpi.py run write beside the checkout's tracked files
        os.makedirs(os.path.join(self.repo, "eval/bench/kpi"))
        open(os.path.join(self.repo, "eval/bench/kpi/v9.9.9.json"), "w").write("{}")
        self.assertEqual(self.head(), self.first)

    def test_this_versions_tracked_kpi_file_does_not_block(self):  # kpi.py run rewrote it after it was committed
        os.makedirs(os.path.join(self.repo, "eval/bench/kpi"))
        for v in ("v9.9.9", "v9.9.8"):
            open(os.path.join(self.repo, f"eval/bench/kpi/{v}.json"), "w").write("{}")
        git(self.repo, "add", "eval")
        git(self.repo, "commit", "-q", "-m", "kpi")
        head = git(self.repo, "rev-parse", "HEAD")
        open(os.path.join(self.repo, "eval/bench/kpi/v9.9.9.json"), "w").write('{"wikitune_clean": {}}')
        self.assertEqual(self.head(), head)
        open(os.path.join(self.repo, "eval/bench/kpi/v9.9.8.json"), "w").write('{"x": 1}')
        with self.assertRaises(SystemExit):
            self.head()  # another version's file is a tracked change like any other

    def test_tracked_change_blocks(self):
        open(os.path.join(self.repo, "a.txt"), "w").write("2")
        with self.assertRaises(SystemExit):
            self.head()

    def test_existing_tag_must_be_head(self):
        git(self.repo, "tag", "v9.9.9")
        self.assertEqual(self.head(), self.first)  # tag at HEAD: fine
        open(os.path.join(self.repo, "a.txt"), "w").write("2")
        git(self.repo, "commit", "-q", "-am", "two")
        with self.assertRaises(SystemExit):
            self.head()  # the tag is one commit behind HEAD
        self.assertNotEqual(self.head("v9.9.10"), self.first)  # no such tag yet: any HEAD


    def test_a_legacy_version_is_refused_whatever_this_repositorys_tag_says(self):
        git(self.repo, "tag", "v0.4.1")   # a tag at HEAD, like the new repository's tags: it must not make the legacy version look current
        err = io.StringIO()
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(err):
            kpi.git_clean_head(self.repo, "v0.4.1")
        self.assertIn("v0.4.1 is a legacy version", err.getvalue())
        self.assertIn(bench.LEGACY_SHA["v0.4.1"][:8], err.getvalue())


class ReplayBuild(unittest.TestCase):
    def test_executable_comes_from_the_compiler_artifact_message(self):
        out = "\n".join(json.dumps(m) for m in (
            {"reason": "compiler-artifact", "target": {"name": "cli", "kind": ["lib"]}, "executable": None},
            {"reason": "compiler-artifact", "target": {"name": "shanjie-eval", "kind": ["bin"]}, "executable": "/x/shanjie-eval"},
            {"reason": "compiler-artifact", "target": {"name": "shanjie-replay", "kind": ["bin"]}, "executable": "/x/shanjie-replay"},
            {"reason": "build-finished", "success": True})) + "\nnot json\n"
        r = subprocess.CompletedProcess([], 0, out, "")
        with mock.patch.object(subprocess, "run", return_value=r) as run:
            self.assertEqual(kpi.build_replay("/root"), "/x/shanjie-replay")
        self.assertIn("--locked", run.call_args.args[0])
        self.assertIn("--message-format=json", run.call_args.args[0])

    def test_no_artifact_fails(self):
        with mock.patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, "", "")), \
                contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            kpi.build_replay("/root")


class Counts(Tmp):
    def test_fixed_broken_from_rowstats(self):
        def rs(name, oks):
            p = os.path.join(self.td, name)
            open(p, "w").write("".join(f"{i}\t{int(o)}\t0\t3\n" for i, o in enumerate(oks, 1)))
            return p
        # rows: kept right, fixed, broken, broken, kept wrong
        self.assertEqual(kpi.fixed_broken(rs("b", [1, 0, 1, 1, 0]), rs("c", [1, 1, 0, 0, 0]), 5), (1, 2))

    def test_write_is_atomic(self):
        self.put(self.td, "v0.4.0.json", {"keep": 1})
        with mock.patch.object(kpi.json, "dump", side_effect=OSError("disk")), self.assertRaises(OSError):
            kpi.write_kpi(self.td, "v0.4.0", {"x": 2})
        self.assertEqual(json.load(open(os.path.join(self.td, "v0.4.0.json"))), {"keep": 1})


FAKE = """#!{py}
import os, sys
a = sys.argv[1:]
opt = lambda k: a[a.index(k) + 1]
rows = [l for l in open(opt("--rows"), encoding="utf-8").read().split("\\n") if l.count("|") == 2]
n, learn = len(rows), opt("--learn") == "on"
bad = 2 if learn else 1
open(opt("--rowstats"), "w").write("".join(f"{{i}}\\t{{int(i > bad)}}\\t0\\t3\\n" for i in range(1, n + 1)))
sys.stderr.write(os.environ.get("FAKE_MODELS", {models!r}) + "\\n")
if ("--no-colloquial" in a) != (not {co8!r}):  # the replay is told to leave the table out exactly when the version does not ship it
    sys.exit(3)
tag = "replay-chat+ctx+acg+nopred+noen+lm:" + {lm8!r} + "+tl:" + {tl8!r} + ("+learn" if learn else "") + "+correct" + ("+colloq:" + {co8!r} + {rc!r} if {co8!r} else "") + {recur!r} + {rd!r}
if os.environ.get("FAKE_TAG"): tag = os.environ["FAKE_TAG"]
print("## " + os.path.basename(opt("--rows")) + "  " + tag + "  {{'n': %d, 'top1': %d, 'final_ok': %d, 'unfixable': 0, 'autocommits': 0, 'kyss': 0.9123, 'picks_per100': 1.5, 'rewrites': 3, 'top1_sha256': 'aa'}}" % (n, n - bad, n - bad))
"""


class ReplayRun(Tmp):
    NAMES, SPEC = ("bigram.sjlm", "classes.sjc", "tinylm.sjtl"), SPEC

    def setUp(self):
        super().setUp()
        self.root = make_root(self.td, self.NAMES)
        self.extra_root_files()
        self.models = kpi.check_models(self.root, self.SPEC)
        self.rows = {}
        for name, k in (("user-reported", 4), ("dev302", 6)):
            p = os.path.join(self.td, name + ".txt")
            open(p, "w", encoding="utf-8").write("".join(f"c|句{i}|ㄅㄚ\n" for i in range(k)))
            self.rows[name] = (p, bench.sha_file(p))
        self.fake = os.path.join(self.td, "fake-replay")
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models.get("colloquial.sjlm", "")[:8]
        open(self.fake, "w").write(FAKE.format(py=sys.executable, models=kpi.models_line(self.models), lm8=lm8, tl8=tl8, co8=co8, **self.tag_parts()))
        os.chmod(self.fake, 0o755)

    def extra_root_files(self):
        """Files a version's checkout holds besides data/lm (none for a version before the decoder's reading term)."""

    def tag_parts(self):
        """The reading-channel mark (`rc`) and the reading term's marks (`rd`) the fake binary prints: a version before the decoder's reading term has `+rc`."""
        return {"rc": "+rc", "rd": "", "recur": ""}

    def replay(self, **env):
        a = types.SimpleNamespace(as_="v0.4.3")
        with mock.patch.object(kpi, "REPLAY_ROWS", self.rows), mock.patch.object(kpi, "git_clean_head", return_value="a" * 40), \
                mock.patch.dict(bench.VERSIONS2, {"v0.4.3": self.SPEC}), mock.patch.dict(os.environ, env), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            kpi.cmd_replay(a, root=self.root, kpi_dir=self.kp, build=lambda root: self.fake)
        return json.load(open(os.path.join(self.kp, "v0.4.3.json"), encoding="utf-8"))

    def test_replay_field_from_the_binary_and_evalstats(self):
        r = self.replay()["replay"]
        self.assertEqual(r["sha"], "a" * 40)
        self.assertEqual(r["models"], self.models)
        ur, dv = r["user-reported"], r["dev302"]
        self.assertEqual((ur["n"], ur["off"]["top1"], ur["off"]["kyss"], ur["rows_sha256"]), (4, 3, 0.9123, self.rows["user-reported"][1]))
        self.assertEqual((ur["learn_fixed"], ur["learn_broken"]), (0, 1))  # learning on loses row 2 on top of row 1
        self.assertEqual((dv["n"], dv["off"]["rewrites"], dv["rows_sha256"]), (6, 3, self.rows["dev302"][1]))
        self.assertNotIn("on", dv)  # learning on is measured on the user-reported rows only

    def test_existing_kpi_fields_are_kept(self):
        self.put(self.kp, "v0.4.3.json", {"holdout_talk_chat": {"n": 150, "top1": 1}, "wikitune_clean": {"top1": 7}})
        d = self.replay()
        self.assertEqual(d["holdout_talk_chat"], {"n": 150, "top1": 1})
        self.assertEqual(d["wikitune_clean"], {"top1": 7})
        self.assertIn("replay", d)

    def test_models_line_of_the_binary_must_match(self):
        with self.assertRaises(SystemExit):
            self.replay(FAKE_MODELS="models: bigram.sjlm:00000000 classes.sjc:00000000 tinylm.sjtl:00000000")
        self.assertFalse(os.path.exists(os.path.join(self.kp, "v0.4.3.json")))

    def test_setting_tag_must_match(self):
        with self.assertRaises(SystemExit):
            self.replay(FAKE_TAG="replay-formal+whatever")


class ReplayRunWithTheColloquialTable(ReplayRun):
    """The same checks for a version whose data/lm holds colloquial.sjlm: the models line and the tag carry it, and --no-colloquial is not passed."""
    NAMES, SPEC = ("bigram.sjlm", "classes.sjc", "tinylm.sjtl", "colloquial.sjlm"), dict(SPEC, colloquial=True)

    def test_the_table_is_in_the_record(self):
        self.assertIn("colloquial.sjlm", self.replay()["replay"]["models"])
        self.assertIn(" colloquial.sjlm:", kpi.models_line(self.models))

    def test_the_tag_without_the_table_is_refused(self):
        lm8, tl8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8]
        with self.assertRaises(SystemExit):
            self.replay(FAKE_TAG=f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct")

    def test_the_pack_part_follows_each_versions_flags(self):
        # derived, not hard-coded: an ACG-only version expects +acg, the two-pack release +acg+it
        self.assertEqual(kpi.pack_tag(bench.VERSIONS2["v0.4.3"]), "+acg")
        self.assertEqual(kpi.pack_tag(bench.VERSIONS2["v0.6.0"]), "+acg+it")

    def test_a_binary_with_other_packs_than_the_version_is_refused(self):
        # v0.4.3 ships the ACG pack only (VERSIONS2 flags); a replay built with ACG and IT+AI is not that version's engine
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        with self.assertRaises(SystemExit):
            self.replay(FAKE_TAG=f"replay-chat+ctx+acg+it+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+rc")

    def test_the_tag_without_the_reading_channel_is_refused(self):
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        with self.assertRaises(SystemExit):
            self.replay(FAKE_TAG=f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}")


class ReplayRunWithTheReadingTerm(ReplayRunWithTheColloquialTable):
    """A version with `"reading": True` (docs/spec/decoder.md §5): its replay tag has no `+rc` and ends in `+rd+rx:<sha8 of its std-exempt.tsv>+rm`;
    the older tag (with `+rc`, without the reading marks, or without `+rm`) is refused."""
    SPEC = dict(ReplayRunWithTheColloquialTable.SPEC, reading=True)

    def extra_root_files(self):
        os.makedirs(os.path.join(self.root, "data", "lexicon"))
        with open(os.path.join(self.root, "data", "lexicon", "std-exempt.tsv"), "w", encoding="utf-8") as f:
            f.write("ㄅㄛ\t波\n")

    def rx8(self):
        return bench.sha_file(os.path.join(self.root, "data", "lexicon", "std-exempt.tsv"))[:8]

    def tag_parts(self):
        return {"rc": "", "rd": f"+rd+rx:{self.rx8()}+rm", "recur": ""}

    def test_the_old_tags_are_refused(self):
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        base = f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}"
        for tag in (base + "+rc", base, base + "+rc" + f"+rd+rx:{self.rx8()}+rm", base + "+rd+rx:00000000+rm", base + f"+rd+rx:{self.rx8()}"):
            with self.assertRaises(SystemExit, msg=tag):
                self.replay(FAKE_TAG=tag)


class ReplayRunWithTheRecurrenceTerm(ReplayRunWithTheReadingTerm):
    """A version with `"recur": True` (docs/spec/decoder.md §4.6): the replay's tag has `+recur` right before the reading marks (copied from a
    shanjie-replay summary line); the tag without it, or with it after the reading marks, is refused."""
    SPEC = dict(ReplayRunWithTheReadingTerm.SPEC, recur=True)

    def tag_parts(self):
        return {**super().tag_parts(), "recur": "+recur"}

    def test_the_tags_without_the_mark_or_with_it_in_the_wrong_place_are_refused(self):
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        base, rd = f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}", f"+rd+rx:{self.rx8()}+rm"
        for tag in (base + rd, base + rd + "+recur", base + "+recur"):
            with self.assertRaises(SystemExit, msg=tag):
                self.replay(FAKE_TAG=tag)

    def test_the_version_without_the_key_does_not_take_the_mark(self):
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        with mock.patch.dict(bench.VERSIONS2, {"v0.4.3": ReplayRunWithTheReadingTerm.SPEC}), self.assertRaises(SystemExit):
            self.replay(FAKE_TAG=f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+recur+rd+rx:{self.rx8()}+rm")


class ReplayRunWithThePoolWeight(ReplayRunWithTheRecurrenceTerm):
    """A version with `"pool_recur": True` besides `"recur": True` (docs/spec/semantic-rerank.md §3.1.1): with the small model the replay's tag reads `+recur+pr`
    before the reading marks; `+recur` alone, or `+pr` elsewhere, is refused, and a version with only `"recur"` refuses `+recur+pr`."""
    SPEC = dict(ReplayRunWithTheRecurrenceTerm.SPEC, pool_recur=True)

    def tag_parts(self):
        return {**super().tag_parts(), "recur": "+recur+pr"}

    def test_the_tags_without_the_mark_or_with_it_in_the_wrong_place_are_refused(self):
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        base, rd = f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}", f"+rd+rx:{self.rx8()}+rm"
        for tag in (base + "+recur" + rd, base + rd, base + "+pr+recur" + rd, base + "+recur" + rd + "+pr"):
            with self.assertRaises(SystemExit, msg=tag):
                self.replay(FAKE_TAG=tag)

    def test_the_version_without_the_key_does_not_take_the_mark(self):
        lm8, tl8, co8 = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8]
        with mock.patch.dict(bench.VERSIONS2, {"v0.4.3": ReplayRunWithTheRecurrenceTerm.SPEC}), self.assertRaises(SystemExit):
            self.replay(FAKE_TAG=f"replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+recur+pr+rd+rx:{self.rx8()}+rm")

    def test_without_the_small_model_the_mark_is_recur_alone(self):
        """No small model (and so no colloquial table): no pool to weigh, so `replay_cell` wants `+recur` alone. The fake run reports 0 rows, so the call
        fails at the row count, the check after the tag's; `+recur+pr` fails at the tag."""
        models = {k: v for k, v in self.models.items() if k not in ("tinylm.sjtl", "colloquial.sjlm")}
        lm8, rows = models["bigram.sjlm"][:8], self.rows["user-reported"][0]
        for mark, at in (("+recur", "replay scored"), ("+recur+pr", "setting tag")):
            out = f"## r  replay-chat+ctx+acg+nopred+noen+lm:{lm8}-notinylm+correct{mark}+rd+rx:{self.rx8()}+rm  {{'n': 0}}"
            with mock.patch.object(kpi.subprocess, "run", return_value=types.SimpleNamespace(returncode=0, stderr=kpi.models_line(models), stdout=out)):
                with self.assertRaises(RuntimeError) as e:
                    kpi.replay_cell("b", self.root, rows, models, False, os.path.join(self.td, "rs"), "+acg", True, True, True)
            self.assertIn(at, str(e.exception), mark)


class ReplayRunWithTheSyllableNorm(ReplayRunWithThePoolWeight):
    """A version with `"reading_norm": True` (the reading term's syllable normalisation, docs/spec/decoder.md §5): its replay tag ends in `+rm+rn` (the
    inherited runs accept it) and `+rm` alone is refused; a version without the key ends in `+rm` (the classes above) and refuses `+rm+rn`."""
    SPEC = dict(ReplayRunWithThePoolWeight.SPEC, reading_norm=True)

    def tag_parts(self):
        return {**super().tag_parts(), "rd": f"+rd+rx:{self.rx8()}+rm+rn"}

    def test_each_form_passes_the_tag_check_of_its_own_version_only(self):
        """`replay_cell` directly (the run through `cmd_replay` replaces VERSIONS2 with this class's SPEC). The fake run reports 0 rows, so a call
        whose tag is accepted fails at the row count, the check after the tag's; the other form fails at the tag."""
        lm8, tl8, co8, rows = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8], self.rows["user-reported"][0]
        for norm in (True, False):
            for tail in ("+rm+rn", "+rm"):
                out = f"## r  replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+recur+pr+rd+rx:{self.rx8()}{tail}  {{'n': 0}}"
                with mock.patch.object(kpi.subprocess, "run", return_value=types.SimpleNamespace(returncode=0, stderr=kpi.models_line(self.models), stdout=out)):
                    with self.assertRaises(RuntimeError) as e:
                        kpi.replay_cell("b", self.root, rows, self.models, False, os.path.join(self.td, "rs"), "+acg", True, True, True, norm)
                self.assertIn("replay scored" if norm == (tail == "+rm+rn") else "setting tag", str(e.exception), (norm, tail))

    def test_the_run_passes_the_versions_key_on(self):
        self.replay()                                   # the fake binary prints `+rm+rn`: accepted with the key
        with mock.patch.object(self, "SPEC", ReplayRunWithThePoolWeight.SPEC), self.assertRaises(SystemExit):
            self.replay()                               # the same binary under a version without the key: refused


class ReplayRunWithTone3(ReplayRunWithTheSyllableNorm):
    """A version with `"tone3": True` (third-tone sandhi, docs/spec/decoder.md §6.6): its replay tag ends in `+t3` after the reading marks (the inherited runs
    accept it) and the tag without it is refused; a version without the key refuses `+t3`."""
    SPEC = dict(ReplayRunWithTheSyllableNorm.SPEC, tone3=True)

    def tag_parts(self):
        return {**super().tag_parts(), "rd": f"+rd+rx:{self.rx8()}+rm+rn+t3"}

    def test_each_form_passes_the_tag_check_of_its_own_version_only(self):
        lm8, tl8, co8, rows = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8], self.rows["user-reported"][0]
        for t3 in (True, False):
            for tail in ("+rm+rn+t3", "+rm+rn"):
                out = f"## r  replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+recur+pr+rd+rx:{self.rx8()}{tail}  {{'n': 0}}"
                with mock.patch.object(kpi.subprocess, "run", return_value=types.SimpleNamespace(returncode=0, stderr=kpi.models_line(self.models), stdout=out)):
                    with self.assertRaises(RuntimeError) as e:
                        kpi.replay_cell("b", self.root, rows, self.models, False, os.path.join(self.td, "rs"), "+acg", True, True, True, True, t3)
                self.assertIn("replay scored" if t3 == (tail == "+rm+rn+t3") else "setting tag", str(e.exception), (t3, tail))

    def test_the_run_passes_the_versions_key_on(self):
        self.replay()                                   # the fake binary prints `+t3`: accepted with the key
        with mock.patch.object(self, "SPEC", ReplayRunWithTheSyllableNorm.SPEC), self.assertRaises(SystemExit):
            self.replay()                               # the same binary under a version without the key: refused


class ReplayRunWithColloqSandhi(ReplayRunWithTone3):
    """A version with `"colloq_sandhi": True` besides `"tone3": True` (colloquial sandhi on the same switch, docs/spec/decoder.md §8.7): its replay tag ends in
    `+t3c`; `+t3` is refused under it, and `+t3c` under a version with `"tone3"` alone."""
    SPEC = dict(ReplayRunWithTone3.SPEC, colloq_sandhi=True)

    def tag_parts(self):
        return {**super().tag_parts(), "rd": f"+rd+rx:{self.rx8()}+rm+rn+t3c"}

    def test_each_form_passes_the_tag_check_of_its_own_version_only(self):
        lm8, tl8, co8, rows = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8], self.rows["user-reported"][0]
        for mark in ("+t3c", "+t3"):
            for tail in ("+rm+rn+t3c", "+rm+rn+t3"):
                out = f"## r  replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+recur+pr+rd+rx:{self.rx8()}{tail}  {{'n': 0}}"
                with mock.patch.object(kpi.subprocess, "run", return_value=types.SimpleNamespace(returncode=0, stderr=kpi.models_line(self.models), stdout=out)):
                    with self.assertRaises(RuntimeError) as e:
                        kpi.replay_cell("b", self.root, rows, self.models, False, os.path.join(self.td, "rs"), "+acg", True, True, True, True, mark)
                self.assertIn("replay scored" if tail.endswith(mark) else "setting tag", str(e.exception), (mark, tail))

    def test_the_run_passes_the_versions_key_on(self):
        self.replay()                                   # the fake binary prints `+t3c`: accepted with both keys
        with mock.patch.object(self, "SPEC", ReplayRunWithTone3.SPEC), self.assertRaises(SystemExit):
            self.replay()                               # the same binary under a version with `"tone3"` alone: refused


class ReplayRunWithTheWordBoost(ReplayRunWithColloqSandhi):
    """A version with `"word_boost": True` (the word-boost table, docs/spec/decoder.md §4.8): its replay tag has `+wb:<sha8 of its word-boost.tsv>` right
    after the reading marks, before the sandhi mark; the tag without it, with it elsewhere, with another hash or with a value is refused, and a version
    without the key refuses the mark."""
    SPEC = dict(ReplayRunWithColloqSandhi.SPEC, word_boost=True)

    def extra_root_files(self):
        super().extra_root_files()
        with open(os.path.join(self.root, "data", "lexicon", "word-boost.tsv"), "w", encoding="utf-8") as f:
            f.write("屏大\tㄆㄧㄥˊ ㄉㄚˋ\tbase\tn\n")

    def wb8(self):
        return bench.sha_file(os.path.join(self.root, "data", "lexicon", "word-boost.tsv"))[:8]

    def tag_parts(self):
        return {**super().tag_parts(), "rd": f"+rd+rx:{self.rx8()}+rm+rn+wb:{self.wb8()}+t3c"}

    def test_each_form_passes_the_tag_check_of_its_own_version_only(self):
        lm8, tl8, co8, rows = self.models["bigram.sjlm"][:8], self.models["tinylm.sjtl"][:8], self.models["colloquial.sjlm"][:8], self.rows["user-reported"][0]
        own = f"+rm+rn+wb:{self.wb8()}+t3c"
        for wb in (True, False):
            for tail in (own, "+rm+rn+t3c", f"+rm+rn+wb:{self.wb8()}:b1.5+t3c", f"+rm+rn+t3c+wb:{self.wb8()}", "+rm+rn+wb:00000000+t3c"):
                out = f"## r  replay-chat+ctx+acg+nopred+noen+lm:{lm8}+tl:{tl8}+correct+colloq:{co8}+recur+pr+rd+rx:{self.rx8()}{tail}  {{'n': 0}}"
                with mock.patch.object(kpi.subprocess, "run", return_value=types.SimpleNamespace(returncode=0, stderr=kpi.models_line(self.models), stdout=out)):
                    with self.assertRaises(RuntimeError) as e:
                        kpi.replay_cell("b", self.root, rows, self.models, False, os.path.join(self.td, "rs"), "+acg", True, True, True, True, "+t3c", wb)
                self.assertIn("replay scored" if tail == (own if wb else "+rm+rn+t3c") else "setting tag", str(e.exception), (wb, tail))

    def test_the_run_passes_the_versions_key_on(self):
        self.replay()                                   # the fake binary prints `+wb:`: accepted with the key
        with mock.patch.object(self, "SPEC", ReplayRunWithColloqSandhi.SPEC), self.assertRaises(SystemExit):
            self.replay()                               # the same binary under a version without the key: refused


# ---------- run ----------
CLI = """#!{py}
import os, sys
a = sys.argv[1:]
opt = lambda k: a[a.index(k) + 1]
n = len([l for l in open(opt("--rows"), encoding="utf-8").read().split("\\n") if l.count("|") == 2]) + int(os.environ.get("FAKE_ROWS_OFF", "0"))
top1 = n - 1
open(opt("--rowstats"), "w").write("".join(f"{{i}}\\t{{int(i > 1)}}\\t0\\t3\\n" for i in range(1, n + 1)))
print("## " + os.path.basename(opt("--rows")) + "  " + os.environ.get("FAKE_TAG", "lm-formal+ctx+acg") + "  {{'n': %d, 'top1': %d, 'oracle@64': %d, 'top1_sha256': '" % (n, top1 + int(os.environ.get("FAKE_TOP1_OFF", "0")), n) + "b" * 64 + "'}}")
"""


class RunWikitune(Tmp):
    def setUp(self):
        super().setUp()
        self.rows = os.path.join(self.td, "wikitune-clean.txt")
        open(self.rows, "w", encoding="utf-8").write("".join(f"c|句{i}|ㄅㄚ\n" for i in range(5)))
        self.cli = os.path.join(self.td, "fake-cli")
        open(self.cli, "w").write(CLI.format(py=sys.executable))
        os.chmod(self.cli, 0o755)

    class Ver:
        def __init__(self, ref):
            self.ref, self.sha = ref, "c" * 40

        def build(self):
            self.cli, self.lm, self.tl, self.dir = self.fake_cli, "lm", None, self.vdir

    def run_cmd(self, rows=None, **env):
        os.makedirs(os.path.join(self.td, "vdir"), exist_ok=True)  # the CLI runs in the version's directory, not where the rows file is
        ver = type("V", (self.Ver,), {"fake_cli": self.cli, "vdir": os.path.join(self.td, "vdir")})

        def setup(v, spec, td):
            v.spec, v.tl8, v.kn8, v.tri8 = spec, "", "", ""
        a = types.SimpleNamespace(refs=["abc"], as_="v0.4.0", wikitune_clean=rows or self.rows)
        with mock.patch.object(bench, "Ver", ver), mock.patch.object(bench, "setup_models", setup), mock.patch.dict(os.environ, env), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            kpi.cmd_run(a, kpi_dir=self.kp)
        return json.load(open(os.path.join(self.kp, "v0.4.0.json"), encoding="utf-8"))

    def test_record(self):
        d = self.run_cmd()
        self.assertEqual(d["sha"], "c" * 40)
        self.assertEqual(d["wikitune_clean"], {"n": 5, "top1": 4, "top1_sha256": "b" * 64, "tag": "lm-formal+ctx+acg", "rows_sha256": bench.sha_file(self.rows)})

    def test_checks_of_run_cell2(self):
        for env in ({"FAKE_TAG": "lm-formal+ctx"}, {"FAKE_ROWS_OFF": "1"}, {"FAKE_TOP1_OFF": "1"}):  # setting tag, row count, rowstats vs summary
            with self.subTest(env), self.assertRaises(SystemExit):
                self.run_cmd(**env)
        self.assertFalse(os.path.exists(os.path.join(self.kp, "v0.4.0.json")))

    def test_relative_rows_path_is_made_absolute(self):
        old = os.getcwd()
        os.chdir(self.td)
        try:
            d = self.run_cmd(rows="wikitune-clean.txt")
        finally:
            os.chdir(old)
        self.assertEqual(d["wikitune_clean"]["n"], 5)

    def test_rows_under_eval_holdout_are_refused(self):
        link = os.path.join(self.td, "innocent.txt")
        os.symlink(os.path.join(kpi.ROOT, "eval/holdout/next/shard-3/talk.txt"), link)  # only the resolved path is looked at, nothing is read
        for path in (os.path.join(kpi.ROOT, "eval/holdout/talk.txt"), link):
            with self.subTest(path), mock.patch.object(kpi, "die", side_effect=SystemExit) as die, self.assertRaises(SystemExit):
                self.run_cmd(rows=path)
            self.assertIn("eval/holdout", die.call_args.args[0])

    def test_a_table_version_is_exported_from_the_legacy_clone(self):
        """kpi run goes through bench.Ver: v0.4.1 resolves to LEGACY_SHA in the --legacy-repo clone, not to this repository's tag of that name."""
        new, legacy = os.path.join(self.td, "new"), os.path.join(self.td, "legacy")
        for path, marker in ((new, "new"), (legacy, "legacy")):
            os.makedirs(path)
            open(os.path.join(path, "f"), "w").write(marker)
            git(path, "init", "-q")
            git(path, "add", "f")
            git(path, "-c", "commit.gpgsign=false", "commit", "-q", "-m", marker)
        git(new, "tag", "v0.4.1")
        legacy_sha = git(legacy, "rev-parse", "HEAD")
        seen = []

        def build(v):
            seen.append((v.ref, v.sha, os.path.realpath(v.src)))
            raise RuntimeError("stop before any build")
        git(new, "branch", "feature")
        a = types.SimpleNamespace(refs=["v0.4.1"], as_=None, wikitune_clean=self.rows, legacy_repo=legacy)
        quiet = contextlib.redirect_stderr(io.StringIO())
        with mock.patch.dict(bench.LEGACY_SHA, {"v0.4.1": legacy_sha}), mock.patch.object(bench, "ROOT", new), mock.patch.object(bench.Ver, "build", build):
            with mock.patch.object(bench, "LEGACY_REPO", ""), quiet, self.assertRaises(SystemExit):
                kpi.cmd_run(a, kpi_dir=self.kp)
            self.assertEqual(seen, [("v0.4.1", legacy_sha, os.path.realpath(legacy))])
            a.legacy_repo = None   # no clone given: refused before any build
            with mock.patch.object(bench, "LEGACY_REPO", ""), quiet, self.assertRaises(SystemExit):
                kpi.cmd_run(a, kpi_dir=self.kp)
            self.assertEqual(len(seen), 1)
            a.refs, a.as_ = ["feature"], "v0.4.0"   # a ref that is not in the table is read from this repository
            with mock.patch.object(bench, "LEGACY_REPO", ""), quiet, self.assertRaises(SystemExit):
                kpi.cmd_run(a, kpi_dir=self.kp)
        self.assertEqual(seen[1][1:], (git(new, "rev-parse", "feature"), os.path.realpath(new)))

    def test_unknown_version_name_is_refused(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            bench.version_labels(["abc"], "v9.9.9")

    def test_write_keeps_fields_this_run_does_not_set(self):
        self.put(self.kp, "v0.4.0.json", {"holdout_talk_chat": {"n": 150}, "wikitune_clean": {"top1": 1}})
        d = self.run_cmd()
        self.assertEqual(d["holdout_talk_chat"], {"n": 150})
        self.assertEqual(d["wikitune_clean"]["top1"], 4)  # the field this run sets is replaced


if __name__ == "__main__":
    unittest.main()
