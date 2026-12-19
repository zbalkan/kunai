#!/usr/bin/env python3
"""Summarizes the scan times of replay_attr.sh as Markdown.

Usage: summarize_replay.py OUT_DIR EVENTS

OUT_DIR  output directory of replay_attr.sh
EVENTS   events in the replayed trace, the denominator of µs per event

Scan time is what `kunai replay --bench` reports: the time inside the scan
calls (rules and IoCs) of the main thread, wall-clock, so it excludes JSON
parsing of the trace. µs per event = scan time / events in the trace.
"""

import re
import statistics
import sys
from collections import defaultdict
from pathlib import Path

UNITS = {"s": 1e9, "ms": 1e6, "µs": 1e3, "us": 1e3, "ns": 1.0}


def ns(d: str) -> float:
    m = re.fullmatch(r"([0-9.]+)\s*(s|ms|µs|us|ns)", d.strip())
    if not m:
        raise ValueError(d)
    return float(m[1]) * UNITS[m[2]]


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    out, events = Path(sys.argv[1]), int(sys.argv[2])
    runs: dict[tuple[str, str], list[float]] = defaultdict(list)
    for line in (out / "bench.txt").read_text().splitlines():
        s, build, _rep, dur = line.split(" ", 3)
        runs[(s, build)].append(ns(dur))
    sets = sorted({s for s, _ in runs})
    print("| Set | Build | Runs | Median ms | Min–max ms | µs per event (median) | vs R0 |")
    print("|---|---|---:|---:|---:|---:|---:|")
    for build in ("plain", "fp"):
        base = statistics.median(runs.get(("R0", build), [0]))
        for s in sets:
            v = runs.get((s, build))
            if not v:
                continue
            med = statistics.median(v)
            print(
                f"| {s} | {build} | {len(v)} | {med / 1e6:.2f} | {min(v) / 1e6:.2f}–{max(v) / 1e6:.2f} "
                f"| {med / 1e3 / events:.2f} | +{(med - base) / 1e3 / events:.2f} µs |"
            )
    print()
    for s in sets:
        p, f = runs.get((s, "plain")), runs.get((s, "fp"))
        if p and f and s != "R0":
            print(f"- {s}: frame-pointer build / plain build = {statistics.median(f) / statistics.median(p):.2f}")
    for s in sets:
        txt = out / f"stats-{s}.txt"
        if txt.exists():
            m = re.search(r"scan duration: (\S+)", txt.read_text())
            if m:
                print(f"- {s}: counter build, one run: {ns(m[1]) / 1e3 / events:.2f} µs per event")
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
