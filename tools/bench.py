#!/usr/bin/env python3
"""S-bench: cross-version benchmark (docs/spec/evaluation.md §7).

  tools/bench.py run <ref>... [--label L] [--base REF] [--lm FILE] [--private-root DIR] [--legacy-repo PATH]
  tools/bench.py reference [--private-root DIR]
  tools/bench.py check-static [--json FILE]
  tools/bench.py run --suite v2 <ref>... [--as VERSION] [--override-packs off] [--private-root DIR] [--legacy-repo PATH]   (docs/spec/evaluation.md §7)
  tools/bench.py table [--md FILE]

`run` exports each ref with `git archive`, builds its CLI and the key replay, scores the frozen suite with that
version's own CLI (always `--rows`, never `--dev`), compares with the previous row and writes
eval/bench/results/<label>.json. A ref that names a version released before this repository (LEGACY_SHA) is exported from
the legacy clone given by --legacy-repo (or SHANJIE_LEGACY_REPO) at the commit the table names, never from this repository. `reference` (docs/spec/evaluation.md §7.8) scores the CURRENT checkout's unigram decoder on the base
lexicon only (`--no-overlay`, no --lm) into eval/bench/results/reference-mcbpmf.json, recomputing only when the commit or a
fingerprint changed. `check-static` verifies that eval/bench/static/typing-test.json is consistent with itself (docs/spec/evaluation.md §7.8).
`table` writes the public-set part of every results JSON (version rows), the reference row and the static section to
site/data/bench.json, which the site's /benchmark page draws (docs/spec/evaluation.md §7.11), and the full markdown table of the same
data (private sets included) to --md FILE or $SHANJIE_TABLES/benchmark.md, never inside this repository; without either it writes
only the JSON.
`run --suite v2` measures each version with its shipped settings (VERSIONS2) and writes eval/bench/results/v2-<label>.json;
`table` appends the suite-v2 section after the suite-v1 text (which stays byte for byte the same).
Never reads eval/holdout/. Every private path is derived from --private-root.
"""
import argparse, datetime, functools, hashlib, json, math, os, platform, re, shutil, statistics, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SUITE = os.path.join(ROOT, "eval/bench/suite-v1")
RESULTS = os.path.join(ROOT, "eval/bench/results")
REFERENCE = "reference-mcbpmf.json"  # not a version file: `run` bookkeeping and the version rows skip it
STATIC = os.path.join(ROOT, "eval/bench/static/typing-test.json")
EXTERNAL = os.path.join(ROOT, "eval/bench/external")  # other models scored on our candidates (not versions of 善解)
BASE_LEXICON = os.path.join(ROOT, "data/lexicon/mcbpmf-data.txt")
CACHE_ROOT = os.path.expanduser(os.environ.get("SHANJIE_CACHE", "~/.cache/shanjie"))   # SHANJIE_CACHE: the cache folder (default ~/.cache/shanjie)
CACHE = os.path.join(CACHE_ROOT, "bench")
TUNE = os.path.join(CACHE_ROOT, "work", "s2", "tune")
DEFAULT_PRIVATE = os.environ.get("SHANJIE_PRIVATE", "")   # SHANJIE_PRIVATE: the private-data folder; empty = no private sets are read
DEFAULT_LM = [os.path.join(ROOT, "data/lm/bigram.sjlm")]

# Suite v1 (frozen). Changing any file means a new suite version, not an edit of these hashes.
VARIANTS_SHA = "50cb44bd0f1fa33c48624bc0185d03d4e87e99107bc15971d638528bcf69cdb3"
# name -> (file, sha256, profiles, private). dev302 = eval/dev/*.txt sorted, minus user-typing.txt, 3-field rows, first 302.
SETS = {
    "dev302": (os.path.join(SUITE, "dev302.txt"), "603850e444efee38b8c121e3d666d6c540acd3a27d5a6a5070a78a962dd98456", ["chat", "formal"], False),
    "typing76": (os.path.join(SUITE, "typing76.txt"), "c061f66dfade21996803137320aa986a81a3e72e3e4e1dd559abd5dc04b68d08", ["chat", "formal"], False),
    "probe": (os.path.join(SUITE, "probe.txt"), "75aac33877ddd7907cdd6789c6da6a0f3b7c775c8c6dfa6c752a5f3e87ab6801", ["chat"], False),
    "cvtune": (os.path.join(TUNE, "cvtune.txt"), "fd632479fa3819c4a6d8f21e8b9358fc636f65e9c308c58ec303afb7dc887f89", ["chat"], False),
    "wikitune": (os.path.join(TUNE, "wikitune.txt"), "f76c49887b6e0b3c527c71a305cd8f2eec470ea3207dd6ee80b793cc45beea76", ["chat"], False),
    "discordtune": ("discord-tune-rows.txt", None, ["chat"], True),  # file name under --private-root; hash recorded, not pinned
}
VARIANTS = os.path.join(SUITE, "variants.tsv")

# Versions released before this repository began. Every `v*` tag of this repository points at one new first commit, so a tag
# name cannot say which tree a version was built from: the commit each tag pointed at in the legacy repository is written here
# (the legacy repo's `git rev-parse <tag>^{commit}`), and `Ver` exports these versions from a legacy clone at exactly that commit.
# Not the commit a result was measured at: v0.6.1 was measured at 9c88b87f (results JSON), the tag is 7fdc88a1.
LEGACY_SHA = {
    "v0.1.0": "b0d2871e16842ec643bbc7b699d8c01bc2827184",
    "v0.1.1": "1cc9b85ccd9e31ceea8350b12f39c3f49318db46",
    "v0.1.2": "eae57e298806d67f958c1fb0172dd8456131655f",
    "v0.2.0": "9e16c691faca1ae268f31a2e3bee24253b1069ab",
    "v0.2.1": "5ae8c8464898b437d4262a2b70231a43504a0c40",
    "v0.3.0": "40bc0c169f8fb74f2c488521868ec75441f0966f",
    "v0.4.0": "729a858bd95729a1c9c6b9d412cc4f9c1e71bf38",
    "v0.4.1": "98e50286f87090c860396fafd6ca098cb864f56b",
    "v0.4.2": "c1323ea7765aeb0228b0156cf1d1ee0bbff2400a",
    "v0.4.3": "c6d05150f10ecf5f52a7d1bf7f791d41a1299584",
    "v0.4.4": "3560fe535fa75769d63ea52a7e8e28f706b0ea2b",
    "v0.4.5": "4f0b05205c8c70726d8c49bdfa6d1d4bd15a380b",
    "v0.4.6": "58da6d25480b33b9349ac84a7e8217861dd778ba",
    "v0.4.7": "207b4b498cf7464b40db8c209eb4bccc400495bb",
    "v0.5.0": "1c9e0a7d858d3f8de51819ac4f460f3664f9f0ae",
    "v0.6.0": "a03e8bf158cbeb8f0a1ec645711469bb6b8b7e0e",
    "v0.6.1": "7fdc88a1101c2ca23aa716b3dc3ae56747e16b96",
}
LEGACY_REPO = os.environ.get("SHANJIE_LEGACY_REPO", "")   # SHANJIE_LEGACY_REPO: a clone of the legacy repository; --legacy-repo overrides it


def die(msg):
    print(f"bench: {msg}", file=sys.stderr)
    sys.exit(1)


def sha_file(p):
    return hashlib.sha256(open(p, "rb").read()).hexdigest()


def sha_str(s):
    return hashlib.sha256(s.encode()).hexdigest()


