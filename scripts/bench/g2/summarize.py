#!/usr/bin/env python3
"""Summarises replay_g2.sh timings: median scan time per event of each
build, its range, and the g2/base ratio of medians.

usage: summarize.py BENCH_TXT TRACE_JSON...
Denominator: events in the trace file (lines), all scanned by both builds.
"""
import os
import re
import statistics
import sys
from collections import defaultdict

UNITS = {"ns": 1e-9, "µs": 1e-6, "us": 1e-6, "ms": 1e-3, "s": 1.0}


def secs(s):
    m = re.fullmatch(r"([0-9.]+)(ns|µs|us|ms|s)", s)
    return float(m.group(1)) * UNITS[m.group(2)]


t = defaultdict(list)
for line in open(sys.argv[1]):
    trace, rset, build, _rep, d = line.split()
    t[(trace, rset, build)].append(secs(d))
events = {os.path.basename(p)[:-5]: sum(1 for _ in open(p)) for p in sys.argv[2:]}

print("| trace | events | rule set | base µs/event | g2 µs/event | g2/base |")
print("|---|---:|---|---:|---:|---:|")
for trace, rset in sorted({(a, b) for a, b, _ in t}):
    n = events.get(trace)
    if not n:
        continue
    cell = {}
    for b in ("base", "g2"):
        v = [x * 1e6 / n for x in t[(trace, rset, b)]]
        cell[b] = (statistics.median(v), min(v), max(v)) if v else None
    if not all(cell.values()):
        continue
    fmt = lambda c: f"{c[0]:.2f} ({c[1]:.2f}–{c[2]:.2f})"
    print(f"| {trace} | {n} | {rset} | {fmt(cell['base'])} | {fmt(cell['g2'])} | "
          f"{cell['g2'][0] / cell['base'][0]:.3f} |")
