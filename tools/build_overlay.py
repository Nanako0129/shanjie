"""S1：由鎖定版本的維基標題 dump 產生詞庫疊加層 data/lexicon/overlay-add.tsv。

規格見 docs/spec/lexicon-and-packs.md；這支腳本就是參考實作。輸出以 CC BY-SA 4.0 釋出（LICENSES/data.md）。
用法：python3 tools/build_overlay.py          產生並寫入
      python3 tools/build_overlay.py --check  重新產生並和 repo 裡的檔案比對，不同就 exit 1
來源下載到 ~/.cache/shanjie/sources/，SHA-256 不符就中止。

標籤 `萌典補詞` 的列是固定資料（docs/spec/lexicon-and-packs.md §2.7）：這支腳本不產生它們（產生器 --moedict-supplement 已不在），--tails-only 和 wikt、zhwiki 的列一樣原樣留著，
--supplement 把它們算成已提交的疊加層（補詞按詞、按 fold 都不再重複收）。

docs/spec/lexicon-and-packs.md §2.8（預設關，不加旗標時輸出和原來逐位元組相同）：
      --moedict-readings          讀音依序：教育部《國語辭典簡編本》（CONCISED，SHANJIE_CONCISED 可改路徑）→ 萌典第一讀音 → tools/readings.py 的規則（Reader，規則 3b 開）；
                                  萌典路徑見 readings.MOEDICT（SHANJIE_MOEDICT）。簡編本的「變」輕聲與「語音」另寫第二列；讀音有輕聲的詞另寫輕聲換成本調的一列（排在前面）；
                                  詞裡有日文新字體（OpenCC JPShinjitaiCharacters.txt，字不在簡編本與萌典任何詞條）的詞不寫，記進 overlay-jp-removed.tsv。
                                  readings.py 判 CHECK（有歧義）或 GAP 的詞保留原本的讀音，印出個數；異體判斷用原讀音與新讀音兩個（任一個撞到就算）
      --reading-report PATH       （搭配上一個）把讀音和原本方法（基底最佳讀音＋normalize）不同的詞，以及 CHECK／GAP 而保留原讀音、暫定讀音不同的詞寫到 PATH：詞、原讀音、新讀音、依據

docs/spec/lexicon-and-packs.md §2.14（預設關；只能和 --tails-only 一起用，只追加、現有的列一列都不變，不加旗標時輸出和原來逐位元組相同）：
      --supplement                來源「補詞」：候選＝CC-CEDICT 繁體詞頭（CEDICT，SHA-256 不符就中止）∪ 中文維基標題，過濾、讀音、用量、異體判斷依序八步（supplement()）；
                                  列接在維基來源的列後面，再照 --tails-only 原本的做法重算 colloq 與檔尾。要 --supplement-wiki 與 --supplement-corpus，以及 SHANJIE_MOEDICT、SHANJIE_HETERO
      --supplement-wiki FILE      維基文字（一行一段，.gz 照副檔名）：用量的全部語料之一
      --supplement-corpus FILE…   非維基語料（g0v、論壇內文、論壇推文、口語訓練句；一行一段，.gz 照副檔名）
      --jobs N                    補詞數子字串用幾個程序

加詞表（預設關，不加旗標時輸出和原來逐位元組相同；這份詞表要進計數詞表的詞也要在常開詞庫裡才打得出來）：
      --lexgap FILE               LEXGAP 詞表（overlay 格式四欄：讀音（音節用 - 連）、詞、分數、lexgap；變調列可以在也可以不在，會照 overlay_rows 重寫）。
                                  讀音照詞表，分數＝同字數的 length_scores（不加手動詞的加分，詞表裡的分數不用），標籤 lexgap；列接在維基來源的列後面、手動詞前面
                                  （--tails-only 重算檔尾時這些列留在產生的列裡）。詞在基底、疊加層前面的列、名單層或詞包、讀音有基底沒有的音節、
                                  或是同讀音基底詞（或前面的列）的異體寫法，就中止並指出行號（維基標題候選是靜默拿掉，這份詞表是固定的，所以中止）
"""
import argparse
import collections
import glob
import gzip
import hashlib
import io
import math
import multiprocessing
import os
import re
import sys
import urllib.request
import xml.etree.ElementTree as ET
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "reference", "proto"))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tools", "lib"))
import build_counts as bc  # noqa: E402  S2n：簡體句判斷與轉換
import build_sandhi  # noqa: E402
import ime  # noqa: E402
import readings  # noqa: E402  萌典路徑

BASE = os.path.join(ROOT, "data", "lexicon", "mcbpmf-data.txt")
OUT = os.path.join(ROOT, "data", "lexicon", "overlay-add.tsv")
DROP = os.path.join(ROOT, "data", "lexicon", "overlay-drop.tsv")   # docs/spec/lexicon-and-packs.md §2.3：審過的移除清單（詞、基底的正確寫法或 -、備註），產生的列裡不寫
TWIN_KEEP = os.path.join(ROOT, "data", "lexicon", "overlay-twin-keep.tsv")   # docs/spec/lexicon-and-packs.md §2.3：台灣正常寫法例外清單（詞、讀音、理由），在簡繁詞組表裡也不拿掉
MANUAL = os.path.join(ROOT, "data", "lexicon", "overlay-manual.tsv")   # 手動加的詞，接在產生的列後面（來源 manual）
SANDHI_ADD = os.path.join(ROOT, "data", "lexicon", "sandhi-add.tsv")   # 手動詞補基底詞的讀音時，產生的（讀音, 詞）不能和它的任何一列相同
SLANG = os.path.join(ROOT, "data", "lexicon", "slang-add.tsv")   # 網路用語（docs/spec/lexicon-and-packs.md §2.10），接在手動詞後面（來源 slang）；沒有這個檔時輸出和以前相同
PACKS = os.path.join(ROOT, "data", "packs")
NAMES = os.path.join(ROOT, "data", "lexicon", "names-add.tsv")
SUPPLEMENT_SRC = "補詞"   # docs/spec/lexicon-and-packs.md §2.14：CC-CEDICT 與中文維基標題的補詞；--tails-only --supplement 才產生，rebuild_tails 重建時先丟掉再算
PACK = os.path.join(ROOT, "data", "packs", "acg-add.tsv")   # 手動詞也不能是詞包的詞：引擎把詞包接在疊加層後面，同詞同讀音重複就整個載入失敗
IT_PACK = os.path.join(ROOT, "data", "packs", "it-add.tsv")
# 手動詞的分數＝同字數的 length_scores ＋ 這個值（log10）。量過：書面設定下「米雅歌」輸給「米亞哥」0.25（加 0.25 仍輸，
# 加 0.5 時四個名字（五列）單獨打與放在句子裡，兩種設定 9 句都是第一名）。手動加的是明確指定的詞，所以比一般疊加層詞高一點。
# docs/spec/lexicon-and-packs.md §2.9 規則 2：0.5 是 model-v5 上剛好過關的最小值；開 KN 的 model-v6 書面「米雅歌唱得很好」輸，改 0.75。
MANUAL_BONUS = 0.75
# canto-prune（docs/spec/lexicon-and-packs.md §2.6）：含這些粵語用字、又不是教育部國語辭典詞目（build() 本來就讀的
# moe_titles()）的標題不進候選。「俾」「咩」「喎」（喎斜）「嘞」（好嘞）國語也用，不在內；另收嗮 噏 揸 攞 餸 嚫 撳 搣 嗌 掟 喐 睩 嗱。
CANTO_CHARS = frozenset("冇嘅啲喺佢嘢唔咁嚟搵睇畀乜啱攰嗰哋嚿諗噉嗮噏揸攞餸嚫撳搣嗌掟喐睩嗱")
MANUAL_WORD = re.compile(r"^[一-鿿]+$")   # 純漢字，範圍和 S1 的 HAN 相同（U+4E00–U+9FFF），字數不限 2–4
REMOVED = os.path.join(ROOT, "build", "overlay", "overlay-removed.tsv")   # S2n：被拿掉的簡體寫法（詞、轉換後的寫法、讀音）
VARIANT_REMOVED = os.path.join(ROOT, "build", "overlay", "overlay-variant-removed.tsv")   # docs/spec/lexicon-and-packs.md §2.3：被拿掉的異體寫法（詞、基底寫法、讀音）
SUPPLEMENT_REMOVED = os.path.join(ROOT, "build", "overlay", "overlay-supplement-removed.tsv")   # docs/spec/lexicon-and-packs.md §2.14：補詞被拿掉的詞（步驟、詞、落點或觸發字）
JP_REMOVED = os.path.join(ROOT, "build", "overlay", "overlay-jp-removed.tsv")   # docs/spec/lexicon-and-packs.md §2.8：被拿掉的日文寫法（詞、讀音、觸發字）；只有 --moedict-readings 產生
CACHE_ROOT = os.path.expanduser(os.environ.get("SHANJIE_CACHE", "~/.cache/shanjie"))   # SHANJIE_CACHE: the cache folder (default ~/.cache/shanjie)
CACHE = os.path.join(CACHE_ROOT, "sources")
# docs/spec/lexicon-and-packs.md §2.8：兩個建置依據，雜湊不符就中止（和 SOURCES 一樣不隨 repo 散布）。簡編本 CC BY-ND 3.0 臺灣：只取詞名與讀音；OpenCC 表 Apache-2.0：只過濾
CONCISED_SHA256 = "5bab99dac44ad7a6ccdcf481e770e8aca05ede7445c4cc25b8199e0e5df64cf2"
CONCISED = os.environ.get("SHANJIE_CONCISED") or os.path.join(CACHE, "concised", "dict_concised_2014_20260929.zip")
JP_SHA256 = "12cec7250b873ef52b36d8f92218d4f92c0aaf5d8cd7c58fe42d9785bdcdc43a"   # OpenCC commit 3ac34aa439a9908dd49fa92b5174b46314787ac2
JP = os.path.join(CACHE, "opencc", "JPShinjitaiCharacters.txt")
# docs/spec/lexicon-and-packs.md §2.14：CC-CEDICT（MDBG 發佈，CC BY-SA 4.0，2026-11-30 版）只取繁體詞頭，不取拼音與釋義；MDBG 只提供最新版，這一份由維護者的 Mac 保管，雜湊不符就中止
CEDICT_SHA256 = "aba81874375dfbb580537dc1e1f19604e90781e26baed33efd9dc5e331b1fe5a"
CEDICT = os.path.join(CACHE, "cedict", "cedict_1_0_ts_utf-8_mdbg.txt.gz")
SUPPLEMENT_MAX_LEN = 10    # 補詞候選的字數上限；2–10 字，和 length_scores 的範圍相同
SUPPLEMENT_MIN_ALL = 2     # 在 CC-CEDICT 裡的候選：全部語料（維基文字＋非維基語料）至少出現這麼多次
SUPPLEMENT_MIN_OTHER = 20  # 只在維基標題的候選：非維基語料至少出現這麼多次（標題在自己條目的本文裡就出現多次，全部語料的次數擋不掉）
DUMPS = "https://dumps.wikimedia.org"
SOURCES = {  # 檔名: (網址, SHA-256)；Wikimedia 2026-10-01 dump 的 sha1 已和官方 sha1sums.txt 比對過
    "zhwiki": (f"{DUMPS}/zhwiki/20261001/zhwiki-20261001-all-titles-in-ns0.gz",
               "016e97bf584196a0eb0522ab9b6300ffccae6fb64d2188bd81a53182a28d6d67"),
    "enwiktionary": (f"{DUMPS}/enwiktionary/20261001/enwiktionary-20261001-all-titles-in-ns0.gz",
                     "1c840da0ddb78eed78e6f1b6fe613c1a2eced952801fd7d676f4dac9e581d4fd"),
    "zhwiktionary": (f"{DUMPS}/zhwiktionary/20261001/zhwiktionary-20261001-all-titles-in-ns0.gz",
                     "95e915cd85992b4fe990187dca845ea85e257deba39d8054b014781015d3f7f0"),
}
SCORE = {2: -7.17149945, 3: -7.04116568, 4: -6.60980192}   # 基底同字數詞條分數的第 25 百分位；build() 會重算核對
# 變調列的分數＝主要列 − 這個值（log10，約 1/3）。變調列常和別的詞共用讀音（同一成語的異體寫法、罕見詞），
# 同分時由檔案順序決定誰排第一；降一點讓「已經有這個讀音的詞」贏，變調列只在沒有競爭者時才排第一。
VARIANT_PENALTY = 0.5
HAN = re.compile(r"^[一-鿿]{2,4}$")


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def fetch(name):
    url, sha = SOURCES[name]
    path = os.path.join(CACHE, name)
    if not os.path.exists(path):
        os.makedirs(CACHE, exist_ok=True)
        urllib.request.urlretrieve(url, path + ".part")
        os.replace(path + ".part", path)
    if sha256_file(path) != sha:
        sys.exit(f"SHA-256 mismatch for source {name}; delete {path} to refetch, or the dump changed upstream")
    return path


