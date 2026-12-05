#!/usr/bin/env python3
"""WIN-POLL-1 (docs/contracts/win-poll-tick.md section 1 item 1, acceptance 1): result ready -> visible.

Reads the numbers-only timing files of one measurement (docs/spec/windows-tip.md 3.11, 5.8): the DLL's `timing-<pid>.txt` and the host's `host-<pid>.txt`
(lines `<event>\\t<start_us>\\t<end_us>`, one QPC clock), and reports, per endpoint, the median and p95 of "done -> visible" in ms plus the paired and unpaired counts.

  rerank      74 -> last host 75 that ended before the 73 -> 73.   latency = 73.end - 75.end
              (74 carries no time; its moment is 73.start, the arrival of the key answer that carried the flag. A 73 needs a 74 before it in file order.
              A superseded run is a 75 that is not the last one before the 73; it is never paired.)
  prediction  host 3 (its START) -> last host 82 that ended before the 83 and after that 3 started -> 83.   latency = 83.end - 82.end
              (74 is not used: a key that carries only the prediction flag has none. The DLL's own event 3 is not used.)

Unpaired: a 73 with no 74 / no 75; an 83 with no host 3 / no 82. The prediction unpaired share is the sanity check of acceptance 1 (must be <= 5% of the 83 events).

usage: poll_latency.py --dll timing-1234.txt [--dll ...] --host host-5678.txt [--slack-us 5000]
       poll_latency.py --self-test
"""
import argparse
import tempfile
from pathlib import Path

EV_KEY, EV_RERANK_SHOWN, EV_KEY_PENDING, EV_RERANK_RUN, EV_PRED_RUN, EV_PRED_SHOWN = 3, 73, 74, 75, 82, 83


def read_events(path):
    """[(event, start, end)] in file order; a line that is not three decimal numbers is skipped (counted in `bad`)."""
    ev, bad = [], 0
    for line in Path(path).read_text().splitlines():
        parts = line.split("\t")
        if len(parts) == 3 and all(p.isdigit() for p in parts):
            ev.append(tuple(int(p) for p in parts))
        else:
            bad += 1
    return ev, bad


def last_ending_in(events, lo, hi):
    """The event with the greatest end in [lo, hi], or None."""
    best = None
    for e in events:
        if lo <= e[2] <= hi and (best is None or e[2] > best[2]):
            best = e
    return best


def pair_rerank(dll, host, slack_us):
    """-> (latencies_us, unpaired). `dll`, `host` are event lists in file order."""
    runs = [e for e in host if e[0] == EV_RERANK_RUN]
    lat, unpaired, seen74 = [], 0, False
    for ev, s, e in dll:
        if ev == EV_KEY_PENDING:
            seen74 = True
        elif ev == EV_RERANK_SHOWN:
            run = last_ending_in(runs, s - slack_us, e) if seen74 else None
            seen74 = False
            if run is None:
                unpaired += 1
            else:
                lat.append(e - run[2])
    return lat, unpaired


def pair_prediction(dll, host):
    """-> (done_to_visible_us, done_to_poll_arrived_us, present_hop_us, unpaired)."""
    keys = sorted(e for e in host if e[0] == EV_KEY)
    runs = [e for e in host if e[0] == EV_PRED_RUN]
    lat, wait, hop, unpaired = [], [], [], 0
    for ev, s, e in dll:
        if ev != EV_PRED_SHOWN:
            continue
        starts = [k[1] for k in keys if k[1] <= e]
        run = last_ending_in(runs, starts[-1], e) if starts else None
        if run is None:
            unpaired += 1
        else:
            lat.append(e - run[2])
            wait.append(s - run[2])
            hop.append(e - s)
    return lat, wait, hop, unpaired


