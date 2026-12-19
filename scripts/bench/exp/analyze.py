#!/usr/bin/env python3
"""Tables for experiments 1b (cold-file burst) and 2 (saturation ramp).

Usage: analyze.py RESULTS_DIR

Reads the BENCH lines of every bench-*.jsonl file and prints, per machine,
workload, rate and build, the median over repetitions of:
  offered   spawns or ops the load completed per second
  events/s  events kunai wrote per second of load
  lost      kernel loss events counted by kunai, and their share of
            written + lost events
  rdr, cons thread CPU time per written event, in µs (denominator: written
            events, not generated ones)
  rdr%, cons% thread CPU time as a share of the load's duration
  rdr-blk   share of reader wchan samples in a futex wait, i.e. blocked on
            the full channel to the consumer
  burst     files mapped by the burst and how long mapping took, in ms
  mmap      mmap_exec events written
Every repetition is listed as well, with its position and the build before
it, so that loss can be tied to a build, a position or a neighbour.
"""

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def runs(results):
    for f in sorted(Path(results).glob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                r = json.loads(line[len("BENCH "):])
                r["where"] = f.stem[len("bench-"):]
                yield r


def derive(r):
    secs = max(r["load_ms"], 1) / 1000
    ev = max(r["events_total"], 1)
    cpu = r["cpu_ns"]
    w = r.get("reader_wchan", {})
    samples = max(sum(w.values()), 1)
    blocked = sum(v for k, v in w.items() if "futex" in k)
    return {
        "offered": (r["ops"] or r["spawned"]) / secs,
        "eps": r["events_total"] / secs,
        "lost": r["lost"],
        "lost_pct": 100 * r["lost"] / max(r["events_total"] + r["lost"], 1),
        "rdr": cpu.get("kunai-reader", 0) / 1e3 / ev,
        "cons": cpu.get("kunai-consumer", 0) / 1e3 / ev,
        "rdr_pct": 100 * cpu.get("kunai-reader", 0) / 1e9 / secs,
        "cons_pct": 100 * cpu.get("kunai-consumer", 0) / 1e9 / secs,
        "rdr_blk": 100 * blocked / samples,
        "burst": r.get("burst_files", 0),
        "burst_ms": r.get("burst_ms", 0.0),
        "mmap": r["events"].get("mmap_exec", 0),
        "delay_max": r.get("delay_ms_max", 0.0),
    }


def med(xs):
    return statistics.median(xs) if xs else 0


def main():
    rs = [r for r in runs(sys.argv[1]) if not r.get("error")]
    errors = [r for r in runs(sys.argv[1]) if r.get("error")]
    cells = defaultdict(list)
    for r in rs:
        cells[(r["where"], r["kernel"], r["workload"], r["rate"], r["build"])].append(r)

    print("### Medians per cell\n")
    cols = ["offered", "eps", "lost", "lost_pct", "rdr", "cons", "rdr_pct",
            "cons_pct", "rdr_blk", "burst", "burst_ms", "mmap", "delay_max"]
    print("| machine | workload | rate | build | n | " + " | ".join(cols) + " |")
    print("|" + "---|" * (5 + len(cols)))
    for k in sorted(cells, key=lambda k: (k[0], k[2], k[3] or 10**9, k[4])):
        d = [derive(r) for r in cells[k]]
        vals = [med([x[c] for x in d]) for c in cols]
        print(f"| {k[0]} | {k[2]} | {k[3]} | {k[4]} | {len(d)} | "
              + " | ".join(f"{v:.1f}" if isinstance(v, float) else str(v) for v in vals)
              + " |")

    print("\n### Every repetition\n")
    print("| machine | workload | rate | rep | pos | build | after | lost | eps | cons µs | rdr-blk % | mmap | burst ms |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for r in sorted(rs, key=lambda r: (r["where"], r["workload"], r["rate"] or 10**9, r["rep"], r["position"])):
        d = derive(r)
        print(f"| {r['where']} | {r['workload']} | {r['rate']} | {r['rep']} | {r['position']} | "
              f"{r['build']} | {r.get('after')} | {r['lost']} | {d['eps']:.0f} | {d['cons']:.1f} | "
              f"{d['rdr_blk']:.0f} | {d['mmap']} | {d['burst_ms']:.0f} |")
    if errors:
        print(f"\n{len(errors)} runs failed:")
        for r in errors:
            print(f"- {r['where']} {r['workload']} {r['rate']} {r['build']} rep {r['rep']}: {r['error']}")


if __name__ == "__main__":
    main()
