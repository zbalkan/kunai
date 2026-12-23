#!/usr/bin/env python3
"""Tables for the async file hashing qualification (bench-hash.yml).

Usage: analyze_hash.py RESULTS_DIR

Reads every bench-*.jsonl below RESULTS_DIR; the directory holding a file
names the CPU allotment (cpus2, cpus3). Per machine, allotment, workload
and build, prints the median over repetitions, and the range, of:
  lost%     final_lost / (final_events_total + final_lost), from the whole
            output once kunai has exited (not the drain window)
  miss%     (reported lost + events neither written nor reported) / events
            the load made (7 per spawn + burst files); catches loss the
            kernel never reported because no later event carried it
  cons      consumer thread CPU per written event, µs
  hash      hash worker threads' CPU per written event, µs
  total     all kunai threads' CPU per written event, µs
  cons%     consumer CPU as a share of the load's duration
  blk%      reader wchan samples in a futex wait (blocked on the consumer)
  p50/p99/max  delay from event time to its line being readable, ms
  rssMB     kunai's peak resident memory (VmHWM), MiB
  pipeMB    peak bytes held by the reader's pipe, MiB (elastic build only)
and, summed over repetitions, the hash checks: burst mmap_exec events,
wrong sha256, hash errors, and execve exe hash errors.
"""

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def runs(results):
    for f in sorted(Path(results).rglob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                r = json.loads(line[len("BENCH "):])
                r["where"] = f"{f.stem[len('bench-'):]}/{f.parent.name}"
                if r.get("config") not in (None, "", "default"):
                    r["build"] = f"{r['build']}+{r['config']}"
                yield r


def derive(r):
    secs = max(r["load_ms"], 1) / 1000
    ev = max(r["final_events_total"] or r["events_total"], 1)
    cpu = r["cpu_ns"]
    w = r.get("reader_wchan", {})
    samples = max(sum(w.values()), 1)
    blocked = sum(v for k, v in w.items() if "futex" in k)
    lost = r.get("final_lost") or r["lost"]
    # events the load made (7 per spawn, one per burst file) that kunai
    # neither wrote nor reported lost; background events make it negative
    expected = r["spawned"] * 7 + r.get("burst_files", 0)
    missing = max(expected - ev - lost, 0)
    return {
        "lost%": 100 * lost / max(ev + lost, 1),
        "miss%": 100 * (lost + missing) / max(expected, 1),
        "cons": cpu.get("kunai-consumer", 0) / 1e3 / ev,
        "hash": cpu.get("kunai-hasher", 0) / 1e3 / ev,
        "total": sum(cpu.values()) / 1e3 / ev,
        "cons%": 100 * cpu.get("kunai-consumer", 0) / 1e9 / secs,
        "blk%": 100 * blocked / samples,
        "p50": r.get("delay_ms_p50", 0.0),
        "p99": r.get("delay_ms_p99", 0.0),
        "max": r.get("delay_ms_max", 0.0),
        "rssMB": r.get("kunai_vm_hwm_kb", 0) / 1024,
        "pipeMB": r.get("pipe_peak_bytes", 0) / 2**20,
    }


def fmt(xs):
    m = statistics.median(xs)
    lo, hi = min(xs), max(xs)
    if hi - lo < 0.05 * max(abs(m), 1e-9) or hi == lo:
        return f"{m:.1f}"
    return f"{m:.1f} ({lo:.1f}–{hi:.1f})"


def main():
    all_runs = list(runs(sys.argv[1]))
    rs = [r for r in all_runs if not r.get("error")]
    cells = defaultdict(list)
    for r in rs:
        cells[(r["where"], r["workload"], r["build"])].append(r)
    cols = ["lost%", "miss%", "cons", "hash", "total", "cons%", "blk%", "p50", "p99", "max",
            "rssMB", "pipeMB"]
    print("### Medians (range) per cell\n")
    print("| machine/cpus | workload | build | n | " + " | ".join(cols)
          + " | burst ev | wrong | err | exec err |")
    print("|" + "---|" * (4 + len(cols) + 4))
    key = lambda k: (k[0], int(k[1].split(":")[1]) if ":" in k[1] else 0, k[2])
    for k in sorted(cells, key=key):
        d = [derive(r) for r in cells[k]]
        c = cells[k]
        print(f"| {k[0]} | {k[1]} | {k[2]} | {len(d)} | "
              + " | ".join(fmt([x[col] for x in d]) for col in cols)
              + f" | {sum(r.get('burst_hashed', 0) for r in c)}"
              + f" | {sum(r.get('burst_hash_wrong', 0) for r in c)}"
              + f" | {sum(r.get('burst_hash_errors', 0) for r in c)}"
              + f" | {sum(r.get('exec_hash_errors', 0) for r in c)} |")
    examples = sorted({e for r in rs for e in r.get("hash_error_examples", [])})
    if examples:
        print("\nHash error examples:")
        for e in examples[:20]:
            print(f"- {e}")
    errors = [r for r in all_runs if r.get("error")]
    if errors:
        print("\nFailed runs:")
        for r in errors:
            print(f"- {r['where']} {r['workload']} {r['build']} rep {r['rep']}: {r['error']}")
    print("\nPer repetition (where, workload, build, rep, pos, lost%, cons, total, max ms):")
    for r in sorted(rs, key=lambda r: (r["where"], r["workload"], r["build"], r["rep"])):
        d = derive(r)
        print(f"  {r['where']} {r['workload']} {r['build']} rep={r['rep']} pos={r['position']} "
              f"lost%={d['lost%']:.1f} cons={d['cons']:.1f} total={d['total']:.1f} max={d['max']:.0f}")


if __name__ == "__main__":
    main()