HE4_PREV = set("唱倡附應酬賡")   # 「和」前一字是這些 → ㄏㄜˋ（唱和、附和）；其他 ㄏㄢˋ → ㄏㄜˊ（疊加層是詞條標題，多為人名地名）
HE4_ANY = set("唱倡")            # docs/spec/decoder.md §8.1 的例子「一唱百和」「一倡一和」讀 ㄏㄜˋ，但「和」前一字是百、一：「和」前面任何位置有唱、倡也算


def normalize(word, syls):
    """docs/spec/decoder.md §8.4：to_syllables 猜出來的讀音改回審訂表的本調（一 ㄧ、不 ㄅㄨˋ、法 ㄈㄚˇ、和 ㄏㄢˋ→ㄏㄜˊ／ㄏㄜˋ）。"""
    out = list(syls)
    for i, ch in enumerate(word):
        if ch == "一" and out[i] in ("ㄧˊ", "ㄧˋ"):
            out[i] = "ㄧ"
        elif ch == "不" and out[i] == "ㄅㄨˊ":
            out[i] = "ㄅㄨˋ"
        elif ch == "法" and out[i] == "ㄈㄚˋ":
            out[i] = "ㄈㄚˇ"
        elif ch == "和" and out[i] == "ㄏㄢˋ" and word[i + 1:i + 2] in ("麵", "麪", "泥"):
            out[i] = "ㄏㄨㄛˊ"                      # 審訂表：和麵、和泥
        elif ch == "和" and out[i] == "ㄏㄢˋ":
            out[i] = "ㄏㄜˋ" if i > 0 and (word[i - 1] in HE4_PREV or HE4_ANY & set(word[:i])) else "ㄏㄜˊ"
    return out


def sandhi_variant(word, syls):
    """docs/spec/decoder.md §8.4：主要列的「一」「不」照 build_sandhi.other_reading 換成變調；沒有任何位置換就回 None。"""
    out = list(syls)
    for i, ch in enumerate(word):
        if ch in "一不":
            out[i] = build_sandhi.other_reading(word, syls, i) or out[i]
    return out if out != list(syls) else None


def moe_titles():
    import json
    return {e["title"] for e in json.load(open(readings.need(readings.MOEDICT, "SHANJIE_MOEDICT"), encoding="utf-8")) if e.get("title")}


def overlay_rows(w, syls, score, src):
    """一個詞的疊加層列：主要列在前，含「一」「不」的變調列緊接其後（同來源，分數 − VARIANT_PENALTY）。build_acg_pack 共用。"""
    rows = [f"{'-'.join(syls)}\t{w}\t{score!r}\t{src}\n"]
    var = sandhi_variant(w, syls)
    if var:
        rows.append(f"{'-'.join(var)}\t{w}\t{round(score - VARIANT_PENALTY, 8)!r}\t{src}\n")
    return rows


Info = collections.namedtuple("Info", "syls twin twin_reading tries extra")   # extra：第一個讀音 syls 之後同分的其他讀音們（--moedict-readings 才有）