def sh(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode:
        raise RuntimeError(f"{cmd[0]} {cmd[1] if len(cmd) > 1 else ''} failed ({r.returncode}): {(r.stderr or r.stdout)[-600:]}")
    return r.stdout


# ---------- scoring: one rule (reference/proto/eval.py `lenient` over the suite's variants.tsv) ----------
CHARMAP = str.maketrans("她妳它牠嘗周臺裏", "他你他他嚐週台裡")


@functools.lru_cache(None)
def _variants():
    t = {}
    for line in open(VARIANTS, encoding="utf-8"):
        if line.startswith("#"):
            continue
        p = line.rstrip("\n").split("\t")
        if len(p) != 2 or not p[0] or not p[1] or p[0] in t:
            die("variants.tsv: bad line")
        t[p[0]] = p[1]
    return t, max(map(len, t), default=0)


@functools.lru_cache(None)
def lenient(s):
    table, longest = _variants()
    s = s.translate(CHARMAP)
    out, i = [], 0
    while i < len(s):
        for n in range(min(longest, len(s) - i), 0, -1):
            c = table.get(s[i:i + n])
            if c is not None:
                out.append(c)
                i += n
                break
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def truths(rows_file):
    return [l.split("|")[1] for l in open(rows_file, encoding="utf-8").read().split("\n") if l.count("|") == 2]


def read_dump(dump):
    """-> per row (1-based, in order) list of surfaces by rank."""
    rows = {}
    for l in open(dump, encoding="utf-8"):
        i, _, s, _ = l.rstrip("\n").split("\t")
        rows.setdefault(int(i), []).append(s)
    return [rows[i] for i in sorted(rows)]


def score(rows_file, dump):
    cands, tr = read_dump(dump), truths(rows_file)
    if len(cands) != len(tr):
        raise RuntimeError(f"dump has {len(cands)} rows, set has {len(tr)}")
    ok, o64 = [], 0
    for t, c in zip(tr, cands):
        lt = lenient(t)
        ok.append(lenient(c[0]) == lt)
        o64 += any(lenient(s) == lt for s in c)
    return {"n": len(tr), "top1": sum(ok), "oracle64": o64, "top1_sha256": sha_str("\n".join(c[0] for c in cands))}, ok


def mcnemar(b, c):
    n = b + c
    if n == 0:
        return 1.0
    return min(1.0, 2 * sum(math.comb(n, k) for k in range(min(b, c) + 1)) / 2 ** n)


# ---------- versions ----------
def legacy_clone(ref):
    """The legacy clone to export the table version `ref` from; stops, saying how to fix it, when none was given or it lacks the commit."""
    if not LEGACY_REPO:
        die(f"{ref} is a legacy version: pass --legacy-repo <a clone of the legacy repository> (or set SHANJIE_LEGACY_REPO); "
            f"this repository's {ref} tag is not that version's tree")
    repo = os.path.abspath(os.path.expanduser(LEGACY_REPO))
    r = subprocess.run(["git", "-C", repo, "cat-file", "-e", LEGACY_SHA[ref] + "^{commit}"], capture_output=True, text=True)
    if r.returncode:
        die(f"{ref} is a legacy version at commit {LEGACY_SHA[ref]}, which {repo} does not have: "
            f"pass --legacy-repo <a clone of the legacy repository> that does (fetch it there first)")
    return repo


def add_legacy_arg(p):
    p.add_argument("--legacy-repo", help="a clone of the legacy repository: the versions in LEGACY_SHA are exported from it (default: $SHANJIE_LEGACY_REPO)")


def legacy_name(ref):
    """The LEGACY_SHA version `ref` names, also when spelled as refs/tags/v0.6.1, tags/v0.6.1, v0.6.1^0 or v0.6.1^{commit}; else None."""
    name = re.sub(r"(\^0|\^\{commit\}|\^\{\})$", "", re.sub(r"^(refs/)?tags/", "", ref))
    return name if name in LEGACY_SHA else None


def set_legacy(args):
    global LEGACY_REPO
    LEGACY_REPO = getattr(args, "legacy_repo", None) or LEGACY_REPO


class Ver:
    def __init__(self, ref):
        self.ref = ref
        name = legacy_name(ref)
        if name:   # always the legacy commit; never fall back to this repository's tag of that name
            self.src, self.sha = legacy_clone(name), LEGACY_SHA[name]
        else:
            self.src = ROOT
            self.sha = sh(["git", "-C", ROOT, "rev-parse", "--verify", ref + "^{commit}"]).strip()
        self.dir = os.path.join(CACHE, "src", self.sha)
        self.built = False

    def build(self):
        if self.built:
            return
        paths = ["Cargo.toml", "Cargo.lock", "core", "cli", "data", "eval/variants.tsv"]
        # The new repository's workspace also lists windows/* members; cargo loads every member's manifest even for `-p cli`.
        if subprocess.run(["git", "-C", self.src, "cat-file", "-e", f"{self.sha}:windows"], capture_output=True).returncode == 0:
            paths.append("windows")
        # An export made before a path joined the list lacks it: export again rather than build a tree cargo cannot load.
        if not (os.path.exists(os.path.join(self.dir, ".exported")) and all(os.path.exists(os.path.join(self.dir, p)) for p in paths)):
            shutil.rmtree(self.dir, ignore_errors=True)
            os.makedirs(self.dir)
            tarball = self.dir + ".tar"
            try:  # two steps so a failed archive can never leave a marker behind
                sh(["git", "-C", self.src, "archive", "-o", tarball, self.sha, *paths])
                sh(["tar", "-x", "-f", tarball, "-C", self.dir])
            except Exception:
                shutil.rmtree(self.dir, ignore_errors=True)
                raise
            finally:
                if os.path.exists(tarball):
                    os.remove(tarball)
            open(os.path.join(self.dir, ".exported"), "w").close()
        sh(["cargo", "build", "--release", "-p", "cli"], cwd=self.dir)
        rd = os.path.join(self.dir, "replay")
        os.makedirs(os.path.join(rd, "src"), exist_ok=True)
        open(os.path.join(rd, "Cargo.toml"), "w").write(
            f'[package]\nname = "replay"\nversion = "0.0.0"\nedition = "2021"\n\n[workspace]\n\n[dependencies]\ncore = {{ path = "{self.dir}/core" }}\n')
        shutil.copy(os.path.join(ROOT, "tools/bench/replay/src/main.rs"), os.path.join(rd, "src/main.rs"))
        sh(["cargo", "build", "--release"], cwd=rd)
        self.cli = os.path.join(self.dir, "target/release/shanjie-eval")
        self.replay = os.path.join(rd, "target/release/replay")
        self.lexicon_sha = sha_str("".join(f"{f}\n" + open(os.path.join(self.dir, "data/lexicon", f), encoding="utf-8").read()
                                           for f in sorted(os.listdir(os.path.join(self.dir, "data/lexicon")))))
        self.built = True


def cell_cache(ctx, ver, name, prof):
    base = os.path.join(ctx.private_root, "bench/rows") if SETS[name][3] else os.path.join(CACHE, "rows")
    key = sha_str(f"{ctx.fp[name]}|{VARIANTS_SHA}|{ctx.model_sha}")[:16]  # set, variants and model all key the cache
    return os.path.join(base, ver.sha, key, f"{name}.{prof}.tsv")


def run_cell(ctx, ver, name, prof):
    """Run the version's CLI on one set; write the dump to the cache; return (result, ok vector)."""
    rows = ctx.files[name]
    dump = cell_cache(ctx, ver, name, prof)
    os.makedirs(os.path.dirname(dump), exist_ok=True)
    tmp = dump + ".tmp"
    out = sh([ver.cli, "--lm", ctx.lm, "--profile", prof, "--rows", rows, "--dump", tmp],
             cwd=ver.dir, env={**os.environ, "SHANJIE_VARIANTS": VARIANTS})
    os.replace(tmp, dump)
    res, ok = score(rows, dump)
    want = f"{{'n': {res['n']}, 'top1': {res['top1']}, 'oracle@64': {res['oracle64']}, 'top1_sha256': '{res['top1_sha256']}'}}"
    if want not in out:
        raise RuntimeError(f"{name}/{prof}: tool score differs from the CLI summary: {out.strip()[-200:]}")
    return res, ok


def matches(ctx, rc, name):
    """Does a recorded cell (with the fingerprints it was measured under) match the current suite?"""
    return bool(rc) and rc.get("fp") == ctx.fp[name] and rc.get("variants") == VARIANTS_SHA and rc.get("model") == ctx.model_sha


def prev_ok(ctx, ver, name, prof, known):
    """Previous row's per-row correctness under the CURRENT suite. Uses the cached dump only if the record's
    fingerprints match and the dump still scores to the recorded hash; otherwise reruns the version (and says why)."""
    cell = f"{name}/{prof}"
    rc = known.get(ver.sha, {}).get(cell)
    fresh = matches(ctx, rc, name)
    dump = cell_cache(ctx, ver, name, prof)
    why = "no recorded result" if not rc else None if fresh else "recorded set/variants/model fingerprints differ from the current suite"
    if fresh and os.path.exists(dump):
        try:
            res, ok = score(ctx.files[name], dump)
            if res["top1_sha256"] == rc["top1_sha256"]:
                return ok, rc
            why = "cached rows do not match the recorded hash"
        except Exception as e:
            why = f"cached rows unreadable ({e})"
    elif fresh:
        why = "cached rows missing"
    print(f"bench: previous row {ver.ref} {cell}: {why}, rerunning under the current suite", file=sys.stderr)
    ver.build()
    res, ok = run_cell(ctx, ver, name, prof)
    if fresh and res["top1_sha256"] != rc["top1_sha256"]:
        die(f"{ver.ref} {cell}: rerun top1_sha256 differs from the recorded one (not deterministic?)")
    return ok, (rc if fresh else None)


class Ctx:
    pass


def preflight(args, need_lm=True):
    ctx = Ctx()
    if sha_file(VARIANTS) != VARIANTS_SHA:
        die("suite variants.tsv does not match its pinned SHA-256 (the suite changed; bump the suite version)")
    ctx.private_root = os.path.abspath(os.path.expanduser(args.private_root)) if args.private_root else None
    ctx.files, ctx.fp = {}, {}
    for name, (f, want, _, private) in SETS.items():
        if private:
            f = os.path.join(ctx.private_root, f) if ctx.private_root else None
            if not f or not os.path.isfile(f):
                print(f"bench: {name}: no private data (set --private-root or SHANJIE_PRIVATE), column skipped", file=sys.stderr)
                continue
        elif not os.path.isfile(f):
            die(f"{name}: missing set file {f}")
        got = sha_file(f)
        if want and got != want:
            die(f"{name}: SHA-256 of {f} does not match the pinned value")
        ctx.files[name], ctx.fp[name] = f, got
    if not need_lm:
        return ctx
    ctx.lm = next((p for p in ([args.lm] if args.lm else DEFAULT_LM) if os.path.isfile(p)), None)
    if not ctx.lm:
        die("model file not found; pass --lm <absolute path to bigram.sjlm>")
    ctx.lm = os.path.abspath(ctx.lm)
    ctx.model_sha = sha_file(ctx.lm)
    if ctx.model_sha != open(os.path.join(ROOT, "data/bigram.sjlm.sha256")).read().split()[0]:
        die("model SHA-256 does not match data/bigram.sjlm.sha256")
    return ctx


def is_v1_file(f):
    """Results files of suite v1: every .json except the reference row and the suite-v2 files (`v2-<label>.json`)."""
    return f.endswith(".json") and f != REFERENCE and not f.startswith("v2-")


def known_from_results():
    k = {}
    for f in sorted(os.listdir(RESULTS)) if os.path.isdir(RESULTS) else []:
        if is_v1_file(f):
            j = json.load(open(os.path.join(RESULTS, f), encoding="utf-8"))
            for v in j["versions"]:  # per cell, the latest file that actually measured it wins
                for cell, r in v.get("accuracy", {}).items():
                    if "top1_sha256" in r:
                        k.setdefault(v["sha"], {})[cell] = {**r, "fp": v["fingerprints"][cell.split("/")[0]], "variants": j["variants_sha256"], "model": j["model_sha256"]}
    return k



def measure_speed(ctx, vers):
    """3 interleaved rounds; replay commits must equal the CLI dev302/chat top-1 row for row."""
    rows = ctx.files["dev302"]
    runs = {v.sha: [] for v in vers}
    errs = {}
    for rnd in range(3):
        for v in vers:
            if v.sha in errs:
                continue
            want = [c[0] for c in read_dump(cell_cache(ctx, v, "dev302", "chat"))]
            with tempfile.TemporaryDirectory() as td, tempfile.TemporaryFile() as out:
                p = subprocess.Popen([v.replay, os.path.join(v.dir, "data/lexicon"), ctx.lm, rows, td + "/c"], stdout=out, stderr=subprocess.PIPE, text=True)
                _, st, ru = os.wait4(p.pid, 0)
                p.returncode = os.waitstatus_to_exitcode(st)
                if p.returncode:
                    errs[v.sha] = f"replay failed ({p.returncode}): {p.stderr.read()[-300:]}"
                    continue
                out.seek(0)
                m = json.loads(out.read())
                got = open(td + "/c", encoding="utf-8").read().split("\n")[:-1]
            bad = [i + 1 for i in range(max(len(got), len(want))) if i >= len(got) or i >= len(want) or got[i] != want[i]]
            if bad:
                errs[v.sha] = f"replay differs from the CLI at rows {bad[:20]} ({len(bad)} of {len(want)})"
                continue
            m["rss_mb"] = ru.ru_maxrss / 2 ** 20  # macOS reports bytes
            runs[v.sha].append(m)
    out = {}
    for v in vers:
        if v.sha in errs:
            out[v.sha] = {"error": errs[v.sha]}
            continue
        r = runs[v.sha]
        out[v.sha] = {"rows_match": f"{len(want)}/{len(want)}", "keys": r[0]["keys"], "rounds": len(r),
                      "p95_us": statistics.median(x["p95_us"] for x in r), "max_us": max(x["max_us"] for x in r),
                      "load_ms": statistics.median(x["load_ms"] for x in r), "rss_mb": max(x["rss_mb"] for x in r)}
    return out


def cmd_run(args):
    ctx = preflight(args)
    cells = [(n, p) for n, (_, _, ps, _) in SETS.items() if n in ctx.files for p in ps]
    load0 = os.getloadavg()[0]
    vers = [Ver(r) for r in args.refs]
    base = Ver(args.base) if args.base else None
    known = known_from_results()
    result = {"label": args.label, "suite": "v1", "date": datetime.date.today().isoformat(),
              "model_sha256": ctx.model_sha, "variants_sha256": VARIANTS_SHA,
              "sets": {n: {"sha256": ctx.fp.get(n), "private": SETS[n][3]} if n in ctx.files else {"missing": True} for n in SETS},
              "versions": []}
    oks, failed = {}, False

    def one(v, n, p):
        try:
            return run_cell(ctx, v, n, p)
        except Exception as e:
            return {"error": str(e)[-400:]}, None

    for v in vers:
        rec = {"ref": v.ref, "sha": v.sha}
        result["versions"].append(rec)
        try:
            v.build()
            rec["lexicon_sha256"] = v.lexicon_sha
        except Exception as e:
            rec["error"] = str(e)
            failed = True
            print(f"bench: {v.ref}: {e}", file=sys.stderr)
            continue
        with ThreadPoolExecutor(max_workers=3) as ex:
            futs = {c: ex.submit(one, v, *c) for c in cells}
        rec["accuracy"] = {}
        for (n, p), f in futs.items():
            res, ok = f.result()
            rec["accuracy"][f"{n}/{p}"] = res
            if ok is None:
                failed = True
                print(f"bench: {v.ref} {n}/{p}: {res['error']}", file=sys.stderr)
            else:
                oks[(v.sha, n, p)] = ok
        for n in SETS:
            if n not in ctx.files:
                rec["accuracy"][f"{n}/chat"] = {"missing": True}
        rec["fingerprints"] = dict(ctx.fp)
        known[v.sha] = {c: {**r, "fp": ctx.fp[c.split("/")[0]], "variants": VARIANTS_SHA, "model": ctx.model_sha}
                        for c, r in rec["accuracy"].items() if "top1_sha256" in r}
    # compare with the previous row (failed cells are skipped, not raised)
    order = ([base] if base else []) + vers
    for i, v in enumerate(vers):
        rec = result["versions"][i]
        j = order.index(v)
        if j == 0 or "accuracy" not in rec:
            continue
        pv = order[j - 1]
        rec["vs"] = pv.ref
        rec["vs_prev"] = {}
        for (n, p) in cells:
            cell = f"{n}/{p}"
            if (v.sha, n, p) not in oks:
                continue
            prec = next((r for r in result["versions"] if r["sha"] == pv.sha), None)
            if prec and "error" in prec.get("accuracy", {}).get(cell, {}):
                rec["vs_prev"][cell] = {"error": "previous row failed: " + prec["accuracy"][cell]["error"][-200:]}
                continue
            try:
                old, rc = prev_ok(ctx, pv, n, p, known)
            except Exception as e:
                rec["vs_prev"][cell] = {"error": str(e)[-400:]}
                failed = True
                continue
            new = oks[(v.sha, n, p)]
            nrows = rec["accuracy"][cell]["n"]
            if not len(new) == len(old) == nrows:
                die(f"{v.ref} {cell}: row counts differ (new {len(new)}, previous {len(old)}, set {nrows})")
            if rc and sum(old) != rc["top1"]:
                die(f"{pv.ref} {cell}: per-row top1 {sum(old)} != recorded top1 {rc['top1']}")
            fixed = sum(a and not b for a, b in zip(new, old))
            broken = sum(b and not a for a, b in zip(new, old))
            rec["vs_prev"][cell] = {"fixed": fixed, "broken": broken, "p": mcnemar(fixed, broken)}
    ok_vers = [v for v in vers if (v.sha, "dev302", "chat") in oks]
    speed = measure_speed(ctx, ok_vers) if ok_vers else {}
    for rec in result["versions"]:
        if rec["sha"] in speed:
            rec["speed"] = speed[rec["sha"]]
        elif "accuracy" in rec and "dev302" in ctx.files:
            rec["speed"] = {"error": "dev302/chat failed, no replay check possible"}
        if "error" in rec.get("speed", {}):
            failed = True
            print(f"bench: {rec['ref']}: {rec['speed']['error']}", file=sys.stderr)
    result["env"] = {"machine": sh(["sysctl", "-n", "hw.model"]).strip(), "macos": platform.mac_ver()[0],
                     "cargo": sh(["cargo", "--version"]).strip(), "load_avg_start": load0, "load_avg_end": os.getloadavg()[0]}
    os.makedirs(RESULTS, exist_ok=True)
    with open(os.path.join(RESULTS, args.label + ".json"), "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=1)
        f.write("\n")
    sys.exit(1 if failed else 0)



# ---------- reference row (docs/spec/evaluation.md §7.8): the current checkout's unigram decoder on the McBopomofo base lexicon ----------
def head_sha():
    return sh(["git", "-C", ROOT, "rev-parse", "HEAD"]).strip()


def tree_dirty():
    return bool(sh(["git", "-C", ROOT, "status", "--porcelain", "--", "core", "cli", "data", "Cargo.toml", "Cargo.lock"]).strip())


def reference_cmd(cli, rows, dump):
    """Unigram path: base lexicon only, no --lm, no --profile."""
    return [cli, "--no-overlay", "--rows", rows, "--dump", dump]


def reference_fingerprints(ctx):
    return {"sets": dict(ctx.fp), "variants": VARIANTS_SHA, "lexicon": sha_file(BASE_LEXICON)}


def reference_stale(old, sha, fp):
    """-> reason to recompute, or None when the recorded result is current."""
    if not old:
        return "no recorded reference result"
    if old.get("commit") != sha:
        return f"commit changed ({str(old.get('commit'))[:7]} -> {sha[:7]})"
    if old.get("fingerprints") != fp:
        return "a fingerprint (set, variants.tsv or base lexicon) changed or a private set appeared/disappeared"
    failed = sorted(k for k, v in (old.get("accuracy") or {}).items() if isinstance(v, dict) and "error" in v)
    if failed:
        return f"these sets failed last time: {', '.join(failed)}"
    return None


def cmd_reference(args):
    ctx = preflight(args, need_lm=False)
    sha = head_sha()
    fp = reference_fingerprints(ctx)
    path = os.path.join(RESULTS, REFERENCE)
    old = json.load(open(path, encoding="utf-8")) if os.path.isfile(path) else None
    why = reference_stale(old, sha, fp)
    if not why:
        print(f"bench: reference is current at {sha[:7]}, nothing to do", file=sys.stderr)
        return
    if tree_dirty():
        die("core/cli/data have uncommitted changes; the recorded commit SHA must be the one that produced the result")
    print(f"bench: recomputing the reference row: {why}", file=sys.stderr)
    sh(["cargo", "build", "--release", "-p", "cli"], cwd=ROOT)
    cli = os.path.join(ROOT, "target/release/shanjie-eval")
    acc, failed = {}, False
    for name in SETS:
        if name not in ctx.files:
            acc[name] = {"missing": True}
            continue
        base = os.path.join(ctx.private_root, "bench/reference") if SETS[name][3] else os.path.join(CACHE, "reference")
        os.makedirs(base, exist_ok=True)
        dump = os.path.join(base, f"{sha}.{name}.tsv")
        try:
            out = sh(reference_cmd(cli, ctx.files[name], dump), cwd=ROOT, env={**os.environ, "SHANJIE_VARIANTS": VARIANTS})
            res, _ = score(ctx.files[name], dump)
            want = f"{{'n': {res['n']}, 'top1': {res['top1']}, 'oracle@64': {res['oracle64']}, 'top1_sha256': '{res['top1_sha256']}'}}"
            if want not in out:
                raise RuntimeError(f"tool score differs from the CLI summary: {out.strip()[-200:]}")
            acc[name] = res
        except Exception as e:
            acc[name] = {"error": str(e)[-400:]}
            failed = True
            print(f"bench: reference {name}: {e}", file=sys.stderr)
    result = {"label": "reference-mcbpmf", "suite": "v1", "date": datetime.date.today().isoformat(), "commit": sha,
              "fingerprints": fp, "accuracy": acc}
    os.makedirs(RESULTS, exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=1)
        f.write("\n")
    if failed:
        sys.exit(1)


# ---------- static hand-typed table (docs/spec/evaluation.md §7.8) ----------
STATIC_FIELDS = ("sentences", "chars")


def check_static(json_path=STATIC):
    """eval/bench/static/typing-test.json must agree with itself: a date, groups that each name the same input methods, whole-number cells
    (chars >= sentences, sentences <= the group's n) and, per group, the sum of every column as recorded when the table was copied in, so
    a single changed cell breaks a sum. -> list of problems."""
    with open(json_path, encoding="utf-8") as f:
        data = json.load(f)
    whole = lambda x: type(x) is int and x >= 0
    errs, names = [], None
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", str(data.get("date"))):
        errs.append("date: needs YYYY-MM-DD")
    groups = data.get("groups")
    if not isinstance(groups, list) or not groups:
        return errs + ["groups: needs a non-empty list"]
    extra = set(data) - {"date", "source", "groups"}
    if extra:
        errs.append(f"unknown keys {sorted(extra)}")
    for i, g in enumerate(groups):
        w = f"groups[{i}]"
        extra = set(g) - {"name", "n", "ime", "sum", "local_only"}
        if extra:
            errs.append(f"{w}: unknown keys {sorted(extra)}")
        if "local_only" in g and type(g["local_only"]) is not bool:
            errs.append(f"{w}: local_only must be true or false")
        if not g.get("name"):
            errs.append(f"{w}: needs a name")
        n = g.get("n")
        if n is not None and not (whole(n) and n > 0):
            errs.append(f"{w}: n must be a positive whole number")
        ime = g.get("ime")
        if not isinstance(ime, dict) or not ime:
            errs.append(f"{w}: needs input methods in ime")
            continue
        if names is None:
            names = list(ime)
        elif list(ime) != names:
            errs.append(f"{w}: input methods {list(ime)} differ from the first group's {names}")
        total = dict.fromkeys(STATIC_FIELDS, 0)
        for k, r in ime.items():
            if not all(whole(r.get(f)) for f in STATIC_FIELDS):
                errs.append(f"{w}/{k}: needs whole-number sentences and chars")
                continue
            if r["chars"] < r["sentences"]:
                errs.append(f"{w}/{k}: chars {r['chars']} is below sentences {r['sentences']}")
            if n and r["sentences"] > n:
                errs.append(f"{w}/{k}: sentences {r['sentences']} is above the group's n {n}")
            for f in STATIC_FIELDS:
                total[f] += r[f]
        if g.get("sum") != total:
            errs.append(f"{w}: sum is {g.get('sum')}, the cells add up to {total}")
    return errs


def cmd_check_static(args):
    errs = check_static(args.json)
    for e in errs:
        print(f"bench: static: {e}", file=sys.stderr)
    print(f"bench: static table check {'FAILED' if errs else 'passed'}", file=sys.stderr)
    sys.exit(1 if errs else 0)


# ---------- the full markdown table (written outside this repository, see md_path) ----------
def pct(r):
    if "error" in r:
        return "失敗：" + r["error"].replace("|", "/").replace("\n", " ")[:200]
    return "—（沒有私有資料）" if r.get("missing") else f"{100 * r['top1'] / r['n']:.2f}%"


def cell_text(rec, cell):
    r = rec["accuracy"].get(cell, {"missing": True})
    t = pct(r)
    if "missing" in r or "error" in r:
        return t
    t += f"<br>{r['top1']}/{r['n']}"
    d = rec.get("vs_prev", {}).get(cell)
    if d:
        t += "<br>集合變動" if d.get("set_changed") else f"<br>失敗：{d['error']}" if "error" in d else f"<br>+{d['fixed']} / −{d['broken']}，p={d['p']:.3g}"
    return t


REF_NOTE = "善解的 unigram 解碼器加小麥的基底詞庫，近似小麥的資料；不是小麥本身的解碼器（小麥現在有沒有用 bigram 沒有核對）"


def reference_row(ref, cells):
    """First row of the main table: not a version, no fixed/broken. unigram has no profile, so chat and formal show the same number."""
    acc = ref["accuracy"]
    rec = {"accuracy": {c: acc.get(c.split("/")[0], {"missing": True}) for c in cells}}  # no vs_prev: nothing to compare with
    return f"| 小麥資料基準<br>`{ref['commit'][:7]}`<br>{REF_NOTE} | " + " | ".join(cell_text(rec, c) for c in cells) + " |"


def static_section(st):
    L = ["", f"## 實打對照（靜態，{st['date']}）", "",
         "從 `eval/bench/static/typing-test.json` 產生（`tools/bench.py check-static` 核對該檔自己一致）。"
         "實打是當天的產品快照；蘋果注音在測驗中會學習；條件和上面的版本列不同，不做統計比較。"]
    for g in st["groups"]:
        n = g.get("n")
        L += ["", f"### {g['name']}" + (f"（{n} 句）" if n is not None else ""), "", "| 輸入法 | 錯的句數 | 錯字數 |", "|---|---|---|"]
        for ime, r in g["ime"].items():
            L.append(f"| {ime} | {r['sentences']} | {r['chars']} |")
    return L


def holdout_key(h, p):
    """Column key of one holdout block: (profile, rows_sha256 if present else n). tools/kpi.py keys on rows_sha256 alone (no n fallback),
    so a block without the hash splits by n here but shares kpi.py's one hashless column."""
    b = h[p]
    return (p, b.get("rows_sha256") or b.get("n"))


def holdout_cols(results):
    """Holdout columns in order of first appearance (version order of the results); two different sets never share one.
    Chat = the talk half (--set holdout, n 150), formal = the news half (a private rows file, docs/spec/evaluation.md §5.1)."""
    cols = []
    for res in results:
        for rec in res["versions"]:
            for p in ("chat", "formal"):
                if p in rec.get("holdout", {}) and holdout_key(rec["holdout"], p) not in cols:
                    cols.append(holdout_key(rec["holdout"], p))
    return cols or [("chat", None), ("formal", None)]


def holdout_head(results, cols):
    out = []
    for p, k in cols:
        b = next((rec["holdout"][p] for res in results for rec in res["versions"] if p in rec.get("holdout", {}) and holdout_key(rec["holdout"], p) == (p, k)), {})
        out.append(p + (f"（n {b['n']}" + (f"，#{b['rows_sha256'][:8]}" if b.get("rows_sha256") else "，沒記 rows_sha256") + "）" if b else ""))
    return out


def holdout_cell(h, c, oracle=True):
    if c[0] not in h or holdout_key(h, c[0]) != c:
        return "—（尚未量測）"
    b = h[c[0]]
    t = f"{100 * b['top1'] / b['n']:.2f}%<br>{b['top1']}/{b['n']}"
    if oracle:
        return t + f"，oracle@64 {b['oracle64']}"
    return t + (f"<br>+{b['fixed']} / −{b['broken']}，p={b['p']:.3g}" if "fixed" in b else "")


def render_table(results, ref=None, static=None):
    cells = [f"{n}/{p}" for n, (_, _, ps, _) in SETS.items() for p in ps]
    L = ["# 跨版本基準測試", "", "由 `tools/bench.py table` 從 `eval/bench/results/*.json` 產生，請勿手改。規格：`docs/spec/evaluation.md §7`。", "",
         "## 準確率（top1，寬鬆對照）", "", "每格：top1%、答對／列數、和上一列比的「修好 / 弄壞，McNemar 雙尾精確 p」。", "",
         "| 版本 | " + " | ".join(cells) + " |", "|---|" + "---|" * len(cells)]
    if ref:
        L.append(reference_row(ref, cells))
    for res in results:
        for rec in res["versions"]:
            row = rec["ref"] + f"<br>`{rec['sha'][:7]}`"
            if "accuracy" not in rec:
                L.append(f"| {row} | " + " | ".join([f"失敗：{rec.get('error', '')}".replace("|", "/").replace("\n", " ")[:300]] * len(cells)) + " |")
            else:
                L.append(f"| {row} | " + " | ".join(cell_text(rec, c) for c in cells) + " |")
    hcols = holdout_cols(results)
    L += ["", "## 保留集", "", "由 fresh verifier 在該版 tag 的 worktree 跑 `--set holdout` 後，把摘要行填進 results JSON 的 `holdout`（`{\"chat\": {n, top1, oracle64, top1_sha256}, \"formal\": ...}`）。2026-10-29 起的填法見下面「套件 v2」的「保留集」。", "",
          "| 版本 | " + " | ".join(holdout_head(results, hcols)) + " |", "|---|" + "---|" * len(hcols)]
    for res in results:
        for rec in res["versions"]:
            h = rec.get("holdout", {})
            L.append(f"| {rec['ref']}<br>`{rec['sha'][:7]}` | " + " | ".join(holdout_cell(h, c) for c in hcols) + " |")
    L += ["", "## 速度與記憶體（同場）", "", "每版 3 輪輪流跑，p95 取三輪中位數，max 取三輪最大，載入（`Engine::new` + `load_lm`）取中位數，RSS 取最大。標準排列、chat profile、dev302 重播。速度只在同一列「同場」裡比較。", "",
          "| 版本 | 日期 | 機型／macOS／load avg | p95 | max | 載入 | RSS | 按鍵數 | 重播＝CLI |", "|---|---|---|---|---|---|---|---|---|"]
    for res in results:
        e = res["env"]
        for rec in res["versions"]:
            s = rec.get("speed")
            head = f"| {rec['ref']} | {res['date']} | {e['machine']} / {e['macos']} / {e['load_avg_start']:.1f}→{e['load_avg_end']:.1f} |"
            if not s:
                L.append(head + " 失敗：" + rec.get("error", "").replace("|", "/").replace("\n", " ")[:300] + " | | | | | |")
            elif "error" in s:
                L.append(head + " 失敗：" + s["error"].replace("|", "/")[:300] + " | | | | | |")
            else:
                L.append(head + f" {s['p95_us'] / 1000:.3f} ms | {s['max_us'] / 1000:.2f} ms | {s['load_ms']:.0f} ms | {s['rss_mb']:.0f} MB | {s['keys']} | {s['rows_match']} |")
    if static:
        L += static_section(static)
    L += ["", "## 量測規則", "",
          "- 版本只決定程式與詞庫；集合一律來自套件 v1（`eval/bench/suite-v1/`，SHA-256 寫死在工具裡），所有版本讀同一份，一律用 `--rows`。",
          "- 計分只有一套：套件的 `variants.tsv` 寬鬆對照，top1 與 oracle@64 由工具從逐列輸出算出，CLI 摘要行只做交叉檢查。",
          "- dev302 是挑戰集，S5j 證明它會誤導，只當參考。typing76 可和下面「實打對照」並列。",
          "- cvtune、wikitune、discordtune 在調參數時被看過，不是未見資料；唯一沒被看過的是保留集。",
          "- 保留集不由工具跑（main 不看內容），由 verifier 量好填入。",
          "- 速度不設門檻，只在同場比較。",
          "- 重跑：`tools/bench.py run <ref>... --label <名稱>`，再 `tools/bench.py table`。模型換了就是新的套件版本。",
          "- 「小麥資料基準」列不是版本：用目前 checkout 的 CLI（`--no-overlay`，不帶 `--lm`）量基底詞庫的 unigram。重跑：`tools/bench.py reference --private-root <目錄>`，commit 或任一指紋（集合、`variants.tsv`、基底詞庫）和 `reference-mcbpmf.json` 不同時才重算並在 stderr 說明原因；rebase 或改到 `core/`、`cli/`、`data/` 之後要重跑，再 `tools/bench.py table`。",
          "- 實打對照表是靜態的：新增或更新後跑 `tools/bench.py check-static`，核對 `eval/bench/static/typing-test.json` 自己一致（格子是整數、各組的合計與各格相加相符）。", ""]
    return "\n".join(L)


def render_external(exts):
    """Other models reranking the same n-gram top-k as tinylm (e.g. X0c): not versions, so a separate section with its own conditions."""
    L = ["", "## 外部模型對照（不是善解的版本）", "",
         "由 `tools/bench.py table` 從 `eval/bench/external/*.json` 產生。外部模型和善解的語意校正在**同一批候選**（善解 n-gram 的前 k 名）上重排，"
         "用同一種選值方法；不是外部輸入法本身的成績（它自己的詞庫與解碼器沒有量）。保留集不能輸出候選，所以沒有保留集。"]
    for x in exts:
        L += ["", f"### {x['name']}（{x['date']}）", "", x["conditions"], "",
              f"| 設定／集合 | n | n-gram 第一名 | {x['ours_label']} | {x['label']} | {x['label']} 對 {x['ours_label']}：改對／改壞，p |",
              "|---|---|---|---|---|---|"]
        for r in x["rows"]:
            f = lambda k: f"{100 * r[k] / r['n']:.2f}%<br>{r[k]}/{r['n']}"
            name = f"{r['setting']}／{r['set']}" + ("（選值用）" if r.get("tuning") else "")
            pv = "p<0.0001" if r["p"] < 1e-4 else f"p={r['p']:.3g}"   # the source tables print p to 4 decimals
            L.append(f"| {name} | {r['n']} | {f('ngram')} | {f('ours')} | {f('external')} | +{r['fixed']} / −{r['broken']}，{pv} |")
    return "\n".join(L) + "\n"


# ---------- site/data/bench.json: the public-set part of the same data ----------
# Sets whose rows are in this repository. Everything else (the tuning sets, the lytune and wikitypo sets, the private chat set,
# the news half of the holdout) is dropped by name, so a set added later stays out until it is listed here.
PUBLIC_SETS = ("dev302", "typing76", "probe", "fw", "user-reported")
PUBLIC_EXTERNAL_SETS = ("dev302", "typing76", "fw", "錯字回報（前 84 列）")   # eval/bench/external/*.json rows by their `set` name
SPEED_KEYS = ("keys", "load_ms", "max_us", "p95_us", "rerank_p50_ms", "rerank_p95_ms", "rounds", "rows_match", "rss_mb")


def _pub(d, keys):
    return {k: d[k] for k in keys if k in d}


def site_accuracy(acc):
    out = {}
    for cell, r in acc.items():
        if cell.split("/")[0] in PUBLIC_SETS:
            out[cell] = {"failed": True} if "error" in r else {"missing": True} if r.get("missing") else _pub(r, ("n", "top1", "oracle64"))
    return out


def site_vs_prev(vs):
    return {c: ({"failed": True} if "error" in r else _pub(r, ("fixed", "broken", "p"))) for c, r in vs.items() if c.split("/")[0] in PUBLIC_SETS}


def site_speed(s):
    if "error" in s:
        return {"failed": True}
    out = _pub(s, SPEED_KEYS)
    if "formal" in s:
        out["formal"] = site_speed(s["formal"])
    return out


def site_version(res, rec):
    """One row of a results file: the public cells, the talk half of the holdout (never `formal`, which is the news half) and the speed row."""
    out = {"date": res["date"], "label": res["label"], "ref": rec["ref"], "sha": rec["sha"], "machine": res["env"]["machine"], "macos": res["env"]["macos"],
           "load_avg_start": res["env"]["load_avg_start"], "load_avg_end": res["env"]["load_avg_end"]}
    if "version" in rec:
        out["version"] = rec["version"]
    if "accuracy" not in rec:
        return {**out, "failed": True}
    out["accuracy"] = site_accuracy(rec["accuracy"])
    if "vs" in rec:
        out["vs"], out["vs_prev"] = rec["vs"], site_vs_prev(rec.get("vs_prev", {}))
    if "chat" in rec.get("holdout", {}):
        out["holdout_chat"] = {"commit": rec["holdout"].get("commit"), **_pub(rec["holdout"]["chat"], ("n", "top1", "oracle64", "fixed", "broken", "p", "rows_sha256"))}
    if "speed" in rec:
        out["speed"] = site_speed(rec["speed"])
    if "models" in rec:
        out["models"] = rec["models"]
    return out


def site_bench(results, ref, static, v2, ext):
    """-> the dict written to site/data/bench.json (docs/spec/evaluation.md §7.11)."""
    out = {"suite_v1": [site_version(r, v) for r in results for v in r["versions"]],
           "suite_v2": [site_version(r, v) for r in v2 for v in r["versions"]],
           "external": [{**_pub(x, ("name", "date", "label", "ours_label")),
                         "rows": [_pub(r, ("setting", "set", "n", "ngram", "ours", "external", "fixed", "broken", "p")) for r in x["rows"] if r["set"] in PUBLIC_EXTERNAL_SETS]} for x in ext]}
    if ref:
        out["reference"] = {"commit": ref["commit"], "accuracy": site_accuracy(ref["accuracy"])}
    if static:
        out["static"] = {"date": static["date"], "groups": [_pub(g, ("name", "n", "ime")) for g in static["groups"] if not g.get("local_only")]}
    return out


def write_json(path, data):
    """Same bytes for the same data: sorted keys, fixed indent, one trailing newline."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(json.dumps(data, ensure_ascii=False, indent=1, sort_keys=True) + "\n")


def md_path(arg, name, who="bench"):
    """Where `table` writes a full markdown table (private sets included): `arg` (--md / --out), else $SHANJIE_TABLES/<name>,
    else None (stderr says so). A path inside this repository is refused before anything is written: the full tables carry
    private-set numbers and stay out of the public repository (docs/spec/evaluation.md §7.11)."""
    tables = os.environ.get("SHANJIE_TABLES")
    p = arg or (os.path.join(tables, name) if tables else None)
    if p is None:
        print(f"{who}: {name} not written: pass the file or set SHANJIE_TABLES (the full table stays out of this repository)", file=sys.stderr)
        return None
    p, root = os.path.realpath(p), os.path.realpath(ROOT)
    # casefold: macOS volumes are case-insensitive, so /Users/x/SHANJIE is the same folder as /Users/x/shanjie
    if os.path.commonpath([p.casefold(), root.casefold()]) == root.casefold():
        print(f"{who}: {p} is inside this repository: the full table carries private-set numbers and stays out of it; "
              "write it elsewhere (--md / --out FILE or SHANJIE_TABLES)", file=sys.stderr)
        sys.exit(1)
    return p


def write_md(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def cmd_table(a):
    md = md_path(getattr(a, "md", None), "benchmark.md")
    load = lambda p: json.load(open(p, encoding="utf-8")) if os.path.isfile(p) else None
    results = [json.load(open(os.path.join(RESULTS, f), encoding="utf-8")) for f in sorted(os.listdir(RESULTS)) if is_v1_file(f)]
    v2 = [json.load(open(os.path.join(RESULTS, f), encoding="utf-8")) for f in sorted(os.listdir(RESULTS)) if f.startswith("v2-") and f.endswith(".json")]
    ext = [json.load(open(os.path.join(EXTERNAL, f), encoding="utf-8")) for f in sorted(os.listdir(EXTERNAL)) if f.endswith(".json")] \
        if os.path.isdir(EXTERNAL) else []
    ref, static = load(os.path.join(RESULTS, REFERENCE)), load(STATIC)
    write_json(os.path.join(ROOT, "site/data/bench.json"), site_bench(results, ref, static, v2, ext))
    if md:
        # eval/bench/external/*.md: hand-written sections whose tables the site carries as static HTML (the 0c v2 comparison). Appended as
        # they are, so each starts at `###` and sits under the external chapter; the site check compares the page tables with them.
        notes = "".join("\n" + open(os.path.join(EXTERNAL, f), encoding="utf-8").read() for f in sorted(os.listdir(EXTERNAL)) if f.endswith(".md")) \
            if os.path.isdir(EXTERNAL) else ""
        write_md(md, render_table(results, ref, static) + (render_v2(v2) if v2 else "") + (render_external(ext) if ext else "") + notes)


# ---------- suite v2 (docs/spec/evaluation.md §7): each version with its shipped settings ----------
SUITE2 = os.path.join(ROOT, "eval/bench/suite-v2")
MODELS = os.path.join(CACHE, "models")  # <sha256>/<file name>, put there by hand from the Release, never downloaded by the tool
TUNE2 = os.path.join(CACHE_ROOT, "s7c2c-public", "tune")
E2 = os.path.join(CACHE_ROOT, "e2-public")
# name -> (file, sha256, private); every set is measured in both profiles. dev302/typing76/probe are suite v1's files (same hashes).
SETS2 = {
    "dev302": SETS["dev302"][:2] + (False,),
    "typing76": SETS["typing76"][:2] + (False,),
    "probe": SETS["probe"][:2] + (False,),
    # first 80 three-field rows of eval/dev/user-reported.txt as of 76beb24; later rows are not part of this suite
    "user-reported": (os.path.join(SUITE2, "user-reported.txt"), "9fd08e50f13eccea94a76faf5260e7edcf49826bd3dcf7ba4e2cf6de17bcce9a", False),
    "fw": (os.path.join(SUITE2, "fw.txt"), "6b853a329aee569ad51c731d6f188541b9670e9617838725f45a26d57845d18d", False),  # eval/rerank/s7e-function-words.txt
    "cvtune": (os.path.join(TUNE2, "cvtune.txt"), "31de456d66ece98eb5d00154a31c3f7e9c9b38240690f7f76203485ca82acc51", False),
    "wikitune": (os.path.join(TUNE2, "wikitune.txt"), "8dcfe40c74cce73e0a070b49e166636580ef955da8555ea9ffbd65af20c998f2", False),
    "lytune": (os.path.join(E2, "lytune.txt"), "0e0fdbed0728a4c3b359995beb03040c6834eb091e4028c9dc1ec104b6eeca96", False),
    "wikitypo": (os.path.join(E2, "wikitypo.txt"), "50f4ceb89b6a3d021c0fe273e8512c7b0af7d20f6ffd5c2f145a7c3a251a2d47", False),
    "discordtune": ("discord-tune-rows.txt", None, True),
}
PROFILES2 = ["chat", "formal"]
# Shipped settings (docs/spec/evaluation.md §7.3). `flags` and `tag` are two independent statements of the same thing on purpose: the CLI summary
# line must carry `lm-<profile>` + `tag` (`{tl8}` = first 8 hex of the .sjtl), so a dropped flag or an auto-loaded kn.sjkn fails the cell. The comparison is exact, so a run with
# `--rerank-level` other than standard (the CLI adds `+rl:<level>` after `+tl:`) fails it too: not the shipping setting.
# A version that ships a Kneser-Ney side file (model-v6 and later) has `"kn": True`: its kn.sjkn (hash from that version's
# data/kn.sjkn.sha256) goes into the model folder, so the CLI turns KN on as the App does, and its tag spells `+kn:{kn8}:θ<θ>:β<β>`
# (`{kn8}` = first 8 hex of the side file) before `+tl:`. A version without the key gets no kn.sjkn, so an auto-loaded one still fails.
# A version that ships a trigram table (trigram.sjt3, trigram-core; hash from data/trigram.sjt3.sha256) has `"tri": True`: the table goes into the
# model folder, the CLI loads it only for `--profile formal` (v0.4.7 to v0.5.0: and then turns KN off), so the chat tag is unchanged and the formal cells need their own
# `"formal_tag"` (`{tri8}` = first 8 hex of the table), which spells `+tri:{tri8}` after `+acg` and has no `+kn:`. Without `formal_tag` both profiles share `tag`.
# A version that also ships the chat profile's table (trigram-chat.sjt3, docs/spec/decoder.md §3.6; hash from data/trigram-chat.sjt3.sha256) has `"tri_chat": True`:
# the CLI loads each profile's own table beside the model and keeps KN on in both profiles (formal at beta 0.75, `+kn:{kn8}:θ1:β0.75`), so its `tag` (chat) ends in
# `+tri:{trichat8}` and its `formal_tag` keeps `+kn:` and ends in `+tri:{tri8}`.
# A version that ships the colloquial table (docs/spec/semantic-rerank.md §4; hash from data/colloquial.sjlm.sha256) has `"colloquial": True` (the rule tools/kpi.py's
# check_models uses too: the VERSIONS2 row decides, not whether the sha file exists): its colloquial.sjlm goes into the model folder, the chat cells pass
# `--colloquial-core` (as the App loads the table after the small model; the term applies in chat only) and their tag gains `+colloq:{co8}+rc` (the first 8 hex
# of the table) at the end. Formal cells and the anchor run are as without it; a version without the key is unchanged.
# A version that ships the decoder's reading term (docs/spec/decoder.md §5; its data/lexicon/std-exempt.tsv is in the export) has `"reading": True`: the CLI
# then ends EVERY setting's tag (chat, formal, the anchor run, the replay-setting cell) with `+rd+rx:{rx8}+rm` (the first 8 hex of that file, then the reading-mass rule's mark) and no longer marks the colloquial
# tag with `+rc` (the reading-channel term was removed with it). The row of the new version is added at its release (a checkout that has the reading-mass rule, docs/spec/decoder.md §5); a version without the key keeps `+rc` and no `+rd`.
# A version that ships the reading term's syllable normalisation (docs/spec/decoder.md §5) has `"reading_norm": True` besides `"reading": True`: the CLI then ends
# every tag with `+rd+rx:{rx8}+rm+rn`. The row of the new version is added at its release; a version without the key (v0.7.0, v0.8.0) ends in `+rm`, and each
# refuses the other form (the current checkout's replay prints `+rn`, so tools/kpi.py cannot backfill a version without the key, docs/spec/evaluation.md §7).
# A version that ships the context recurrence term (docs/spec/decoder.md §4.6) has `"recur": True`: with `--context` the CLI marks every cell's tag `+recur` right after
# `+ctx` (the anchor run too; the replay-setting cell has no `--context`, so no mark), and the replay's tag has it before the reading marks. The row of the new version is added at its
# release; a version without the key has no mark (its binary has no such term).
# A version that also ships the context recurrence weight on the semantic correction's pool (docs/spec/semantic-rerank.md §3.1.1) has `"pool_recur": True`
# besides `"recur": True`: the CLI then marks `+recur+pr` instead of `+recur` in every cell that has the small model (`--tinylm`; a cell without it has no
# pool, so `+recur` alone), and the replay's tag reads `+recur+pr` with the small model. A version without the key keeps `+recur`.
# A version that ships third-tone sandhi (docs/spec/decoder.md §6.6) has `"tone3": True`: the CLI (with the switch on, its default) then ends every tag, the replay-setting
# cell's included, with `+t3` after the reading marks. A version without the key has no mark, and each refuses the other form.
# A version that also ships colloquial sandhi on the same switch (docs/spec/decoder.md §6.6, §8.7) has `"colloq_sandhi": True` besides `"tone3": True`: the mark
# is then `+t3c`. `+t3` (a version with `"tone3"` alone) and `+t3c` refuse each other like the rest.
# A version that ships the word-boost table (docs/spec/decoder.md §4.8; its data/lexicon/word-boost.tsv is in the export) has `"word_boost": True`: the CLI
# and the replay then mark every tag (the replay-setting cell's included) `+wb:{wb8}` (the first 8 hex of that file) right after the reading marks, before the
# sandhi mark. A version without the key has no mark, and each refuses the other form; a mark with a value (`+wb:{wb8}:b<V>`, the evaluation-only
# `--word-boost V`) is no shipping setting and is refused by both.
# The App also learns locally, re-ranks asynchronously after every key, takes the context from the text field: the CLI does none of that.
VERSIONS2 = {
    "v0.4.0": {"release": "v0.4.0", "flags": ["--context", "--packs", "acg"], "tinylm": False, "tag": "+ctx+acg"},
    "v0.4.1": {"release": "v0.4.1", "flags": ["--context", "--packs", "acg"], "tinylm": True, "tag": "+ctx+tl:{tl8}+acg"},
    "v0.4.2": {"release": "v0.4.2", "flags": ["--context", "--packs", "acg"], "tinylm": True, "tag": "+ctx+tl:{tl8}+acg"},
    "v0.4.3": {"release": "v0.4.3", "flags": ["--context", "--packs", "acg"], "tinylm": True, "tag": "+ctx+tl:{tl8}+acg"},
    "v0.4.4": {"release": "v0.4.4", "flags": ["--context", "--packs", "acg"], "tinylm": True, "kn": True, "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg"},
    "v0.4.5": {"release": "v0.4.5", "flags": ["--context", "--packs", "acg"], "tinylm": True, "kn": True, "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg"},
    "v0.4.6": {"release": "v0.4.6", "flags": ["--context", "--packs", "acg"], "tinylm": True, "kn": True, "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg"},
    "v0.4.7": {"release": "v0.4.7", "flags": ["--context", "--packs", "acg"], "tinylm": True, "kn": True, "tri": True, "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg",
               "formal_tag": "+ctx+tl:{tl8}+acg+tri:{tri8}"},
    "v0.5.0": {"release": "v0.5.0", "flags": ["--context", "--packs", "acg"], "tinylm": True, "kn": True, "tri": True, "colloquial": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg", "formal_tag": "+ctx+tl:{tl8}+acg+tri:{tri8}"},
    # SJ-LM-7 (docs/spec/decoder.md §3.6): measure the branch with `--as sj-lm-7`; the models are the branch's data/*.sha256 files.
    "sj-lm-7": {"release": "sj-lm-7", "flags": ["--context", "--packs", "acg"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
                "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+acg+tri:{tri8}"},
    # v0.6.0: SJ-LM-7's models and the IT+AI pack, on by default like the ACG pack (Shell.swift itPackOn = true; Settings.swift only mirrors it).
    "v0.6.0": {"release": "v0.6.0", "flags": ["--context", "--packs", "acg,it"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg+it+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+acg+it+tri:{tri8}"},
    # v0.6.1: v0.6.0's models and packs; the quotes pack is off by default (Shell.swift quotePackOn = false), so the flags
    # and tags are v0.6.0's (copied from a CLI summary line on typing76 at 9c88b87f).
    "v0.6.1": {"release": "v0.6.1", "flags": ["--context", "--packs", "acg,it"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg+it+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+acg+it+tri:{tri8}"},
    # v0.7.0: v0.6.1's n-gram models with 會意 SJ-SR-8-15M (data/models.tsv), the beauty pack on by default (Shell.swift beautyPackOn = true, App mask 21) and the decoder's reading term
    # (docs/spec/decoder.md §5, with the reading-mass rule), which ends every tag with +rd+rx:{rx8}+rm and drops the colloquial tag's +rc (copied from CLI summary lines on typing76).
    "v0.7.0": {"release": "v0.7.0", "flags": ["--context", "--packs", "acg,it,beauty"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "reading": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg+it+beauty+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+acg+it+beauty+tri:{tri8}"},
    # v0.8.0: v0.7.0's models, the meme pack on by default too (Shell.swift memePackOn = true, packs acg,it,meme,beauty), the context recurrence term (docs/spec/decoder.md §4.6)
    # and its weight on the semantic correction's pool (semantic-rerank.md §3.1.1): `"recur"` and `"pool_recur"` make the tag `+ctx+recur+pr` (copied from CLI summary lines on typing76).
    "v0.8.0": {"release": "v0.8.0", "flags": ["--context", "--packs", "acg,it,meme,beauty"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "reading": True, "recur": True, "pool_recur": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+acg+it+meme+beauty+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+acg+it+meme+beauty+tri:{tri8}"},
    # v0.9.0: v0.8.0's models, packs and context terms, with the reading term's syllable normalisation (docs/spec/decoder.md §5: `"reading_norm"`, the tags end +rm+rn) and
    # third-tone sandhi on by default (docs/spec/decoder.md §6.6, Shell.swift tone3On = true: `"tone3"`, +t3 after the reading marks) (copied from CLI summary lines on typing76).
    "v0.9.0": {"release": "v0.9.0", "flags": ["--context", "--packs", "acg,it,meme,beauty"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "reading": True, "reading_norm": True, "recur": True, "pool_recur": True, "tone3": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+sep:4+acg+it+meme+beauty+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+sep:4+acg+it+meme+beauty+tri:{tri8}"},
    # v0.9.1: v0.9.0's models, packs and context terms, with colloquial sandhi on the same switch as third-tone sandhi (docs/spec/decoder.md §8.7, Shell.swift
    # tone3On = true: `"colloq_sandhi"`, the mark becomes +t3c) (copied from CLI summary lines on typing76).
    "v0.9.1": {"release": "v0.9.1", "flags": ["--context", "--packs", "acg,it,meme,beauty"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "reading": True, "reading_norm": True, "recur": True, "pool_recur": True, "tone3": True, "colloq_sandhi": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+sep:4+acg+it+meme+beauty+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+sep:4+acg+it+meme+beauty+tri:{tri8}"},
    # v1.0.0: v0.9.1's models and packs (same seven model files; packs acg/it/meme/beauty on, quotes off, fuzzy off, abbreviation off), plus the word-boost table
    # (docs/spec/decoder.md §4.8: `"word_boost"`, +wb:{wb8} after the reading marks, before +t3c). Marks checked on the 12-row prefix of eval/dev/user-typing.txt at 42430683:
    # chat `lm-chat+ctx+recur+pr+kn:880ee87c:θ1:β1+tl:ee109fb2+sep:4+acg+it+meme+beauty+tri:24ee8645+colloq:81c2470d+rd+rx:d96f1e8f+rm+rn+wb:eaee7468+t3c`,
    # formal `lm-formal+ctx+recur+pr+kn:880ee87c:θ1:β0.75+tl:ee109fb2+sep:4+acg+it+meme+beauty+tri:34305a2d+rd+rx:d96f1e8f+rm+rn+wb:eaee7468+t3c`.
    "v1.0.0": {"release": "v1.0.0", "flags": ["--context", "--packs", "acg,it,meme,beauty"], "tinylm": True, "kn": True, "tri": True, "tri_chat": True, "colloquial": True,
               "reading": True, "reading_norm": True, "word_boost": True, "recur": True, "pool_recur": True, "tone3": True, "colloq_sandhi": True,
               "tag": "+ctx+kn:{kn8}:θ1:β1+tl:{tl8}+sep:4+acg+it+meme+beauty+tri:{trichat8}", "formal_tag": "+ctx+kn:{kn8}:θ1:β0.75+tl:{tl8}+sep:4+acg+it+meme+beauty+tri:{tri8}"},
}
# Anchor (docs/spec/evaluation.md §7.7): S7h's measurement, `--override-packs off`, chat, the CLI's own variants table.
ANCHOR = {
    "v0.4.0": {"cvtune": 3364, "wikitune": 2067, "dev302": 241, "typing76": 66, "fw": 154, "lytune": 3986, "wikitypo": 136},
    "v0.4.1": {"cvtune": 3443, "wikitune": 2170, "dev302": 259, "typing76": 69, "fw": 157, "lytune": 4044, "wikitypo": 134},
}
SUMMARY = re.compile(r"^## (\S+)  (\S+)  \{'n': (\d+), 'top1': (\d+), 'oracle@64': (\d+), 'top1_sha256': '([0-9a-f]{64})'\}$", re.M)
RERANK = re.compile(r"tinylm: rerank n=(\d+) p50=([\d.]+) ms p95=([\d.]+) ms")


def version_labels(refs, as_):
    """Table key of every ref; `--as` names the last ref (a commit without a tag yet)."""
    labels = list(refs)
    if as_:
        labels[-1] = as_
    for l in labels:
        if l not in VERSIONS2:
            die(f"{l!r} is not in the suite-v2 settings table ({', '.join(VERSIONS2)}): add its release, shipped flags and setting tag to VERSIONS2 "
                f"in tools/bench.py first (docs/spec/evaluation.md §7.3); an untagged commit is named with --as VERSION")
    if len(set(labels)) != len(labels):
        die("the same version twice")
    return labels


def resolve_models(ver, spec):
    """-> {file name: (path, sha256)}: hashes come from the exported version's data/*.sha256, files from MODELS/<sha256>/<name>."""
    out = {}
    for n in ["bigram.sjlm", "classes.sjc"] + (["kn.sjkn"] if spec.get("kn") else []) + (["trigram.sjt3"] if spec.get("tri") else []) + (["trigram-chat.sjt3"] if spec.get("tri_chat") else []) \
            + (["tinylm.sjtl"] if spec["tinylm"] else []) + (["colloquial.sjlm"] if spec.get("colloquial") else []):
        f = os.path.join(ver.dir, "data", n + ".sha256")
        if not os.path.isfile(f):
            die(f"{ver.label}: the export has no data/{n}.sha256")
        want = open(f).read().split()[0]
        p = os.path.join(MODELS, want, n)
        local = os.path.join(ROOT, "data", "lm", n)   # the checkout's own copy (scripts/fetch-models.sh) when it is the same file
        if not os.path.isfile(p) and os.path.isfile(local) and sha_file(local) == want:
            os.makedirs(os.path.dirname(p), exist_ok=True)
            shutil.copy2(local, p + ".tmp")   # through a temp name: an interrupted copy never sits at p, where the next run would trust it
            os.replace(p + ".tmp", p)
            print(f"  {ver.label}: {n} copied from data/lm (sha256 {want[:16]}…)")
        if not os.path.isfile(p):
            die(f"{ver.label}: model file missing: {p}, and {local} is not that file either; for the version being released run "
                f"scripts/fetch-models.sh in this checkout (it fills data/lm and checks every hash), otherwise download {n} from its own Release "
                f"(docs/spec/models.md §11 names it; {spec['release']} is the app release, which carries no model files), check its SHA-256 is {want}, and put it at {p}")
        if sha_file(p) != want:
            die(f"{ver.label}: {p} does not match data/{n}.sha256 ({want})")
        out[n] = (p, want)
    return out


def setup_models(ver, spec, td):
    """A model folder with only bigram.sjlm and classes.sjc, plus kn.sjkn, trigram.sjt3 and trigram-chat.sjt3 for a version that ships them (the CLI loads
    classes.sjc beside --lm, turns KN on when it sees kn.sjkn and reads each profile's own table when it sees trigram.sjt3 / trigram-chat.sjt3), and
    colloquial.sjlm for a version with `"colloquial"` (not read from the folder: the chat cells name it with --colloquial-core)."""
    ver.spec, ver.models = spec, resolve_models(ver, spec)
    d = os.path.join(td, ver.label)
    os.makedirs(d)
    for n in ("bigram.sjlm", "classes.sjc") + (("kn.sjkn",) if spec.get("kn") else ()) + (("trigram.sjt3",) if spec.get("tri") else ()) \
            + (("trigram-chat.sjt3",) if spec.get("tri_chat") else ()) + (("colloquial.sjlm",) if spec.get("colloquial") else ()):
        os.symlink(ver.models[n][0], os.path.join(d, n))
    ver.lm = os.path.join(d, "bigram.sjlm")
    ver.tl = ver.models["tinylm.sjtl"][0] if spec["tinylm"] else None
    ver.tl8 = ver.models["tinylm.sjtl"][1][:8] if spec["tinylm"] else ""
    ver.kn8 = ver.models["kn.sjkn"][1][:8] if spec.get("kn") else ""
    ver.tri8 = ver.models["trigram.sjt3"][1][:8] if spec.get("tri") else ""
    ver.trichat8 = ver.models["trigram-chat.sjt3"][1][:8] if spec.get("tri_chat") else ""
    ver.co = os.path.join(d, "colloquial.sjlm") if spec.get("colloquial") else None
    ver.co8 = ver.models["colloquial.sjlm"][1][:8] if spec.get("colloquial") else ""
    ver.rx8 = ""
    if spec.get("reading"):
        f = os.path.join(ver.dir, "data", "lexicon", "std-exempt.tsv")
        if not os.path.isfile(f):
            die(f"{ver.label}: the export has no data/lexicon/std-exempt.tsv (the version has \"reading\": True)")
        ver.rx8 = sha_file(f)[:8]
    ver.wb8 = ""
    if spec.get("word_boost"):
        f = os.path.join(ver.dir, "data", "lexicon", "word-boost.tsv")
        if not os.path.isfile(f):
            die(f"{ver.label}: the export has no data/lexicon/word-boost.tsv (the version has \"word_boost\": True)")
        ver.wb8 = sha_file(f)[:8]


def ship_flags(ver, anchor):
    f = list(ver.spec["flags"])
    if anchor:  # --override-packs off
        i = f.index("--packs")
        del f[i:i + 2]
    return f


def spec_tag(ver, prof):
    """The setting tag the settings table gives `ver` for `prof` (the formal profile has its own when the version ships a trigram table)."""
    t = ver.spec["formal_tag"] if prof == "formal" and "formal_tag" in ver.spec else ver.spec["tag"]
    t = t.format(tl8=ver.tl8, kn8=getattr(ver, "kn8", ""), tri8=getattr(ver, "tri8", ""), trichat8=getattr(ver, "trichat8", ""))
    if ver.spec.get("recur"):   # the CLI prints `+recur` after `+ctx` (docs/spec/decoder.md §4.6), `+recur+pr` with the pool weight and a small model
        pr = "+pr" if ver.spec.get("pool_recur") and getattr(ver, "tl", None) else ""
        t = t.replace("+ctx", "+ctx+recur" + pr, 1)
    return t + colloq_tag(ver, prof) + reading_tag(ver)


def colloq_tag(ver, prof):
    """`+colloq:<sha8>` for the chat cells of a version that ships the colloquial table, with `+rc` after it for a version before the reading term (the
    reading-channel term shipped with the table and was on by default, so the CLI's tag carried `+rc`; a `"reading"` version removed it), else ""."""
    rc = "" if ver.spec.get("reading") else "+rc"
    return f"+colloq:{ver.co8}{rc}" if getattr(ver, "co8", "") and prof == "chat" else ""


def reading_tag(ver):
    """`+rd+rx:<sha8 of std-exempt.tsv>+rm`, the last marks of every setting's tag of a `"reading"` version (docs/spec/decoder.md §5; `+rm` is the reading-mass rule),
    then `+rn` for a `"reading_norm"` version (the syllable normalisation), else ""; then `+wb:<sha8 of word-boost.tsv>` for a `"word_boost"` version
    (the word-boost table, docs/spec/decoder.md §4.8); then the sandhi mark (`tone3_tag`)."""
    rd = f"+rd+rx:{ver.rx8}+rm" + ("+rn" if ver.spec.get("reading_norm") else "") if getattr(ver, "rx8", "") else ""
    wb = f"+wb:{ver.wb8}" if getattr(ver, "wb8", "") else ""
    return rd + wb + tone3_tag(ver.spec)


def tone3_tag(spec):
    """The sandhi mark of a version's tags (the CLI's and the replay's): `+t3` for a `"tone3"` version (third-tone sandhi, docs/spec/decoder.md §6.6), `+t3c` when it
    also has `"colloq_sandhi"` (colloquial sandhi on the same switch, §8.7), "" without the key."""
    if spec.get("colloq_sandhi") and not spec.get("tone3"):
        raise RuntimeError('a version with "colloq_sandhi" needs "tone3" too')
    return ("+t3c" if spec.get("colloq_sandhi") else "+t3") if spec.get("tone3") else ""


def expected_tag(ver, prof, anchor):
    t = spec_tag(ver, prof)
    return f"lm-{prof}" + (t.replace("+acg", "").replace(colloq_tag(ver, prof), "") if anchor else t)


def replay_tag(ver, prof="chat"):
    """Setting tag of the replay-setting CLI cell (version's bigram + classes, nothing else): `lm-<prof>`, plus the version's own `+kn:...` part
    when its model folder holds kn.sjkn (the CLI turns KN on beside the model, so the cell carries the same KN tag as the shipping cells), then the
    profile's `+tri:...` part when the setting tag has one (v0.4.7 to v0.5.0: formal only, and it replaces the `+kn:` part, which that tag lacks; the
    `"tri_chat"` versions: both profiles, after the `+kn:` part)."""
    tri = re.search(r"\+tri:[^+]*", spec_tag(ver, prof))
    kn = re.search(r"\+kn:[^+]*", spec_tag(ver, prof)) if ver.spec.get("kn") else None
    return f"lm-{prof}" + (kn.group() if kn else "") + (tri.group() if tri else "") + reading_tag(ver)


def cli_env(anchor):
    e = dict(os.environ)
    e.pop("SHANJIE_VARIANTS", None)
    if not anchor:  # the anchor uses the CLI's own table, as S7h did
        e["SHANJIE_VARIANTS"] = VARIANTS
    return e


def cell_cmd(ver, prof, rows, dump, rowstats, anchor):
    return ([ver.cli, "--lm", ver.lm, "--profile", prof, "--rows", rows] + (["--dump", dump] if dump else []) + ["--rowstats", rowstats]
            + ship_flags(ver, anchor) + (["--tinylm", ver.tl] if ver.tl else [])
            + (["--colloquial-core", ver.co] if getattr(ver, "co", None) and prof == "chat" and not anchor else []))


def parse_summary(out):
    m = SUMMARY.findall(out)
    if len(m) != 1:
        raise RuntimeError(f"expected one CLI summary line, got {len(m)}: {out.strip()[-200:]}")
    name, tag, n, top1, o64, sha = m[0]
    return {"name": name, "tag": tag, "n": int(n), "top1": int(top1), "oracle64": int(o64), "top1_sha256": sha}


def parse_rowstats(path, n):
    """`row<TAB>ok<TAB>errors<TAB>gold_len` per row from 1 (numbers only) -> per-row ok vector."""
    ok = []
    for i, l in enumerate(open(path, encoding="utf-8").read().split("\n")[:-1], 1):
        f = l.split("\t")
        if len(f) != 4 or not all(x.isdigit() for x in f) or int(f[0]) != i or f[1] not in ("0", "1"):
            raise RuntimeError(f"rowstats line {i} is malformed")
        ok.append(f[1] == "1")
    if len(ok) != n:
        raise RuntimeError(f"rowstats has {len(ok)} rows, the CLI summary says {n}")
    return ok


def cell_paths(ctx, ver, name, prof, anchor):
    base = os.path.join(ctx.private_root, "bench/rows-v2") if SETS2[name][2] else os.path.join(CACHE, "rows-v2")
    d = os.path.join(base, ver.sha, "anchor" if anchor else "ship")
    os.makedirs(d, exist_ok=True)
    return os.path.join(d, f"{name}.{prof}.dump.tsv"), os.path.join(d, f"{name}.{prof}.rowstats.tsv")


def run_cell2(ctx, ver, name, prof, anchor):
    """One CLI run with the version's shipped flags; the result is the CLI's chosen sentence (rowstats), not the dump's first row."""
    rows = ctx.files[name]
    dump, rs = cell_paths(ctx, ver, name, prof, anchor)
    check = not ver.tl and not anchor  # no rerank: the dump's first row is the chosen one, so the tool's own lenient scoring must agree row for row
    m = parse_summary(sh(cell_cmd(ver, prof, rows, dump if check else None, rs, anchor), cwd=ver.dir, env=cli_env(anchor)))
    want = expected_tag(ver, prof, anchor)
    if m["tag"] != want:
        raise RuntimeError(f"{name}/{prof}: CLI setting tag {m['tag']} != {want} from the settings table")
    if m["n"] != len(truths(rows)):
        raise RuntimeError(f"{name}/{prof}: CLI scored {m['n']} rows, the set has {len(truths(rows))}")
    ok = parse_rowstats(rs, m["n"])
    if sum(ok) != m["top1"]:
        raise RuntimeError(f"{name}/{prof}: rowstats top1 {sum(ok)} != CLI summary top1 {m['top1']}")
    if check:
        res, ok2 = score(rows, dump)
        os.remove(dump)  # read once here, never reused
        if ok2 != ok or res["top1_sha256"] != m["top1_sha256"]:
            raise RuntimeError(f"{name}/{prof}: top1 recomputed from the dump disagrees with rowstats ({res['top1']} vs {m['top1']})")
    return {"n": m["n"], "top1": m["top1"], "oracle64": m["oracle64"], "top1_sha256": m["top1_sha256"], "tag": m["tag"]}, ok


def measure_speed2(ctx, vers):
    """Replay speed with the replay's own settings (version's bigram + classes, no packs, no context, no rerank), 3 interleaved rounds, for
    the chat profile (the top-level numbers) and the formal one (`out["formal"]`, replay's 5th argument; a version with a trigram table
    loads it either way, so its chat row carries the table's memory too). The consistency check runs one more CLI cell with exactly those
    settings and the same profile (not the result cells) and compares row for row. A profile that fails gets `{"error": ...}` in its own place."""
    rows = ctx.files["dev302"]
    want, errs, runs, rr = {}, {}, {(v.sha, p): [] for v in vers for p in PROFILES2}, {v.sha: [] for v in vers}
    with tempfile.TemporaryDirectory() as td:
        for v in vers:
            for prof in PROFILES2:
                try:
                    dump = os.path.join(td, v.label + "." + prof + ".dump")
                    tag = parse_summary(sh([v.cli, "--lm", v.lm, "--profile", prof, "--rows", rows, "--dump", dump], cwd=v.dir, env=cli_env(False)))["tag"]
                    if tag != replay_tag(v, prof):
                        raise RuntimeError("the replay-setting CLI cell carries setting tag " + tag)
                    want[v.sha, prof] = [c[0] for c in read_dump(dump)]
                except Exception as e:
                    errs[v.sha, prof] = f"replay-setting CLI cell failed: {str(e)[-300:]}"
        for rnd in range(3):
            for v in vers:
                for prof in PROFILES2:
                    if (v.sha, prof) in errs:
                        continue
                    with tempfile.TemporaryFile() as out:
                        cmd = [v.replay, os.path.join(v.dir, "data/lexicon"), v.lm, rows, td + "/c"] + (["formal"] if prof == "formal" else [])
                        p = subprocess.Popen(cmd, stdout=out, stderr=subprocess.PIPE, text=True)
                        _, st, ru = os.wait4(p.pid, 0)
                        p.returncode = os.waitstatus_to_exitcode(st)
                        if p.returncode:
                            errs[v.sha, prof] = f"replay failed ({p.returncode}): {p.stderr.read()[-300:]}"
                            continue
                        out.seek(0)
                        m = json.loads(out.read())
                    got = open(td + "/c", encoding="utf-8").read().split("\n")[:-1]
                    w = want[v.sha, prof]
                    bad = [i + 1 for i in range(max(len(got), len(w))) if i >= len(got) or i >= len(w) or got[i] != w[i]]
                    if bad:
                        errs[v.sha, prof] = f"replay differs from the replay-setting CLI cell at rows {bad[:20]} ({len(bad)} of {len(w)})"
                        continue
                    m["rss_mb"] = ru.ru_maxrss / 2 ** 20  # macOS reports bytes
                    runs[v.sha, prof].append(m)
        # rerank latency the CLI prints on stderr: after every replay round, so no replay starts on a CPU a rerank run just heated,
        # and alone, so the parallel accuracy cells do not skew it
        for rnd in range(3):
            for v in vers:
                if not v.tl or (v.sha, "chat") in errs:
                    continue
                r = subprocess.run(cell_cmd(v, "chat", rows, None, td + "/rr.rs", False), capture_output=True, text=True, cwd=v.dir, env=cli_env(False))
                g = RERANK.search(r.stderr)
                if r.returncode or not g:
                    errs[v.sha, "chat"] = f"rerank timing run failed ({r.returncode}): {r.stderr[-300:]}"
                    continue
                rr[v.sha].append((float(g.group(2)), float(g.group(3))))
    out = {}
    for v in vers:
        res = {}
        for prof in PROFILES2:
            if (v.sha, prof) in errs:
                res[prof] = {"error": errs[v.sha, prof]}
                continue
            r = runs[v.sha, prof]
            n = len(want[v.sha, prof])
            res[prof] = {"rows_match": f"{n}/{n}", "keys": r[0]["keys"], "rounds": len(r),
                         "p95_us": statistics.median(x["p95_us"] for x in r), "max_us": max(x["max_us"] for x in r),
                         "load_ms": statistics.median(x["load_ms"] for x in r), "rss_mb": max(x["rss_mb"] for x in r)}
        out[v.sha] = {**res["chat"], "formal": res["formal"]}
        # every round's raw values, kept beside the medians above (which are computed from the same numbers and mean what they always did)
        out[v.sha]["speed_rounds"] = {
            **{prof: [{k: x[k] for k in ("p95_us", "max_us", "load_ms", "rss_mb")} for x in runs[v.sha, prof]]
               for prof in PROFILES2 if (v.sha, prof) not in errs},
            "rerank_ms": [{"p50": a, "p95": b} for a, b in rr[v.sha]]}
        if rr[v.sha] and "error" not in res["chat"]:
            out[v.sha]["rerank_p50_ms"] = statistics.median(a for a, _ in rr[v.sha])
            out[v.sha]["rerank_p95_ms"] = statistics.median(b for _, b in rr[v.sha])
    return out


def tm_running():
    """Whether Time Machine is backing up now: True or False from `tmutil status` (`Running = 1`), None when it cannot be told (not
    macOS, tmutil missing, failing or not answering in 30 s). docs/spec/evaluation.md §7.5."""
    if sys.platform != "darwin":
        return None
    try:
        r = subprocess.run(["tmutil", "status"], capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return None
    if r.returncode:
        return None
    return bool(re.search(r"^\s*Running = 1;", r.stdout, re.M))


def load1():
    return os.getloadavg()[0]


def speed_window(ctx, vers, measure=None, tm=tm_running, load=load1):
    """The speed measurement with the machine's state read right before and right after it (docs/spec/evaluation.md §7.5): the 1-minute
    load and whether Time Machine is backing up. Returns (what `measure_speed2` returns, the four fields for the result's machine block).
    Without dev302 nothing is measured or read: ({}, {}). tools/kpi.py judges the speed column by these fields (§8.2)."""
    if "dev302" not in ctx.files:
        return {}, {}
    before = (load(), tm())
    speed = (measure or measure_speed2)(ctx, vers)
    after = (load(), tm())
    return speed, {"speed_load_before": before[0], "speed_tm_before": before[1], "speed_load_after": after[0], "speed_tm_after": after[1]}


def preflight2(args):
    ctx = Ctx()
    if sha_file(VARIANTS) != VARIANTS_SHA:
        die("suite variants.tsv does not match its pinned SHA-256 (the suite changed; bump the suite version)")
    ctx.private_root = os.path.abspath(os.path.expanduser(args.private_root)) if args.private_root else None
    ctx.files, ctx.fp = {}, {}
    for name, (f, want, private) in SETS2.items():
        if private:
            f = os.path.join(ctx.private_root, f) if ctx.private_root else None
            if not f or not os.path.isfile(f):
                print(f"bench: {name}: no private data (set --private-root or SHANJIE_PRIVATE), column skipped", file=sys.stderr)
                continue
        elif not os.path.isfile(f):
            die(f"{name}: missing set file {f}")
        got = sha_file(f)
        if want and got != want:
            die(f"{name}: SHA-256 of {f} does not match the pinned value")
        ctx.files[name], ctx.fp[name] = f, got
    return ctx


def cmd_run2(args):
    if args.lm:
        die("--lm is not used by suite v2 (models come from data/*.sha256 and the cache folder's bench/models)")
    if args.base:
        die("--base belongs to suite v1; suite v2 compares each version with the ref before it")
    anchor = args.override_packs == "off"
    labels = version_labels(args.refs, args.as_)
    if anchor and any(l not in ANCHOR for l in labels):
        die(f"--override-packs off checks S7h's anchor, which exists only for {', '.join(ANCHOR)}")
    args.label = args.label or "+".join(labels)
    out = os.path.join(RESULTS, "v2-" + args.label + ".json")
    if not anchor and os.path.isfile(out) and any("holdout" in r for r in json.load(open(out, encoding="utf-8")).get("versions", [])):
        die(f"{out} holds holdout numbers, which are measured once and cannot be re-run; use another --label or move the file first")
    ctx = preflight2(args)
    cells = [(n, p) for n in SETS2 if n in ctx.files for p in (["chat"] if anchor else PROFILES2) if not anchor or n in ANCHOR[labels[0]]]
    load0 = os.getloadavg()[0]
    vers = []
    for r, l in zip(args.refs, labels):
        v = Ver(r)
        v.label = l
        vers.append(v)
    result = {"label": args.label, "suite": "v2", "date": datetime.date.today().isoformat(), "variants_sha256": VARIANTS_SHA,
              "sets": {n: {"sha256": ctx.fp.get(n), "private": SETS2[n][2]} if n in ctx.files else {"missing": True} for n in SETS2}, "versions": []}
    oks, failed = {}, False
    td = tempfile.TemporaryDirectory()
    for v in vers:
        try:
            v.build()
        except Exception as e:
            die(f"{v.ref}: build failed: {e}")
        setup_models(v, VERSIONS2[v.label], td.name)
        rec = {"ref": v.ref, "version": v.label, "sha": v.sha, "lexicon_sha256": v.lexicon_sha,
               "models": {n: h for n, (_, h) in v.models.items()}, "flags": ship_flags(v, anchor) + (["--tinylm", "<file>"] if v.tl else []) + (["--colloquial-core", "<file>"] if getattr(v, "co", None) and not anchor else []),
               "tag": spec_tag(v, "chat"), "formal_tag": spec_tag(v, "formal"), "fingerprints": dict(ctx.fp), "accuracy": {}}
        result["versions"].append(rec)

        def one(n, p):
            try:
                return run_cell2(ctx, v, n, p, anchor)
            except Exception as e:
                return {"error": str(e)[-400:]}, None
        with ThreadPoolExecutor(max_workers=3) as ex:
            futs = {c: ex.submit(one, *c) for c in cells}
        for (n, p), f in futs.items():
            res, ok = f.result()
            rec["accuracy"][f"{n}/{p}"] = res
            if ok is None:
                failed = True
                print(f"bench: {v.label} {n}/{p}: {res['error']}", file=sys.stderr)
            else:
                oks[(v.sha, n, p)] = ok
        for n in SETS2:
            if n not in ctx.files:
                rec["accuracy"][f"{n}/chat"] = {"missing": True}
    if anchor:  # docs/spec/evaluation.md §7.7: stop when the anchor does not match; nothing is written
        for v, rec in zip(vers, result["versions"]):
            for n, want in ANCHOR[v.label].items():
                got = rec["accuracy"].get(f"{n}/chat", {}).get("top1")
                print(f"anchor {v.label} {n}/chat: {got} (want {want}) {'ok' if got == want else 'MISMATCH'}")
                failed |= got != want
        sys.exit(1 if failed else 0)
    for i, v in enumerate(vers):  # compare each version with the one before it, same run, same sets
        if i == 0:
            continue
        rec, pv, prec = result["versions"][i], vers[i - 1], result["versions"][i - 1]
        rec["vs"] = pv.ref
        rec["vs_prev"] = {}
        for (n, p) in cells:
            cell = f"{n}/{p}"
            if (v.sha, n, p) not in oks:  # this version's cell failed; the error is in its accuracy entry
                continue
            if (pv.sha, n, p) not in oks:
                rec["vs_prev"][cell] = {"error": "previous version's cell failed: " + prec["accuracy"][cell].get("error", "")[-200:]}
                continue
            new, old = oks[(v.sha, n, p)], oks[(pv.sha, n, p)]  # same set file, both checked against its row count in run_cell2
            fixed = sum(a and not b for a, b in zip(new, old))
            broken = sum(b and not a for a, b in zip(new, old))
            rec["vs_prev"][cell] = {"fixed": fixed, "broken": broken, "p": mcnemar(fixed, broken)}
    speed, window = speed_window(ctx, vers)
    for rec, v in zip(result["versions"], vers):
        rec["speed"] = speed.get(v.sha, {"error": "no dev302"})
        for part, sp in (("", rec["speed"]), (" formal", rec["speed"].get("formal", {}))):
            if "error" in sp:
                failed = True
                print(f"bench: {v.label}{part}: {sp['error']}", file=sys.stderr)
    td.cleanup()
    result["env"] = {"machine": sh(["sysctl", "-n", "hw.model"]).strip(), "macos": platform.mac_ver()[0],
                     "cargo": sh(["cargo", "--version"]).strip(), "load_avg_start": load0, "load_avg_end": os.getloadavg()[0], **window}
    os.makedirs(RESULTS, exist_ok=True)
    with open(out, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=1)
        f.write("\n")
    sys.exit(1 if failed else 0)


def render_v2(results):
    """The suite-v2 section, appended after the suite-v1 text (starts with a blank line, ends with a newline)."""
    cells = [f"{n}/{p}" for n in SETS2 for p in PROFILES2]
    L = ["", "## 套件 v2（每一版用自己出貨的設定）", "",
         "規格：`docs/spec/evaluation.md §7`。和套件 v1 不同：每一版用出貨時的模型與 CLI 旗標，不是同一個 model-v1；逐列對錯取自 CLI 選出的那一句（`--rowstats`），語意校正開著時不是 dump 的第一名；聊天與書面兩種設定都量。", "",
         "### 出貨設定", "", "| 版本 | 被量的 commit | 模型（SHA-256 前 8 碼） | CLI 旗標 |", "|---|---|---|---|"]
    for res in results:
        for rec in res["versions"]:
            L.append(f"| {rec['version']} | `{rec['sha'][:7]}` | " + "、".join(f"{n} `{h[:8]}`" for n, h in rec["models"].items()) + " | `" + " ".join(rec["flags"]) + "` |")
    L += ["", "依據：App 預設開動漫詞包、組字用前文；語意校正從 v0.4.1 起預設開；降權表預設開。**CLI 沒有模擬的 App 行為**：本機學習（CLI 不學）；殼在每個鍵之後非同步重排、CLI 每列只排一次；殼的前文來自輸入框、CLI 用列檔的前文欄；聊天或書面由 App 決定，這裡兩種都量。所以這張表不是「和 App 完全相同」。推論（沒量過）：App 裡在重排結果回來之前就送出的列保留 n-gram 的第一名，所以開著語意校正的版本在 App 裡的改善可能比表上小；本機學習對各版的影響也沒量。", ""]
    L += ["### 準確率（top1，寬鬆對照）", "", "每格：top1%、答對／列數、和上一版比的「修好 / 弄壞，McNemar 雙尾精確 p」。錯字回報、fw、cvtune、wikitune、lytune、wikitypo、dev302 與 discordtune 在調參或選值時被看過，不是未見資料；dev302 是挑戰集，只當參考；唯一沒被看過的是保留集。"]
    for res in results:
        vs = res["versions"]
        L += ["", f"#### {res['label']}（{res['date']}）", "", "| 集合／設定 | 列數 | " + " | ".join(r["version"] for r in vs) + " |", "|---|---|" + "---|" * len(vs)]
        for c in cells:
            n = next((r["accuracy"][c]["n"] for r in vs if "n" in r.get("accuracy", {}).get(c, {})), "—")
            L.append(f"| {c} | {n} | " + " | ".join(cell_text(r, c) if "accuracy" in r else "失敗" for r in vs) + " |")
    hcols = holdout_cols(results)
    L += ["", "### 保留集", "",
          "只在推 `v*` tag 前跑一次：由沒參與實作的審查者以 `evalstats compare --net` 比上一版與新版，再把 n 與兩版的 top1（可再加 `fixed`、`broken`、`p`）、`rows_sha256`（口語半邊是 `talk.txt` 的 sha256，新聞半邊是那個私人檔的 sha256，**一定要填**，沒填的數字用 n 分欄）和實際量的 commit 填進 results JSON 的 `holdout`（`{\"commit\": …, \"chat\": {n, top1, fixed, broken, p, rows_sha256}, \"formal\": ...}`）。**2026-10-29 起 `chat` 是口語半邊（`--set holdout`，只讀 `talk.txt`，n 150），`formal` 是新聞半邊（私人檔 `--rows … --profile formal`）**，欄位依各自的 `rows_sha256` 分開。下表版本下面的 commit 是保留集實際量的那一個；它和上面「出貨設定」表被量的 commit 在 `docs/spec/evaluation.md` §7.10 列的路徑上必須沒有差異，或差異不改輸出（出貨設定的 rowstats 逐位元組相同，比對結果寫在發版 PR 的說明；docs/spec/evaluation.md §7.10）。", "",
          "| 版本 | " + " | ".join(holdout_head(results, hcols)) + " |", "|---|" + "---|" * len(hcols)]
    for res in results:
        for rec in res["versions"]:
            h = rec.get("holdout", {})
            L.append(f"| {rec['version']}<br>`{h.get('commit', rec['sha'])[:7]}` | " + " | ".join(holdout_cell(h, c, oracle=False) for c in hcols) + " |")
    L += ["", "### 速度與記憶體（同場）", "",
          "重播程式用該版的 `bigram.sjlm` 與 `classes.sjc`，**不載詞包、沒有前文、沒有語意校正**（重播是同步打鍵，語意校正是非同步、不在按鍵路徑上）；標準排列、dev302，每版 3 輪輪流，p95 取中位數；每版兩列：聊天（版本名）與書面（版本名後加「書面」；重播程式的第五個參數 `formal`，舊的結果檔沒有這一列時顯示「—」）。有 trigram 表的版本，兩列都把表載進記憶體（只有書面用它）。「重播＝CLI」是和另跑的一格同設定 CLI（`--profile` 同該列，不帶 `--context`、`--packs`、`--tinylm`）逐列比。重排是 CLI 在 stderr 印的語意校正每列耗時（p50／p95：三輪重播都跑完之後再跑三次、取中位數，不和其他格同時跑）。", "",
          "| 版本 | 日期 | 機型／macOS／load avg | p95 | max | 載入 | RSS | 按鍵數 | 重播＝CLI | 重排 p50／p95 |", "|---|---|---|---|---|---|---|---|---|---|"]
    def speed_row(head, s, rr_text):
        if "error" in s:
            return head + " 失敗：" + s["error"].replace("|", "/").replace("\n", " ")[:300] + " | | | | | | |"
        return head + f" {s['p95_us'] / 1000:.3f} ms | {s['max_us'] / 1000:.2f} ms | {s['load_ms']:.0f} ms | {s['rss_mb']:.0f} MB | {s['keys']} | {s['rows_match']} | {rr_text} |"
    for res in results:
        e = res["env"]
        for rec in res["versions"]:
            s = rec.get("speed", {"error": "沒有速度結果"})
            head = f"| {rec['version']} | {res['date']} | {e['machine']} / {e['macos']} / {e['load_avg_start']:.1f}→{e['load_avg_end']:.1f} |"
            rr = f"{s['rerank_p50_ms']:.2f}／{s['rerank_p95_ms']:.2f} ms" if "rerank_p50_ms" in s else "—（沒有語意校正）"
            L.append(speed_row(head, s, rr))
            f = s.get("formal")  # results written before the formal replay row existed have none
            head = f"| {rec['version']} 書面 | {res['date']} | 同上 |"
            L.append(speed_row(head, f, "—（重播不含語意校正）") if f else head + " — | — | — | — | — | — | — |")
    L += ["", "### 量測規則（套件 v2）", "",
          "- 集合凍結：dev302、typing76、probe 與套件 v1 同檔；user-reported 是 `eval/dev/user-reported.txt` 76beb24 時的前 80 列、fw 是 `eval/rerank/s7e-function-words.txt`（兩者在 `eval/bench/suite-v2/`）；cvtune、wikitune、lytune、wikitypo 不進 repo；SHA-256 都寫死在工具裡。計分用套件 v1 的 `variants.tsv`。",
          "- 每一版的模型雜湊取自該版 `data/*.sha256`，檔案放在快取資料夾（預設 `~/.cache/shanjie`，環境變數 `SHANJIE_CACHE`）的 `bench/models/<sha256>/`；工具為每版組只含 `bigram.sjlm` 與 `classes.sjc` 的資料夾（出貨帶 `kn.sjkn` 的版本，model-v6 起，另放它自己的 `kn.sjkn`，CLI 在模型旁自動開 KN；沒有的版本不放，所以自動載入 `kn.sjkn` 會讓該格失敗；出貨帶 `trigram.sjt3` 的版本也放它自己的表，CLI 只在書面設定載入、摘要行多 `+tri:`、同時關 KN，所以這種版本的書面格另有預期標記 `formal_tag`）。",
          "- 每一格的 CLI 摘要行設定標記必須等於工具裡設定表推出的字串，不符就該格失敗。沒有 `--tinylm` 的格另從 dump 重算 top1，要和 rowstats 逐列相同。",
          "- 重跑：`tools/bench.py run --suite v2 <上一版 tag> <commit> --as <新版> --private-root <目錄>`，再 `tools/bench.py table`。新版要先在工具的 `VERSIONS2` 加一列（Release 名、出貨旗標、摘要行設定標記）。`--override-packs off` 是對 S7h 錨點的檢查（只有 v0.4.0、v0.4.1），不寫結果。", ""]
    return "\n".join(L)


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("refs", nargs="+")
    r.add_argument("--label")
    r.add_argument("--base", help="compare the first ref with this one (not measured for speed)")
    r.add_argument("--lm")
    r.add_argument("--private-root", default=DEFAULT_PRIVATE)
    r.add_argument("--suite", choices=["v1", "v2"], default="v1")
    r.add_argument("--as", dest="as_", help="suite v2: settings-table version for the last ref (a commit without a tag yet)")
    r.add_argument("--override-packs", choices=["off"], help="suite v2: drop --packs acg and check S7h's anchor (nothing is written)")
    add_legacy_arg(r)
    t = sub.add_parser("table")
    t.add_argument("--md", help="where to write the full table (default $SHANJIE_TABLES/benchmark.md; never inside this repository)")
    rf = sub.add_parser("reference")
    rf.add_argument("--private-root", default=DEFAULT_PRIVATE)
    cs = sub.add_parser("check-static")
    cs.add_argument("--json", default=STATIC)
    a = ap.parse_args()
    if a.cmd == "run":
        set_legacy(a)
    if a.cmd == "run" and a.suite == "v2":
        cmd_run2(a)
    elif a.cmd == "run":
        if a.as_ or a.override_packs:
            die("--as and --override-packs belong to --suite v2")
        a.label = a.label or "+".join(x.replace("/", "_") for x in a.refs)
        cmd_run(a)
    elif a.cmd == "reference":
        cmd_reference(a)
    elif a.cmd == "check-static":
        cmd_check_static(a)
    else:
        cmd_table(a)


if __name__ == "__main__":
    main()