def pct(xs, q):
    """Nearest-rank percentile of a non-empty list."""
    xs = sorted(xs)
    return xs[max(0, -(-len(xs) * q // 100) - 1)]


def line(name, xs, unpaired, total):
    if not xs:
        return f"{name}: paired 0, unpaired {unpaired} of {total}"
    return f"{name}: paired {len(xs)}, unpaired {unpaired} of {total} ({100 * unpaired / total:.1f}%), median {pct(xs, 50) / 1000:.2f} ms, p95 {pct(xs, 95) / 1000:.2f} ms"


def report(dll_files, host_file, slack_us):
    host, bad = read_events(host_file)
    out, bad_all = [], bad
    rr, rr_un, rr_total, pr, pr_un, pr_total, pw, ph = [], 0, 0, [], 0, 0, [], []
    for f in dll_files:
        dll, b = read_events(f)
        bad_all += b
        lat, un = pair_rerank(dll, host, slack_us)
        rr += lat
        rr_un += un
        rr_total += sum(1 for e in dll if e[0] == EV_RERANK_SHOWN)
        lat, wait, hop, un = pair_prediction(dll, host)
        pr += lat
        pw += wait
        ph += hop
        pr_un += un
        pr_total += sum(1 for e in dll if e[0] == EV_PRED_SHOWN)
    out.append(line("rerank 75->73 (done -> visible)", rr, rr_un, rr_total))
    out.append(line("prediction 82->83 (done -> visible)", pr, pr_un, pr_total))
    if pw:
        out.append(f"  prediction split: done -> Poll answer arrived median {pct(pw, 50) / 1000:.2f} ms; present hop median {pct(ph, 50) / 1000:.2f} ms")
    if pr_total and pr_un / pr_total > 0.05:
        out.append("WARNING: more than 5% of the prediction display events are unpaired: fix the pairing before reading the medians")
    if bad_all:
        out.append(f"{bad_all} malformed line(s) skipped")
    return "\n".join(out)


def self_test():
    d = Path(tempfile.mkdtemp())
    made = []

    def w(name, rows):
        p = d / name
        p.write_text("".join(f"{a}\t{b}\t{c}\n" for a, b, c in rows) + "not a line\n")
        made.append(p)
        return p

    # Rerank, times in us: key A is flagged (74), its run (75) ends at 1_500_000 but a second flagged key B supersedes it; B's run ends at 2_400_000 and the 73
    # (start = B's key answer arrived, end = visible) ends at 2_430_000. Only the last 75 is paired: 30_000 us.
    dll = [(3, 1_000, 1_100), (74, 1, 1), (3, 2_000, 2_100), (74, 1, 1), (73, 2_050_000, 2_430_000)]
    host = [(3, 1_000, 1_100), (75, 1_100_000, 1_500_000), (3, 2_000_000, 2_050_000), (75, 2_100_000, 2_400_000)]
    lat, un = pair_rerank(dll, host, 5000)
    assert lat == [30_000] and un == 0, (lat, un)
    # A 73 with no 74 before it, and a 73 whose run is missing, are unpaired.
    assert pair_rerank([(73, 10, 20)], host, 5000) == ([], 1)
    assert pair_rerank([(74, 1, 1), (73, 9_000_000, 9_100_000)], host, 5000) == ([], 1)
    # The run may end just before the key answer reached the DLL (inside the slack) but not long before it.
    assert pair_rerank([(74, 1, 1), (73, 2_410_000, 2_500_000)], host, 5000) == ([], 1)
    assert pair_rerank([(74, 1, 1), (73, 2_402_000, 2_500_000)], host, 5000) == ([100_000], 0)

    # Prediction only (no 74 anywhere): host key starts at 5_000_000, the prediction finishes before the reply is even sent (4 ms in), the Poll brings it at 5_040_000,
    # the row is shown at 5_052_000. A second key at 6_000_000 whose prediction was superseded (82 ends 6_010_000), then the last one ends 6_100_000, shown 6_113_000.
    host = [(3, 5_000_000, 5_020_000), (82, 5_001_000, 5_004_000), (3, 6_000_000, 6_030_000), (82, 6_001_000, 6_010_000), (82, 6_050_000, 6_100_000),
            (3, 7_000_000, 7_010_000)]
    dll = [(83, 5_040_000, 5_052_000), (83, 6_105_000, 6_113_000), (83, 7_100_000, 7_110_000)]
    lat, wait, hop, un = pair_prediction(dll, host)
    assert lat == [48_000, 13_000] and wait == [36_000, 5_000] and hop == [12_000, 8_000] and un == 1, (lat, wait, hop, un)
    # No host key at all before the display: unpaired.
    assert pair_prediction([(83, 10, 20)], host) == ([], [], [], 1)

    # End to end through the files, with the 5% warning.
    out = report([w("timing-1.txt", [(3, 1, 2)] + [(83, 5_040_000, 5_052_000)])], w("host-1.txt", [(3, 5_000_000, 5_020_000), (82, 5_001_000, 5_004_000)]), 5000)
    assert "prediction 82->83 (done -> visible): paired 1, unpaired 0 of 1 (0.0%), median 48.00 ms, p95 48.00 ms" in out, out
    assert "2 malformed line(s) skipped" in out, out
    assert pct([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 50) == 5 and pct([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 95) == 10
    for p in made:
        p.unlink()
    d.rmdir()
    print("self-test ok")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--dll", action="append", default=[], help="a DLL timing-<pid>.txt (repeatable)")
    ap.add_argument("--host", help="the host's host-<pid>.txt")
    ap.add_argument("--slack-us", type=int, default=5000, help="how long before 73.start a rerank run may have ended and still count (default 5000)")
    ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        self_test()
    elif a.dll and a.host:
        print(report(a.dll, a.host, a.slack_us))
    else:
        ap.error("--dll and --host, or --self-test")
