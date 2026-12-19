#!/usr/bin/env python3
"""Compares builds under a rule set that prints only detections.

Printed events no longer follow the load there, so the consumer's CPU is
taken per spawned process. Every build is compared with main on the same
machine, scenario and rate; detections must match main's.

usage: report_rules.py RESULTS_DIR [BASE]
"""

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def load(results):
    runs = []
    for f in sorted(Path(results).glob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                runs.append(json.loads(line[len("BENCH "):]))
    return runs


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    base = sys.argv[2] if len(sys.argv) == 3 else "main"
    groups = defaultdict(lambda: defaultdict(list))
    errors = []
    for r in load(sys.argv[1]):
        if r["error"]:
            errors.append(f"{r['arch']} {r['scenario']} {r['rate']} {r['build']} rep {r['rep']}: {r['error']}")
            continue
        key = (r["arch"], r["scenario"], r["rate"], r.get("config", "default"))
        groups[key][r["build"]].append(r)

    lower = total = 0
    print("| machine | scenario | rate | build | runs | consumer µs/spawn median [min, max] | vs main | detections median | lost max | spawned median |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    for key in sorted(groups):
        builds = groups[key]
        med = {}
        for b, rs in builds.items():
            v = [r["cpu_ns"].get("kunai-consumer", 0) / max(r["spawned"], 1) / 1000 for r in rs]
            med[b] = (statistics.median(v), min(v), max(v))
        for b in sorted(builds, key=lambda b: (b != base, b)):
            rs = builds[b]
            m, lo, hi = med[b]
            vs = "–"
            if b != base and base in med:
                vs = f"{100 * (m / med[base][0] - 1):+.1f}%"
                total += 1
                lower += m < med[base][0]
            det = statistics.median(sum(r.get("detections", {}).values()) for r in rs)
            lost = max(r["lost"] for r in rs)
            spawned = statistics.median(r["spawned"] for r in rs)
            arch, scenario, rate, config = key
            print(f"| {arch} | {scenario} | {rate or 'max'} | {b} | {len(rs)} | {m:.1f} [{lo:.1f}, {hi:.1f}] | {vs} | {det:.0f} | {lost} | {spawned:.0f} |")
    print()
    print(f"builds below {base}'s median: {lower} of {total} comparisons")
    if errors:
        print("\nerrors:")
        print("\n".join(errors))


if __name__ == "__main__":
    main()