def build(moedict_readings=False, reading_report=None, lexgap=None):
    """lexgap：None，或 LEXGAP 詞表檔。其他參數見模組說明；預設值＝原本的輸出。回 (rows, removed, variant_removed, jp_removed)。"""
    base = ime.Lexicon(BASE)
    words = set(base.by_word)                       # 基底詞表＝解析後（套用 S0 的行過濾）的詞，不分讀音
    chars = {w for w in words if len(w) == 1}
    multi = {w for w in words if len(w) >= 2}
    for n, want in SCORE.items():
        got = sorted(s for syls, ents in base.by_reading.items() if len(syls) == n for _, s in ents)
        assert got[len(got) // 4] == want, (n, got[len(got) // 4])
    conv = bc.load_conv()
    simp_only = bc.TRAD_SIMP_ONLY                   # docs/spec/models.md §9.2 的集合 S：真簡體字（不含台灣字形：床 灶 粽 秘 庄…）

    def titles(name):
        out = set()
        with gzip.open(fetch(name), "rt", encoding="utf-8") as f:
            for line in f:
                t = line.rstrip("\n")
                if HAN.match(t) and t not in words and all(c in chars for c in t) and not any(c in simp_only for c in t):
                    out.add(t)
        return out

    wikt = titles("enwiktionary") | titles("zhwiktionary")
    compounds = {t for t in titles("zhwiki") if t[:-1] in multi or t[1:] in multi}
    rows, removed, variant_removed, jp_removed = [], [], [], []
    moe = moe_titles()
    cand = {w for w in wikt | compounds if not cantonese(w, moe)}   # canto-prune：在候選階段拿掉，S2n／S2f 的落點不會指向被拿掉的詞
    fold = {**bc.MERGE, **bc.FOLD}                  # docs/spec/lexicon-and-packs.md §2.3（docs/spec/models.md §9.9：MERGE 加 tw-conv.tsv 的摺疊列）：套到兩邊後字串相同，就是同一個詞的異體寫法
    fold_w = lambda t: "".join(fold.get(c, c) for c in t)
    # 第一輪：哪些詞條符合 (i)(iii)，目標寫法是什麼；第二輪由落點決定（避免 A→B 而 B 不在了）
    target = {}
    for w in cand:
        if bc.is_simplified(w) and w not in words and w not in moe:
            w2 = bc.convert(w, *conv)
            if w2 != w:
                target[w] = w2
    moe_first = moe_primary_first() if moedict_readings else None
    concised = load_concised() if moedict_readings else None
    syllables = base_syllables(base)
    tones = base_tones() if concised is not None else None
    jp_drop = jp_drop_set({c for t in [*concised, *moe] for c in t}) if moedict_readings else frozenset()   # 日文新字體：字不在簡編本與萌典的任何詞條
    info = {}                                       # 詞 → Info(寫出的讀音, 同讀音的基底異體詞, 那個讀音, 異體判斷用的讀音們)
    pick = reading_picker(base, syllables, moe_first, concised, fold_w) if moedict_readings else None
    changed, kept_old, fell_same = [], set(), collections.Counter()
    for w in sorted(cand):
        syls = base.to_syllables(w)
        if syls is not None:
            syls = normalize(w, syls)
            old = syls                              # today's reading: the variant rules check it as well as the new one
            if hit := next((c for c in w if c in jp_drop), None):   # 日文寫法：先於字典查詢與正規化
                jp_removed.append(f"{w}\t{'-'.join(syls)}\t{hit}\n")
                continue
            extras = []                             # 字典來的第二列（簡編本的 變 輕聲、語音）
            if pick:
                p = pick(w)
                new = p.syls
                if p.how in ("CHECK", "GAP"):        # readings.py is not sure (CHECK) or its reading is not in the lexicon (GAP): the word keeps its reading
                    if new and new != syls:
                        changed.append(f"{w}\t{' '.join(syls)}\t{' '.join(new)}\t{p.how} (kept)\n")
                        kept_old.add(w)
                elif new:
                    if new != syls:                  # 只列寫出的讀音和現在不同的；退下來卻停在現在讀音的只計數
                        changed.append(f"{w}\t{' '.join(syls)}\t{' '.join(new)}\t{p.how}{f' ({p.fell})' if p.fell else ''}\n")
                    elif p.fell:
                        fell_same[p.fell] += 1
                    syls, extras = new, p.extras
            tone = None
            if pick:                                # 第二列與輕聲的本調列（docs/spec/lexicon-and-packs.md §2.8）；只有新讀音的來源才有
                changed += [f"{w}\t{' '.join(syls)}\t{' '.join(v)}\t{tag}\n" for v, tag in p.listed]
                changed += [f"{w}\t{' '.join(syls)}\t{' '.join(e)}\t第二列（簡編本變／語音）\n" for e in extras]
                tone, how = tone_row(w, syls, tones, p.tone)
                if tone:
                    changed.append(f"{w}\t{' '.join(syls)}\t{' '.join(tone)}\t輕聲本調列（排在前；{how}）\n")
                elif how:
                    changed.append(f"{w}\t{' '.join(syls)}\t\t輕聲無本調（{how}，不寫第二列）\n")
            allr = ([tone] if tone else []) + [syls, *extras]
            tries = list(dict.fromkeys([*map(tuple, allr), tuple(old)]))   # the written readings first, then today's
            twin = next(((b, r) for r in tries for b, _ in base.by_reading[r] if fold_w(b) == fold_w(w)), (None, None))
            info[w] = Info(allr[0], twin[0], twin[1], tries, allr[1:])
    # docs/spec/lexicon-and-packs.md §2.3，分兩階段（S2n 與延伸規則可能方向相反：占中 經簡體句轉換是 佔中，佔中 的 fold 是 占中，
    # 互相指向會繞圈）：第一階段只用 S2n 與原本的規則決定拿掉誰；第二階段對留下的詞套延伸規則；落點最後照完整的規則算。
    def first(x):
        """第一階段：('s2n'|'twin'|None)。S2n 在目標有落點時成立：目標在基底，或有讀音（有讀音的詞不論留下或被拿掉都有落點）。"""
        if x in target and (target[x] in words or target[x] in info):
            return "s2n"
        return "twin" if info[x].twin else None

    why = {x: first(x) for x in info}
    kept1 = {x for x, y in why.items() if y is None}
    for x in sorted(kept1):
        f = fold_w(x)
        if f != x and (any(b == f for r in info[x].tries for b, _ in base.by_reading[r]) or (f in kept1 and set(info[f].tries) & set(info[x].tries))):
            why[x] = "fold"
    memo = {}

    def landing(x, busy=frozenset()):
        """落點：基底或留下→自己；S2n→目標的落點；原本的規則→基底異體詞；延伸→fold 的落點。"""
        if x in words or why.get(x) is None:
            return x
        if x in memo:
            return memo[x]
        assert x not in busy, x                     # 落點不能繞圈
        y = why[x]
        to = info[x].twin if y == "twin" else landing(target[x] if y == "s2n" else fold_w(x), busy | {x})
        memo[x] = to
        return to

    for w in sorted(cand):                          # 依詞的 code point 排序；核心照檔案順序接在基底後面
        if w not in info:
            continue
        syls = info[w].syls
        y, to = why[w], landing(w)
        if y == "twin":                             # the removed-variant row records the reading the twin was found at
            syls = list(info[w].twin_reading)
        # docs/spec/lexicon-and-packs.md §2.3：簡體寫法拿掉（簡體句轉換會變成另一個寫法、本身不在基底也不是萌典詞目），替代寫法記目標的落點
        if y == "s2n":
            removed.append(f"{w}\t{to}\t{'-'.join(syls)}\n")
            continue
        if y:                                       # docs/spec/lexicon-and-packs.md §2.3 的延伸規則：只是基底詞或留下的疊加層詞的異體寫法，就拿掉
            variant_removed.append(f"{w}\t{to}\t{'-'.join(syls)}\n")
            continue
        src = "wikt" if w in wikt else "zhwiki"
        rows += word_rows(w, [syls, *info[w].extra], SCORE[len(w)], src)
    if lexgap:
        rows += lexgap_rows(lexgap, words | {r.split("\t")[1] for r in rows} | other_layers(), length_scores(base), syllables, base.by_reading, fold_w,
                            [r.split("\t")[:2] for r in rows])
    phrase = conv[0] if conv else {}
    keep = twin_keep_list(words, syllables)
    rows, gone = prune(rows, lambda w: phrase_twin(w, phrase, words, moe, keep))   # 整詞的簡體寫法（每個字台灣也用，S2n 的句子判斷看不到）
    removed += gone
    rows, gone = prune(rows, drop_list(words).get)   # 審過的移除清單（overlay-drop.tsv）
    variant_removed += gone
    overlay_words = {r.split("\t")[1] for r in rows}
    assert not overlay_words & words                # 疊加層和基底的詞表交集必須是 0（手動詞由 manual_rows 自己檢查）
    rows += colloq_rows(rows)
    rows += tail_rows(words | overlay_words, length_scores(base), syllables, fixed=fixed_pairs(base))
    if pick:
        print(f"--moedict-readings: {len(kept_old)} words keep their reading because readings.py marks them CHECK or GAP"
              + (f" (listed in {reading_report})" if reading_report else " (give --reading-report to list them)"))
    if reading_report:
        with open(reading_report, "w", encoding="utf-8", newline="\n") as f:
            f.write("詞\t原讀音\t新讀音\t依據\n" + "".join(changed))
        print(f"reading report: {len(changed)} rows (readings that change, the CHECK and GAP words that keep theirs, the second rows and the base-tone rows), {reading_report}")
    if pick:
        print(f"--moedict-readings: {sum(fell_same.values())} words fell back to a later source (concised -> Moedict -> rules) and end on today's reading (not in the report): "
              + "; ".join(f"{k} {n}" for k, n in fell_same.most_common()))
        print(f"--moedict-readings: {len(jp_removed)} words with a Japanese-form character are not written (listed in {os.path.relpath(JP_REMOVED, ROOT)})")
    return rows, removed, variant_removed, jp_removed



def phrase_twin(w, phrase, words, headwords, keep=frozenset()):
    """docs/spec/lexicon-and-packs.md §2.3：w 整個詞是簡繁詞組表（STPhrases 加 tw-conv.tsv 選定的值）的鍵、值是另一個寫法、那個寫法在基底、
    w 不是萌典詞目，也不在台灣正常寫法例外清單 keep（overlay-twin-keep.tsv）裡 → 回那個寫法，否則 None。
    is_simplified 只看字（S 與標記字），「松散」「取舍」「船只」每個字台灣也用，句子判成繁體，表裡的 松散→鬆散 就沒人查；
    這類詞常因單字猜音而與基底目標不同調，所以不以讀音過濾，改由例外清單保住與目標寫法不同義的台灣正常寫法（如 系上、挨到）。
    只查整詞的鍵：最長比對會把 花卷市 改成 花捲市。目標要在基底（人工整理過的詞庫），目標只在疊加層的不動。"""
    w2 = phrase.get(w)
    return w2 if w2 and w2 != w and w2 in words and w not in headwords and w not in keep else None


def twin_keep_list(words, syllables, path=TWIN_KEEP):
    """overlay-twin-keep.tsv → {台灣正常寫法: 讀音 tuple}。每列三欄（詞、讀音（音節以空白分隔）、理由；# 與空行略過）；
    詞是純漢字（至少 2 字）且不在基底、同一個詞只能一列、讀音音節數等於字數且每個音節基底都有、理由非空，不符就中止並指出行號。
    沒有這個檔是空表。清單裡的詞即使在簡繁詞組表裡（如 系上→繫上、挨到→捱到），phrase_twin 也不拿掉。"""
    out = {}
    if not os.path.exists(path):
        return out
    with open(path, encoding="utf-8-sig") as f:
        for n, line in enumerate(f.read().splitlines(), 1):
            if line.startswith("#") or not line.strip():
                continue
            p = line.split("\t")
            if len(p) != 3:
                raise SystemExit(f"{path}:{n}: bad twin-keep row")
            w, reading, reason = p
            syls = reading.split(" ")
            if not (MANUAL_WORD.match(w) and len(w) >= 2 and w not in words and w not in out
                    and len(syls) == len(w) and all(s in syllables for s in syls) and reason.strip()):
                raise SystemExit(f"{path}:{n}: bad twin-keep row")
            out[w] = tuple(syls)
    return out


def drop_list(words, path=None):
    """overlay-drop.tsv → {移除詞: 基底的正確寫法或 '-'}。每列三欄（詞、基底的正確寫法或 -、備註；# 與空行略過）；
    詞非空、無前後空白、不等於 '-' 且不在基底、第 2 欄是 '-' 或在基底、備註非空、同一個詞只能一列，不符就中止並指出行號。
    沒有這個檔是空表。涵蓋錯字寫法（好高鶩遠 的 鶩 與 騖 不是異體字）與經審查移除的罕用／誤讀／非台詞條（無單一基底正確寫法時第 2 欄填 '-'）。"""
    path = DROP if path is None else path
    out = {}
    if not os.path.exists(path):
        return out
    with open(path, encoding="utf-8-sig") as f:
        for n, line in enumerate(f.read().splitlines(), 1):
            if line.startswith("#") or not line.strip():
                continue
            p = line.split("\t")
            if (len(p) != 3 or not p[0] or p[0] != p[0].strip() or p[0] == "-" or not p[2].strip()
                    or p[0] in words or (p[1] != "-" and p[1] not in words) or p[0] in out):
                raise SystemExit(f"{path}:{n}: bad drop row")
            out[p[0]] = p[1]
    return out


def prune(rows, twin):
    """rows 裡 twin(詞) 有回值的列都拿掉（一個詞的每一列，含變調列）。回 (留下的列, 被拿掉的紀錄「詞、落點、讀音」)。"""
    kept, gone = [], []
    for r in rows:
        key, w = r.split("\t")[:2]
        to = twin(w)
        if to:
            gone.append(f"{w}\t{to}\t{key}\n")
        else:
            kept.append(r)
    return kept, gone


def rebuild_tails(out=OUT, refilter=False, supplement=None):
    """保留 overlay-add.tsv 產生的列（標籤不是 manual、slang、colloq；`萌典補詞` 是固定資料，和 wikt、zhwiki 一樣原樣留著，docs/spec/lexicon-and-packs.md §2.7），套用 overlay-drop.tsv（drop_list），再重算 colloq 列與檔尾（manual、slang）；
    給只改了手動詞、網路用語或 overlay-drop.tsv 時用，不必有 dump。
    supplement（--tails-only --supplement）：函式，收提交的疊加層裡不是補詞的列、回補詞的列（run_supplement）；補詞的列接在留著的列後面、colloq 與檔尾之前，
    舊檔裡的補詞列先丟掉（所以重建兩次逐位元組相同）；不給時補詞列和其他產生的列一樣留著。
    refilter=True（--tails-only --refilter）另把完整建置才有的整詞簡體規則（phrase_twin，例外清單 overlay-twin-keep.tsv 裡的詞保留）套到留著的列：
    會呼叫 build_counts.load_conv() 與 moe_titles()，需要 OpenCC 表、tw-clean 表（或 SHANJIE_TW_CLEAN=off，見 docs/spec/models.md §9.8）與 SHANJIE_MOEDICT，缺了就中止。"""
    with open(out, encoding="utf-8") as f:
        lines = f.readlines()
    kept = [l for l in lines if l.rstrip("\n").split("\t")[3] not in ("manual", "slang", "colloq", *([SUPPLEMENT_SRC] if supplement else []))]
    base = ime.Lexicon(BASE)
    words, syllables = set(base.by_word), base_syllables(base)
    kept, _ = prune(kept, drop_list(words).get)     # 清單是 repo 裡的檔，不必有 dump：改了清單用 --tails-only 就生效
    if refilter:                                    # --refilter：完整建置才有的整詞簡體規則也套到留著的列（要 OpenCC 表、tw-clean 表或 SHANJIE_TW_CLEAN=off、萌典，缺了就中止）
        phrase, moe, keep = bc.load_conv()[0], moe_titles(), twin_keep_list(words, syllables)
        kept, gone = prune(kept, lambda w: phrase_twin(w, phrase, words, moe, keep))
        print(f"--refilter: {len(gone)} rows of {len({g.split(chr(9))[0] for g in gone})} words are whole-word Simplified forms of a base word")
    if supplement:
        kept += supplement([l for l in lines if l.rstrip("\n").split("\t")[3] != SUPPLEMENT_SRC])   # 萌典補詞列算進已提交的疊加層：補詞段按詞、按 fold 都不再為它們產生列
    return kept + colloq_rows(kept) + tail_rows(words | {l.split("\t")[1] for l in kept}, length_scores(base), syllables, fixed=fixed_pairs(base))


def colloq_rows(rows, table=None, penalty=None):
    """口語變調的疊字陰平化（docs/spec/decoder.md §8.7）：rows（產生的列）裡 tools/colloq-words.tsv 有的詞，每一列照 build_sandhi.colloq_variant 改讀音，
    分數 − COLLOQ_PENALTY，標籤 colloq，接在產生的列後面、手動列前面；已存在的（讀音, 詞）不寫，同一個新讀音取分數高的。"""
    table = build_sandhi.colloq_table() if table is None else table
    penalty = build_sandhi.COLLOQ_PENALTY if penalty is None else penalty
    existing = {tuple(r.split("\t")[:2]) for r in rows}
    best = {}
    for r in rows:
        reading, w, score, _ = r.rstrip("\n").split("\t")
        new = build_sandhi.colloq_variant(reading.split("-"), table[w]) if w in table else None
        key = ("-".join(new), w) if new else None
        if key and key not in existing and (key not in best or float(score) - penalty > best[key]):
            best[key] = float(score) - penalty
    return [f"{k[0]}\t{k[1]}\t{round(sc, 8)!r}\tcolloq\n" for k, sc in best.items()]


def fixed_pairs(base, sandhi=SANDHI_ADD):
    """基底與 sandhi-add.tsv 的（讀音, 詞）→ 分數：手動詞補基底詞的讀音時，產生的每一對都不能在這裡（docs/spec/lexicon-and-packs.md §2.9），
    補的讀音的分數不低於這個詞在這裡的最高分（tail_rows 的 refill）。
    sandhi-add.tsv 接在 overlay-add.tsv 後面當同一份疊加層文字，同一對出現在兩個檔的一般列，引擎載入失敗；colloq 列不查重複，
    但 build_sandhi.py 重產時會拿掉 sandhi-add.tsv 的那一列。"""
    pairs = {}
    for syls, entries in base.by_reading.items():
        for w, sc in entries:
            k = ("-".join(syls), w)
            pairs[k] = max(sc, pairs.get(k, sc))
    with open(sandhi, encoding="utf-8") as f:
        for l in f:
            p = l.rstrip("\n").split("\t")
            if len(p) >= 3:
                pairs[(p[0], p[1])] = max(float(p[2]), pairs.get((p[0], p[1]), float(p[2])))
    return pairs


def tail_rows(taken, scores, syllables, manual=MANUAL, slang=SLANG, fixed=None):
    """overlay-add.tsv 的檔尾：手動詞（manual），再接網路用語（slang，檔案存在才有）。網路用語也不能是名單層、任何 *-add.tsv 詞包或手動詞的詞。
    fixed＝fixed_pairs(base)：手動詞可以是基底詞（補讀音），只要它不在詞包、名單層，產生的（讀音, 詞）也都不在 fixed；空集合時手動詞照舊不能是基底詞。"""
    layers = other_layers()   # 名單層與每一個 *-add.tsv 詞包：同詞同讀音和它們重複，引擎整個載入失敗
    taken = taken | layers
    fixed, refill = fixed or {}, {}
    for (_, w), sc in fixed.items():
        if w not in layers:
            refill[w] = max(sc, refill.get(w, sc))
    rows = manual_rows(taken, scores, syllables, manual, refill=refill, fixed=fixed)
    if os.path.exists(slang):
        rows += slang_behind(manual_rows(taken | {r.split("\t")[1] for r in rows}, scores, syllables, slang, "slang"), boosted_words(slang))
    return rows


# docs/spec/lexicon-and-packs.md §2.10（用量多的寫法留第一）：同一個讀音有好幾個網路用語時，檔案裡排在前面的（論壇 A 用量多的）留第一，
# 後面的寫法分數再扣這個值、只當候選。1.0 是取整的保守值，和手動詞加分 0.75 同一個量級：兩個都加過分，扣 1.0 後一定排在後面。
SLANG_BEHIND = 1.0
BOOST_MAX = 3.0   # docs/spec/lexicon-and-packs.md §2.10：加分 min(3, ceil((gap + 0.25) * 2) / 2)


def boosted_words(path):
    """有第四欄加分的詞（網路用語）。"""
    with open(path, encoding="utf-8-sig") as f:
        return {l.split("\t")[0] for l in f if not l.startswith("#") and len(l.rstrip("\n").split("\t")) == 4}


def slang_behind(rows, boosted=frozenset()):
    """網路用語的列照檔案順序：一個讀音上第 k 個網路用語（k 從 0 起）的列，分數扣 k × SLANG_BEHIND。加分只能放在第一名（k = 0）：
    放在後面的列，加分 ≥ SLANG_BEHIND 時會和第一名打平或超過，違反「用量多的留第一」，所以中止。"""
    seen, out = {}, []
    for r in rows:
        key, w, score, tag = r.rstrip("\n").split("\t")
        words = seen.setdefault(key, [])
        if w not in words:
            words.append(w)
        k = words.index(w)          # 這個讀音上第 k 個網路用語（0 是第一名）：扣 k 倍，後面的寫法彼此也不同分
        if k and w in boosted:
            raise SystemExit(f"slang-add.tsv: {w!r} has a boost but is behind another word on {key} (rank {k}); a boost only goes on the first")
        if k:
            r = f"{key}\t{w}\t{round(float(score) - k * SLANG_BEHIND, 8)!r}\t{tag}\n"
        out.append(r)
    return out



def moe_primary_first():
    return readings.moe_primary()


def manual_words(paths=None):
    """overlay-manual.tsv 與 slang-add.tsv 的詞（手動詞、網路用語都接在產生的列後面，不能同詞）。沒有網路用語檔時只讀手動詞。"""
    out = set()
    for path in paths or (MANUAL, SLANG):
        if os.path.exists(path):
            with open(path, encoding="utf-8-sig") as f:
                out |= {l.split("\t")[0] for l in f.read().splitlines() if l.strip() and not l.startswith("#")}
    return out


Concised = collections.namedtuple("Concised", "syls variants")   # 簡編本一個詞名取的那一列：注音一式（音節 list）、[(變體類型, 變體注音 list)]
Pick = collections.namedtuple("Pick", "syls how extras fell listed tone", defaults=(None,))   # 讀音、依據、第二列們、退下來的原因（報告用）、字典有但不寫的變體 [(讀音, 標籤)]、簡編本給的本調列（沒有是 None）


def check_sha(path, sha, name):
    if sha256_file(path) != sha:
        sys.exit(f"SHA-256 mismatch for {name} ({path}); the file is not the pinned one")


def concised_syls(s):
    """簡編本的注音欄 → 音節 list（空白或全形空白分隔）；輕聲寫在音節前（˙ㄌㄜ），轉成 repo 的寫法（ㄌㄜ˙）。"""
    return [x[1:] + "˙" if x.startswith("˙") else x for x in re.split(r"[ \u3000]+", s.strip()) if x]


def load_concised(path=None):
    """教育部《國語辭典簡編本》xlsx（在 zip 裡）→ {詞名: Concised}。先核對 zip 的 SHA-256；只用標準庫。欄位照表頭找：字詞名、多音排序、注音一式、
    變體類型（表頭以此開頭；值 變／又音／語音／讀音）、變體注音。一個詞名有好幾列取多音排序最小的一列（同序取檔案順序在前）；
    變體只取這一列自己的。多音排序空白排最後。docs/spec/lexicon-and-packs.md §2.8。"""
    path = path or CONCISED
    check_sha(path, CONCISED_SHA256, "the concised dictionary")
    ns = "{http://schemas.openxmlformats.org/spreadsheetml/2006/main}"
    with zipfile.ZipFile(path) as z:
        x = zipfile.ZipFile(io.BytesIO(z.read(next(n for n in z.namelist() if n.endswith(".xlsx")))))
    strings = ["".join(t.text or "" for t in [*si.findall(f"{ns}t"), *si.findall(f"{ns}r/{ns}t")]) for si in ET.fromstring(x.read("xl/sharedStrings.xml"))]
    best, head = {}, {}
    for _, el in ET.iterparse(io.BytesIO(x.read("xl/worksheets/sheet1.xml"))):
        if el.tag != ns + "row":
            continue
        cells = {}
        for c in el:
            v = c.find(ns + "v")
            if v is not None:
                cells[re.match(r"[A-Z]+", c.get("r")).group()] = strings[int(v.text)] if c.get("t") == "s" else v.text
        el.clear()
        if not head:                                # 第一列是表頭
            head = {name: col for col, name in cells.items()}
            col = {k: next((c for n, c in head.items() if n.startswith(k)), None) for k in ("字詞名", "多音排序", "注音一式", "變體類型", "變體注音")}
            if missing := [k for k, c in col.items() if c is None]:
                sys.exit(f"the concised dictionary has no column {'、'.join(missing)} in its header; the file is not the pinned one")
            continue
        w, syls = cells.get(col["字詞名"], "").strip(), concised_syls(cells.get(col["注音一式"], ""))
        order = float(cells.get(col["多音排序"]) or math.inf)   # 空白排在所有有編號的列後面；float 容許 "1.0"
        if w and syls and (w not in best or order < best[w][0]):
            kind, var = cells.get(col["變體類型"], "").strip(), concised_syls(cells.get(col["變體注音"], ""))
            best[w] = (order, Concised(syls, [(kind, var)] if kind and var else []))
    return {w: c for w, (_, c) in best.items()}


def jp_drop_set(dict_chars, path=None):
    """docs/spec/lexicon-and-packs.md §2.8：OpenCC JPShinjitaiCharacters.txt 裡不是自己的對應字（新字體）、而且不在 dict_chars（簡編本與萌典所有詞條的字）的字。"""
    path = path or JP
    check_sha(path, JP_SHA256, "OpenCC JPShinjitaiCharacters.txt")
    out = set()
    with open(path, encoding="utf-8") as f:
        for line in f:
            if line.startswith("#") or "\t" not in line:
                continue
            k, vs = line.rstrip("\n").split("\t")
            if k not in vs.split() and k not in dict_chars:
                out.add(k)
    return out


def unusable(w, syls, syllables):
    """簡編本與萌典共用的條件：音節數等於字數、每個音節基底都有。合格回 None，否則回原因。"""
    if len(syls) != len(w):
        return "音節數不等於字數"
    return None if all(s in syllables for s in syls) else "有基底沒有的音節"


def concised_tone(w, c, syllables):
    """簡編本那一列的主讀音有輕聲，而某個「變」正是它的本調（只有主讀音輕聲的位置換成非輕聲，其餘音節相同、合 unusable 的條件）→ 那個變體；沒有回 None。"""
    neu = lambda s: s.endswith("˙")
    for kind, v in c.variants:
        if kind == "變" and len(v) == len(c.syls) and v != c.syls and all(a == b or (neu(a) and not neu(b)) for a, b in zip(c.syls, v)) \
                and not unusable(w, v, syllables):
            return v
    return None


def concised_variants(w, c, syllables):
    """簡編本那一列的變體 → (寫成第二列的讀音們, [(讀音, 標籤)] 不寫的)。變：只差 一／不 的不寫（overlay_rows 補變調列）；本調（concised_tone）不在這裡，當本調列；
    變體的輕聲位置以外每個音節都和主讀音相同、而且有音節變輕聲的，寫成第二列；其他不寫。語音：第二列。又音、讀音：不寫。要寫的都得合 unusable 的條件，不合就不寫、記原因。"""
    extra, listed = [], []
    tone = concised_tone(w, c, syllables)
    for kind, v in c.variants:
        if kind in ("又音", "讀音"):
            listed.append((v, f"簡編本{kind}（不寫）"))
            continue
        if kind == "變":
            if v == tone:
                continue
            same = len(v) == len(c.syls)
            if same and all(a == b or (i < len(w) and w[i] in "一不") for i, (a, b) in enumerate(zip(c.syls, v))):
                continue
            neu = lambda s: s.endswith("˙")
            if not (same and all(a == b or (neu(b) and not neu(a)) for a, b in zip(c.syls, v)) and any(neu(b) and not neu(a) for a, b in zip(c.syls, v))):
                listed.append((v, "簡編本變（不是輕聲也不是 一／不 變調，不寫）"))
                continue
        why = unusable(w, v, syllables)
        if why:
            listed.append((v, f"簡編本{kind}（{why}，不寫）"))
        else:
            extra.append(v)
    return extra, listed


def dict_pick(w, concised, moe, syllables, fold_w):
    """字典給 w 的讀音：簡編本 → 萌典第一讀音（詞和 fold_w 正規化後的詞都查；寫出的詞不變）。每一邊都要合 unusable 的條件，不合就退到下一個，
    原因記在 fell。兩邊都沒有回 Pick(None, …)。讀音還沒套 normalize。"""
    fell = []
    for tag, table, name in (("concised", concised, "簡編本"), ("moedict", moe, "萌典")):
        for k in dict.fromkeys((w, fold_w(w))):
            e = table.get(k)
            if e is None:
                continue
            main = list(e.syls) if tag == "concised" else list(e)
            why = unusable(w, main, syllables)
            if why:
                fell.append(f"{name}不合：{why}")
                continue
            extras, listed = concised_variants(w, e, syllables) if tag == "concised" else ([], [])
            return Pick(main, tag, extras, "；".join(fell) or None, listed, concised_tone(w, e, syllables) if tag == "concised" else None)
    return Pick(None, None, [], "；".join(fell) or None, [])


TONE_MARKS = "ˊˇˋ˙"


def rime(syl):
    """音節去掉聲調符號（一聲沒有符號）。"""
    return syl.rstrip(TONE_MARKS)


def base_tones(path=BASE):
    """字 → [(讀音, 分數)]：基底裡這個字當單字詞的非輕聲讀音，照這個字自己的列在 mcbpmf-data.txt 裡的順序。輕聲換本調用（tone_row）。"""
    out = collections.defaultdict(list)
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.split()
            if line[0] in "#_" or len(parts) != 3 or len(parts[1]) != 1 or "-" in parts[0] or parts[0].endswith("˙"):
                continue
            out[parts[1]].append((parts[0], float(parts[2])))
    return out


def tone_row(w, syls, tones, given=None):
    """syls 有輕聲時回 (換成本調的讀音 list 或 None, 依據)，沒有輕聲回 (None, None)。依據：簡編本變（given，簡編本自己給的本調，直接用它）／同韻最高分
    （有的位置沒有同韻讀音，那個位置保留輕聲，依據另註）／沒有同韻的非輕聲讀音（沒有任何位置能換：回 None，不寫第二列）。
    本調的規則和 docs/spec/decoder.md §8.3 相同：輕聲音節的本調＝這個字的非輕聲單字讀音裡同韻（去掉聲調符號後相同）分數最高的；
    平手取這個字自己的列在 mcbpmf-data.txt 裡最前面的（tones 的串列順序，max 取第一個）；沒有同韻的非輕聲讀音時那個位置保留輕聲
    （核心不收沒有聲調的 ㄉㄜ、ㄌㄜ，一聲的後備寫了也打不到）。結果過 normalize。"""
    pos = [i for i, s in enumerate(syls) if s.endswith("˙")]
    if not pos:
        return None, None
    if given:
        return normalize(w, given), "簡編本變"
    out, kept = list(syls), False
    for i in pos:
        same = [x for x in tones.get(w[i], ()) if rime(x[0]) == rime(syls[i])]
        if same:
            out[i] = max(same, key=lambda x: x[1])[0]
        else:
            kept = True
    if out == list(syls):
        return None, "沒有同韻的非輕聲讀音"
    return normalize(w, out), "同韻最高分，其他輕聲位置保留輕聲" if kept else "同韻最高分"


def word_rows(w, readings, score, src):
    """一個詞的幾個讀音（第一個在前，同分）各自過 overlay_rows；同一個（讀音, 詞）只留第一列。"""
    out, seen = [], set()
    for syls in readings:
        for r in overlay_rows(w, syls, score, src):
            if r.split("\t")[0] not in seen:
                seen.add(r.split("\t")[0])
                out.append(r)
    return out


# docs/spec/lexicon-and-packs.md §2.8 驗收：國文導師判讀規則類 34 個，錯的 10 個集中在這幾個字——
# 為（作為、頗為 讀 ㄨㄟˊ）、町（台灣的町名讀 ㄉㄧㄥ）、蛤（貝類 ㄍㄜˊ）、吧（迪吧 是 bar）、萎、凊（規則選到大陸音）。規則改音時這幾個字保留原讀音。
RULE_KEEP_CHARS = frozenset("為町蛤吧萎凊")


def reading_picker(base, syllables, moe, concised, fold_w):
    """--moedict-readings：詞 → Pick。字典（簡編本，再萌典第一讀音）有收且合 unusable 的條件就用字典；其餘用 readings.Reader；
    都套 normalize（一、不、法、和 回到審訂表的本調，變調列由 overlay_rows 加）。讀不出回 Pick(None, …)。
    readings.py 判成 CHECK（有歧義）或 GAP 的詞回 (它的暫用讀音, "CHECK" 或 "GAP")，build() 讓它保留原本的讀音（只列進報告）。"""
    reader = readings.make_reader(base, rule_3b=True)    # the SJ-LM-7 lexicon steps use rule 3b (docs/spec/lexicon-and-packs.md §2.8)

    def pick(w):
        p = dict_pick(w, concised, moe, syllables, fold_w)
        if p.syls:
            syls = normalize(w, p.syls)
            return p._replace(syls=syls, extras=[e for e in (normalize(w, x) for x in p.extras) if e != syls])
        out, notes, gaps = reader.read(w)
        if not out:
            return p
        out = normalize(w, out)
        today = base.to_syllables(w)
        if today is not None:                       # 規則不改這幾個字的讀音（那個位置保留原讀音）
            today = normalize(w, today)
            out = [t if c in RULE_KEEP_CHARS else o for c, o, t in zip(w, out, today)]
        return p._replace(syls=out, how="GAP" if gaps else "CHECK" if notes else "readings.py")
    return pick


def other_layers():
    """名單與所有詞包的字串：疊加層的詞不能和它們相交（pack-oov：詞包字串和各層沒有交集）。"""
    out = set()
    for p in [NAMES, *sorted(glob.glob(os.path.join(PACKS, "*-add.tsv")))]:
        out |= pack_words(p)
    return out


def load_cedict(path=None):
    """CC-CEDICT（cedict_1_0_ts_utf-8_mdbg.txt.gz）的繁體詞頭（每行第一欄，# 開頭的是說明）。先核對 SHA-256；不取拼音與釋義（docs/spec/lexicon-and-packs.md §2.14）。"""
    path = path or CEDICT
    if not os.path.exists(path):
        sys.exit(f"CC-CEDICT is missing: {path}\nput cedict_1_0_ts_utf-8_mdbg.txt.gz (MDBG, the 2026-11-30 version, SHA-256 {CEDICT_SHA256}) there; MDBG only serves the newest version")
    check_sha(path, CEDICT_SHA256, "CC-CEDICT")
    with gzip.open(path, "rt", encoding="utf-8") as f:
        return {l.split(" ", 1)[0] for l in f if l.strip() and not l.startswith("#")}


def load_zhwiki_titles():
    with gzip.open(fetch("zhwiki"), "rt", encoding="utf-8") as f:
        return {l.rstrip("\n") for l in f}


def _open_text(path):
    return gzip.open(path, "rt", encoding="utf-8", errors="replace") if path.endswith(".gz") else open(path, encoding="utf-8", errors="replace")


_CAND, _LENS, _FIRST = frozenset(), (), frozenset()


def _count_chunk(lines):
    n = collections.Counter()
    for line in lines:
        for i, c in enumerate(line):
            if c in _FIRST:
                for L in _LENS:
                    if i + L > len(line):           # 行尾的切片會被截短，截短後可能剛好等於另一個較短的候選：不是這一行的子字串，不數
                        break
                    if line[i:i + L] in _CAND:
                        n[line[i:i + L]] += 1
    return n


def _init_count(cand, lens):
    global _CAND, _LENS, _FIRST
    _CAND, _LENS, _FIRST = cand, lens, frozenset(c[0] for c in cand)


def _chunks(paths, size=5000):
    buf = []
    for p in paths:
        with _open_text(p) as f:
            for line in f:
                buf.append(line.rstrip("\n"))
                if len(buf) == size:
                    yield buf
                    buf = []
    if buf:
        yield buf


def count_substrings(paths, candidates, jobs=1):
    """candidates 在 paths（一行一段文字）裡的子字串出現次數（重疊也算，跨行不算）。"""
    cand, lens = frozenset(candidates), tuple(sorted({len(c) for c in candidates}))
    total = collections.Counter()
    if jobs <= 1:
        _init_count(cand, lens)
        for c in _chunks(paths):
            total.update(_count_chunk(c))
        return total
    with multiprocessing.Pool(jobs, initializer=_init_count, initargs=(cand, lens)) as pool:
        for n in pool.imap_unordered(_count_chunk, _chunks(paths)):
            total.update(n)
    return total


def supplement(committed, cedict, zhwiki, count, base, pick, tones, jp_drop, conv):
    """來源「補詞」（docs/spec/lexicon-and-packs.md §2.14）：回 (rows, removed, stats)。committed＝提交的疊加層的列（不含補詞、含所有其他標籤）；
    cedict、zhwiki＝兩邊的標題集合（沒過濾過）；count(候選) → (維基文字的次數, 非維基語料的次數)，兩個 Counter；pick＝reading_picker 的結果；tones＝base_tones()；
    jp_drop＝jp_drop_set 的結果；conv＝bc.load_conv() 的結果（或 None）。
    順序寫死，每一步只看前一步留下的候選：1 過濾 → 2 讀音 → 3 日文字形 → 4 用量 → 5 S2n 與 twin → 6 fold → 7 phrase_twin → 8 overlay-drop.tsv。
    不給辭典詞目任何豁免：粵語字、S2n、phrase_twin 三處用到詞目的地方都是空集合。removed＝[(步驟, 詞, 說明)]（步驟 1 與 4 只計數）。"""
    words = set(base.by_word)
    chars = {w for w in words if len(w) == 1}
    syllables, scores = base_syllables(base), length_scores(base)
    fold = {**bc.MERGE, **bc.FOLD}
    fold_w = lambda t: "".join(fold.get(c, c) for c in t)
    overlay = collections.defaultdict(set)          # 提交的疊加層詞 → 它在所有列的讀音
    for r in committed:
        reading, w = r.split("\t")[:2]
        overlay[w].add(tuple(reading.split("-")))
    taken = words | set(overlay) | other_layers() | manual_words()
    src = {w: "cedict" for w in cedict}
    for w in zhwiki:
        src[w] = "both" if w in src else "wiki"
    drop = collections.Counter()                    # 步驟 → 拿掉的個數（含沒有逐詞記錄的步驟 1、4）
    removed, info = [], {}                          # info：詞 → (要寫的讀音們, 判斷用的讀音們, 讀音來源)

    def lose(step, w, why):
        drop[step] += 1
        removed.append((step, w, why))

    for w in sorted(src):                           # 步驟 1：過濾（讀音要音節數等於字數、每個音節基底都有）
        if not (MANUAL_WORD.match(w) and 2 <= len(w) <= SUPPLEMENT_MAX_LEN):
            drop["1 not-han-2-10"] += 1
        elif w in taken:
            drop["1 taken"] += 1
        elif not all(c in chars for c in w):
            drop["1 char-not-base"] += 1
        elif any(c in bc.TRAD_SIMP_ONLY for c in w):
            drop["1 simp-only"] += 1
        elif cantonese(w, frozenset()):             # 辭典詞目不豁免：含粵語字就不收
            drop["1 canto"] += 1
        elif (old := base.to_syllables(w)) is None:
            drop["1 no-reading"] += 1
        else:
            old = normalize(w, old)
            p = pick(w)                             # 步驟 2 的讀音（和 --moedict-readings 同一套；CHECK／GAP 與讀不出時用 to_syllables 加 normalize 的讀音）
            use = p.syls and p.how not in ("CHECK", "GAP")
            syls, extras = (p.syls, p.extras) if use else (old, [])
            how = p.how or "base"                   # concised／moedict／readings.py／CHECK／GAP；字典與規則都讀不出是 base
            if unusable(w, syls, syllables):
                drop["1 reading"] += 1
                continue
            tone, _ = tone_row(w, syls, tones, p.tone)
            allr = ([tone] if tone else []) + [syls, *extras]
            tries = list(dict.fromkeys([*map(tuple, allr), tuple(old)]))
            info[w] = (allr, tries, how)
    drop["1 kept"] = len(info)
    for w in sorted(info):                          # 步驟 2：要寫的每個讀音（本調列、第二列）也要合條件
        if bad := next((r for r in info[w][0] if unusable(w, r, syllables)), None):
            lose("2", w, " ".join(bad))
            del info[w]
    for w in sorted(info):                          # 步驟 3：日文字形（字層級，只用來排除）
        if hit := next((c for c in w if c in jp_drop), None):
            lose("3", w, hit)
            del info[w]
    wiki_n, other_n = count(set(info))              # 步驟 4：用量
    for w in sorted(info):
        if not (wiki_n[w] + other_n[w] >= SUPPLEMENT_MIN_ALL if src[w] != "wiki" else other_n[w] >= SUPPLEMENT_MIN_OTHER):
            drop["4"] += 1
            del info[w]
    phrase = conv[0] if conv else {}
    for w in sorted(info):                          # 步驟 5：S2n（不看是不是辭典詞目，也不需要落點）與 twin（基底有讀音和讀音組相交、fold 後相同的詞）
        if conv and bc.is_simplified(w) and (w2 := bc.convert(w, *conv)) != w:
            lose("5 s2n", w, w2)
            del info[w]
        elif twin := next((b for r in info[w][1] for b, _ in base.by_reading.get(r, ()) if fold_w(b) == fold_w(w)), None):
            lose("5 twin", w, twin)
            del info[w]
    kept5 = dict(info)
    for w in sorted(kept5):                         # 步驟 6：fold；落點是基底詞、提交的疊加層詞，或步驟 5 留下的補詞候選（被步驟 3、4、5 拿掉的不算）
        f, tries = fold_w(w), set(kept5[w][1])
        if f != w and (any(f == b for r in tries for b, _ in base.by_reading.get(r, ())) or overlay.get(f, set()) & tries
                       or (f in kept5 and set(kept5[f][1]) & tries)):
            lose("6", w, f)
            del info[w]
    keep = twin_keep_list(words, syllables)
    for w in sorted(info):                          # 步驟 7：整詞的簡體寫法（辭典詞目是空集合）
        if to := phrase_twin(w, phrase, words, frozenset(), keep):
            lose("7", w, to)
            del info[w]
    dropped = drop_list(words)
    for w in sorted(info):                          # 步驟 8：審過的移除清單
        if w in dropped:
            lose("8", w, dropped[w])
            del info[w]
    rows = [r for w in sorted(info) for r in word_rows(w, info[w][0], scores[len(w)], SUPPLEMENT_SRC)]
    return rows, removed, {"drop": drop, "words": {w: (src[w], info[w][2]) for w in info}, "usage": (wiki_n, other_n)}


def run_supplement(committed, wiki, corpus, jobs):
    """--supplement：載入來源與讀音依據，跑 supplement()，把拿掉的詞寫進 build/overlay/overlay-supplement-removed.tsv，印規模。回補詞的列。"""
    base = ime.Lexicon(BASE)
    syllables = base_syllables(base)
    conv = bc.load_conv()
    fold = {**bc.MERGE, **bc.FOLD}
    fold_w = lambda t: "".join(fold.get(c, c) for c in t)
    concised = load_concised()
    pick = reading_picker(base, syllables, moe_primary_first(), concised, fold_w)
    jp = jp_drop_set({c for t in [*concised, *moe_titles()] for c in t})
    count = lambda cand: (count_substrings([wiki], cand, jobs), count_substrings(corpus, cand, jobs))
    rows, removed, st = supplement(committed, load_cedict(), load_zhwiki_titles(), count, base, pick, base_tones(), jp, conv)
    os.makedirs(os.path.dirname(SUPPLEMENT_REMOVED), exist_ok=True)
    with open(SUPPLEMENT_REMOVED + ".tmp", "w", encoding="utf-8", newline="\n") as f:
        f.write("步驟\t詞\t落點或觸發字或讀音\n" + "".join(f"{a}\t{b}\t{c}\n" for a, b, c in removed))
    os.replace(SUPPLEMENT_REMOVED + ".tmp", SUPPLEMENT_REMOVED)
    by = collections.Counter(v for v in st["words"].values())
    print(f"--supplement: {len(st['words'])} words, {len(rows)} rows; by candidate source and reading source {dict(sorted(by.items()))}")
    print(f"--supplement: removed per step {dict(sorted(st['drop'].items()))} (steps 2, 3, 5-8 listed in {os.path.relpath(SUPPLEMENT_REMOVED, ROOT)})")
    return rows


def cantonese(w, headwords):
    """canto-prune：詞含 CANTO_CHARS 任一字、又不是 headwords（萌典詞目）裡的詞。手動詞不套用（manual_rows 不呼叫它）。"""
    return not CANTO_CHARS.isdisjoint(w) and w not in headwords


def length_scores(base):
    """長度 → 基底同字數詞條分數的第 25 百分位；某長度的基底詞條少於 1,000 條就沿用上一個長度（5 字以上才會發生）。
    2–4 字就是 SCORE；build_acg_pack.scores 也用這一個。"""
    sc = {}
    for n in range(2, 11):
        got = sorted(s for syls, ents in base.by_reading.items() if len(syls) == n for _, s in ents)
        sc[n] = got[len(got) // 4] if len(got) >= 1000 else sc[n - 1]
    return sc


def base_syllables(base):
    return {s for syls in base.by_reading for s in syls}


def pack_words(path=PACK):
    with open(path, encoding="utf-8") as f:
        return {l.split("\t")[1] for l in f}


def names_words(path=NAMES):
    with open(path, encoding="utf-8") as f:
        return {l.split("\t")[1] for l in f if "\t" in l}


def manual_rows(taken, scores, syllables, path=MANUAL, tag="manual", refill=None, fixed=frozenset()):
    """overlay-manual.tsv 的列（詞、讀音、備註；# 開頭與空行略過），照檔案順序。每列都要：三欄（網路用語可以有第四欄，見最後）；詞是純漢字、字數在 scores 裡（2 字以上）、
    不在 taken（基底、疊加層、詞包）；讀音的音節數等於字數，每個音節都是基底有的音節。產生的列（含 overlay_rows 自動加的變調列）
    同一個（讀音, 詞）不能出現兩次。不符就中止並指出行號。分數＝scores[字數]＋MANUAL_BONUS＋可選的第四欄「加分」（只有網路用語，tag="slang"；
    0.5 的倍數、0 < 加分 ≤ BOOST_MAX；網路用語輸給沒人這樣講的組合時加分，見 docs/spec/lexicon-and-packs.md §2.10）。
    refill（詞 → 它在基底與 sandhi-add.tsv 的最高分）裡的詞（基底詞，不在詞包與名單層）在 taken 裡也收，但產生的每一個（讀音, 詞）都不能在
    fixed（基底與 sandhi-add.tsv）：這種列是補讀音（§2.9），分數取上面的分數與那個最高分的較大者（同一個詞換一個讀音，常用的程度不變）。"""
    refill = refill or {}
    rows, seen = [], set()
    with open(path, encoding="utf-8-sig") as f:
        lines = f.read().splitlines()
    for n, line in enumerate(lines, 1):
        if line.startswith("#") or not line.strip():
            continue
        fields = line.split("\t")
        ok = len(fields) in (3, 4)
        boost = 0.0
        if ok and len(fields) == 4:
            try:
                boost = float(fields[3])
            except ValueError:
                ok = False
            ok = ok and tag == "slang" and math.isfinite(boost) and 0 < boost <= BOOST_MAX and (boost * 2).is_integer()
        if ok:
            w, reading = fields[:2]
            syls = reading.split(" ")
            ok = bool(MANUAL_WORD.match(w)) and len(w) in scores and len(syls) == len(w) and all(s in syllables for s in syls) and (w not in taken or w in refill)
        if not ok:
            raise SystemExit(f"{path}:{n}: bad manual row")
        score = scores[len(w)] + MANUAL_BONUS + boost
        if w in refill:
            score = max(score, refill[w])
        for r in overlay_rows(w, syls, round(score, 8), tag):
            key = tuple(r.split("\t")[:2])
            if key in fixed:
                raise SystemExit(f"{path}:{n}: {w!r} already has the reading {key[0]} in the base lexicon or sandhi-add.tsv (sandhi rows count)")
            if key in seen:
                raise SystemExit(f"{path}:{n}: {w!r} repeats a reading already listed (sandhi rows count)")
            seen.add(key)
            rows.append(r)
    return rows


def lexgap_rows(path, taken, scores, syllables, by_reading, fold_w, earlier=()):
    """--lexgap：LEXGAP 詞表（overlay 格式）→ 列。每個詞的第一列起，不是前一個主要列的變調列的，都當主要讀音，經 overlay_rows 寫出（變調列照規則重寫）；
    分數＝scores[字數]。taken：基底、前面各來源、名單層與詞包的詞。earlier：前面各來源的 [讀音, 詞]，異體判斷也比對它們。任何一項不符就中止並指出行號。"""
    out, seen, sandhi = [], set(), {}
    by_read = collections.defaultdict(set)           # 讀音（以 - 連）→ 前面已寫的詞
    for reading, w in earlier:
        by_read[reading].add(w)
    with open(path, encoding="utf-8-sig") as f:
        lines = f.read().splitlines()
    for n, line in enumerate(lines, 1):
        if line.startswith("#") or not line.strip():
            continue
        p = line.split("\t")
        ok = len(p) == 4 and p[3] == "lexgap" and bool(MANUAL_WORD.match(p[1]))
        if ok:
            w, syls = p[1], p[0].split("-")
            ok = len(w) in scores and len(syls) == len(w) and all(s in syllables for s in syls)
        if not ok:
            raise SystemExit(f"{path}:{n}: bad lexgap row")
        if syls == sandhi.get(w):                    # the file's own sandhi row of the main row before it; overlay_rows writes it
            continue
        if w in taken:
            raise SystemExit(f"{path}:{n}: {w!r} is already in the base, a layer or a pack")
        twin = next((b for b, _ in by_reading.get(tuple(syls), ()) if b != w and fold_w(b) == fold_w(w)), None) \
            or next((b for b in by_read[p[0]] if b != w and fold_w(b) == fold_w(w)), None)   # w itself on the same reading is the seen check below
        if twin:
            raise SystemExit(f"{path}:{n}: {w!r} is a variant of {twin!r} on the same reading")
        sandhi[w] = sandhi_variant(w, syls)
        for r in overlay_rows(w, syls, scores[len(w)], "lexgap"):
            key = tuple(r.split("\t")[:2])
            if key in seen:
                raise SystemExit(f"{path}:{n}: {w!r} repeats a reading already listed (sandhi rows count)")
            seen.add(key)
            by_read[key[0]].add(w)
            out.append(r)
    return out


def main():
    ap = argparse.ArgumentParser()
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--tails-only", action="store_true", help="不讀 dump：保留 overlay-add.tsv 產生的列、套 overlay-drop.tsv，並重算 colloq 與檔尾的手動詞與網路用語")
    ap.add_argument("--refilter", action="store_true", help="（搭配 --tails-only）留著的列也套整詞簡體規則；要 OpenCC 表、tw-clean 表（或 SHANJIE_TW_CLEAN=off）與 SHANJIE_MOEDICT")
    ap.add_argument("--moedict-readings", action="store_true")
    ap.add_argument("--reading-report", metavar="PATH")
    ap.add_argument("--lexgap", metavar="FILE")
    ap.add_argument("--supplement", action="store_true", help="（搭配 --tails-only）追加來源「補詞」：CC-CEDICT 與中文維基標題，過八步，只追加、不改現有的列")
    ap.add_argument("--supplement-wiki", metavar="FILE", help="（搭配 --supplement）維基文字，一行一段")
    ap.add_argument("--supplement-corpus", nargs="+", metavar="FILE", help="（搭配 --supplement）非維基語料，一行一段")
    ap.add_argument("--jobs", type=int, default=None, help="（搭配 --supplement）數子字串用幾個程序，預設 1")
    a = ap.parse_args()
    if a.reading_report and not a.moedict_readings:
        ap.error("--reading-report needs --moedict-readings")
    if a.lexgap == "":
        ap.error("--lexgap needs a file")
    if a.lexgap and a.tails_only:
        ap.error("--lexgap needs a full build, not --tails-only")
    if a.refilter and not a.tails_only:
        ap.error("--refilter needs --tails-only (a full build applies the rule itself)")
    if a.supplement and not (a.tails_only and a.supplement_wiki and a.supplement_corpus):
        ap.error("--supplement needs --tails-only, --supplement-wiki and --supplement-corpus (it only appends)")
    if (a.supplement_wiki or a.supplement_corpus or a.jobs is not None) and not a.supplement:
        ap.error("--supplement-wiki, --supplement-corpus and --jobs need --supplement")
    if a.tails_only:
        rows = rebuild_tails(refilter=a.refilter, supplement=(lambda committed: run_supplement(committed, a.supplement_wiki, a.supplement_corpus, a.jobs or 1)) if a.supplement else None)
        with open(OUT + ".tmp", "w", encoding="utf-8") as f:
            f.writelines(rows)
        os.replace(OUT + ".tmp", OUT)
        print(f"wrote {len(rows)} rows to {os.path.relpath(OUT, ROOT)} (tails only)")
        return
    rows, removed, variant_removed, jp_removed = build(a.moedict_readings, a.reading_report, a.lexgap)
    outputs = [(OUT, rows), (REMOVED, removed), (VARIANT_REMOVED, variant_removed)] + ([(JP_REMOVED, jp_removed)] if a.moedict_readings else [])   # 日文寫法檔只有 --moedict-readings 才有
    if a.check:
        # The shipped overlay must match; the removal reports live in build/overlay/ (untracked), so each is compared only when present.
        same = os.path.exists(OUT) and open(OUT, encoding="utf-8").readlines() == rows
        for path, lines in outputs[1:]:
            if os.path.exists(path):
                same = same and open(path, encoding="utf-8").readlines() == lines
            else:
                print(f"{os.path.relpath(path, ROOT)} not present: not compared")
        print(f"{len(rows)} rows, {len(removed)} removed, {len(variant_removed)} variant-removed"
              + (f", {len(jp_removed)} jp-removed" if a.moedict_readings else "") + f"; {'matches' if same else 'DIFFERS FROM'} the files in the repo")
        sys.exit(0 if same else 1)
    os.makedirs(os.path.dirname(VARIANT_REMOVED), exist_ok=True)
    if not a.moedict_readings and os.path.exists(JP_REMOVED):   # 預設的疊加層不拿掉日文寫法：舊檔會寫著已經回到疊加層的詞
        os.remove(JP_REMOVED)
    for path, lines in outputs:
        with open(path + ".tmp", "w", encoding="utf-8") as f:
            f.writelines(lines)
        os.replace(path + ".tmp", path)
    print(f"wrote {len(rows)} rows to {os.path.relpath(OUT, ROOT)}, {len(removed)} removed rows to {os.path.relpath(REMOVED, ROOT)}, {len(variant_removed)} variant-removed rows to {os.path.relpath(VARIANT_REMOVED, ROOT)}"
          + (f", {len(jp_removed)} jp-removed rows to {os.path.relpath(JP_REMOVED, ROOT)}" if a.moedict_readings else ""))


if __name__ == "__main__":
    main()
