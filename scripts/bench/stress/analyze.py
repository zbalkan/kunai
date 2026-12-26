#!/usr/bin/env python3
"""Tables of the combined benchmark and of the stress test (bench-stress.yml).

Usage: analyze.py RESULTS_DIR [--csv FILE]

Reads every bench-*.jsonl below RESULTS_DIR and prints, per architecture,
workload, configuration, offered rate and build, medians over repetitions
with their range where it exceeds 5%. Definitions, per run:

  gen/s    events the load made per second of load: 4 per exec (clone,
           commit_creds, execve, exit_group), 7 per spawn of `burst` (three
           more commit_creds), 1 per connect, 1 per burst file
  miss%    execs, connects and burst files made by the load and absent from
           the output, over those made. Under R1 every exec and connect of the
           load is a detection, so this is the share of missed detections
  lost%    kunai's own count: lost / (read + lost)
  proc/s   events not lost / (load + drain time): what kunai got through
  drain    time after the load until kunai was idle, s
  cons     consumer CPU until drained / events not lost, µs
  total    the same for all threads
  cons%    consumer CPU while the load ran / load time
  cores    CPU of all threads while the load ran / load time
  p50/p99  start of a probe process to its execve being readable, ms
  rss      peak resident memory once ready, MiB; and at the end of the run
  pipe     peak bytes held by the reader, MiB (builds that have a pipe limit)
  out      output written, MB/s of load + drain time

A run that was still behind 60 s after the load is stopped; `drain` then reads
60 and miss% counts what it had not written. The load starts only once kunai's
main thread is idle, that is, once every probe is attached.

A rate is lossless if miss% <= 0.1 in every repetition, and sustained if
kunai also needed no more than 0.5 s to drain, in the median: a build that
queues can take more than it processes for a short while. Capabilities are
given per machine, as runners of one architecture have different CPUs.
"""

import csv
import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path

ORDER = ["main", "v2", "v3", "elastic", "v4"]
MIXED_CONNECTS = 9
COLS = ["gen/s", "miss%", "lost%", "proc/s", "drain", "cons", "hash", "reader", "total", "cons%",
        "cores", "p50", "p99", "rss", "rss_end", "pipe", "out"]
MAX_DRAIN_S = 0.5


def load(results):
    for f in sorted(Path(results).rglob("bench-*.jsonl")):
        env = f.parent / "env.txt"
        models = [l.split(":", 1)[1].strip() for l in (env.read_text().splitlines() if env.exists() else [])
                  if "Model name:" in l]
        cpu = models[-1].split(" None ")[0] if models else "?"
        for line in f.read_text().splitlines():
            r = json.loads(line[len("BENCH "):])
            r["job"] = f.parent.name
            r["cpu"] = cpu
            yield r


def derive(r):
    secs = max(r["load_ms"], 1) / 1000
    wl, n, ops, burst = r["workload"], r["spawned"], r["ops"], r["burst_files"]
    connects = ops if wl == "connect" else n * MIXED_CONNECTS if wl == "mixed" else 0
    gen = n * (7 if wl.startswith(("burst", "spawn")) else 4) + connects + burst
    seen = min(r["final_load_execve"], n)
    if connects:
        seen += min(r["final_events"].get("connect", 0), connects)
    made = n + connects
    # burst files are printed only without rules
    if burst and r["config"] == "R0":
        seen, made = seen + min(r["burst_hashed"], burst), made + burst
    lost = max(r["kunai_lost"], r["final_lost"])
    total = r["kunai_read"] + r["kunai_lost"]
    kept = max(gen - lost, 1)
    if r["drain_capped"]:
        # killed while still behind: only the output tells what it got through
        kept = max(gen * seen / max(made, 1), 1)
    span = secs + r["drain_ms"] / 1000
    cpu, load_cpu = r["cpu_ns_drained"], r["cpu_ns"]
    per = lambda name: cpu.get(name, 0) / 1e3 / kept
    return {
        "gen/s": gen / secs,
        "miss%": 100 * (made - seen) / max(made, 1),
        "lost%": 100 * lost / max(total, 1),
        "lost": lost,
        "proc/s": kept / span,
        "drain": r["drain_ms"] / 1000,
        "cons": per("kunai-consumer"),
        "hash": per("kunai-hasher"),
        "reader": per("kunai-reader"),
        "total": sum(cpu.values()) / 1e3 / kept,
        "cons%": 100 * load_cpu.get("kunai-consumer", 0) / 1e9 / secs,
        "cores": sum(load_cpu.values()) / 1e9 / secs,
        "p50": r["probe_ms_p50"],
        "p99": r["probe_ms_p99"],
        "rss": r["rss_peak_kb"] / 1024,
        "rss_end": r["rss_end_kb"] / 1024,
        "pipe": r["pipe_peak_bytes"] / 2**20,
        "out": r["final_bytes"] / 1e6 / span,
    }


def num(x):
    return f"{x:,.0f}" if abs(x) >= 1000 else f"{x:.1f}" if abs(x) >= 10 else f"{x:.2f}"


def fmt(xs):
    m, lo, hi = statistics.median(xs), min(xs), max(xs)
    if hi - lo <= 0.05 * abs(m):
        return num(m)
    return f"{num(m)} ({num(lo)}–{num(hi)})"


def lossless(ds):
    return all(d["miss%"] <= 0.1 for d in ds)


def main():
    all_runs = list(load(sys.argv[1]))
    # the harness took a pause of the consumer for the end of the backlog, so
    # neither drain nor CPU time covers the whole load
    early = [r for r in all_runs if not r.get("error") and not r["drain_capped"] and not r["stopped_cleanly"]]
    runs = [r for r in all_runs if not r.get("error") and r not in early]
    cells = defaultdict(list)
    for r in runs:
        r["d"] = derive(r)
        cells[(r["arch"], r["workload"], r["config"], r["rate"], r["build"])].append(r)
    rank = lambda b: ORDER.index(b) if b in ORDER else len(ORDER)
    key = lambda k: (k[0], k[1], k[2], k[3] or 10**9, rank(k[4]))

    group = None
    for k in sorted(cells, key=key):
        if k[:3] != group:
            group = k[:3]
            print(f"\n### {k[0]}, {k[1]}, {k[2]}\n")
            print("| offered/s | build | n | " + " | ".join(COLS) + " |")
            print("|---:|---|---:|" + "---:|" * len(COLS))
        ds = [r["d"] for r in cells[k]]
        mark = " ✓" if lossless(ds) else ""
        print(f"| {k[3] or 'max'} | {k[4]}{mark} | {len(ds)} | "
              + " | ".join(fmt([d[c] for d in ds]) for c in COLS) + " |")

    print("\n### Capability per machine\n\nHighest generated events/s (median) of the ramp's rates\n")
    print("| arch | workload | config | machine | build | lossless | sustained | peak processed/s | limit |")
    print("|---|---|---|---|---|---:|---:|---:|---|")
    ramps = defaultdict(lambda: defaultdict(list))
    for r in runs:
        k = (r["arch"], r["workload"], r["config"], f"{r['cpu']} ({r['job']})", r["build"])
        ramps[k][r["rate"] or 10**9].append(r["d"])
    for k in sorted(ramps, key=lambda k: (k[:4], rank(k[4]))):
        rates = ramps[k]
        if len(rates) < 2:
            continue
        med = lambda ds, c: statistics.median(d[c] for d in ds)
        best = {"lossless": 0.0, "sustained": 0.0}
        broken = {"lossless": False, "sustained": False}
        for rate in sorted(rates):
            ds = rates[rate]
            ok = {"lossless": lossless(ds)}
            ok["sustained"] = ok["lossless"] and med(ds, "drain") <= MAX_DRAIN_S
            for name in best:
                # rates above the first failure do not count
                broken[name] |= not ok[name]
                if not broken[name]:
                    best[name] = max(best[name], med(ds, "gen/s"))
        peak = max(med(ds, "proc/s") for ds in rates.values())
        limit = "kunai" if broken["sustained"] else "load generator"
        print("| " + " | ".join(k) + f" | {num(best['lossless'])} | {num(best['sustained'])} | "
              f"{num(peak)} | {limit} |")

    print("\n### Checks\n")
    print("| arch | workload | config | build | runs | burst hashes | wrong | hash errors | exec hash errors "
          "| probes seen/sent | names wrong/checked | unclean stops | drain capped | max steal % | other errors |")
    print("|---|---|---|---|" + "---:|" * 11)
    checks = defaultdict(list)
    for r in runs:
        checks[(r["arch"], r["workload"], r["config"], r["build"])].append(r)
    for k in sorted(checks, key=lambda k: (k[:3], rank(k[3]))):
        rs = checks[k]
        total = lambda f: sum(r[f] for r in rs)
        print("| " + " | ".join(k) + f" | {len(rs)} | {total('burst_hashed')} | {total('burst_hash_wrong')} | "
              f"{total('burst_hash_errors')} | {total('exec_hash_errors')} | "
              f"{total('probes_seen')}/{total('probes')} | {total('names_wrong')}/{total('names_checked')} | "
              f"{sum(not r['stopped_cleanly'] for r in rs)} | {sum(r['drain_capped'] for r in rs)} | "
              f"{max(r['steal_pct'] for r in rs):.1f} | {total('kunai_errors')} |")
    for title, field in (("Kunai log lines", "kunai_error_examples"), ("Hash errors", "hash_error_examples")):
        seen = sorted({e for r in runs for e in r.get(field, [])})
        if seen:
            print(f"\n{title}:")
            for e in seen[:20]:
                print(f"- {e}")

    print("\n### Memory\n")
    print("| arch | config | build | runs | settle s | startup peak MiB | at load start | locked + pinned MiB |")
    print("|---|---|---|---:|---:|---:|---:|---:|")
    mem = defaultdict(list)
    for r in runs:
        mem[(r["arch"], r["config"], r["build"])].append(r)
    for k in sorted(mem, key=lambda k: (k[:2], rank(k[2]))):
        col = lambda f: fmt([f(r) / 1024 for r in mem[k]])
        print("| " + " | ".join(k) + f" | {len(mem[k])} | {fmt([r['settle_ms'] / 1000 for r in mem[k]])} | {col(lambda r: r['startup_hwm_kb'])} | "
              f"{col(lambda r: r['rss_start_kb'])} | {col(lambda r: r['vm_pin_kb'] + r['vm_lck_kb'])} |")

    long = [r for r in runs if r["load_ms"] >= 60_000]
    if long:
        print("\n### Soak: resident / anonymous MiB, and consumer CPU % since the previous point\n")
        for r in sorted(long, key=lambda r: (r["arch"], r["config"], rank(r["build"]))):
            pts, prev = [], None
            for t, rss, anon, cons, _ in r["series"][::6]:
                share = "" if prev is None else f" {100 * (cons - prev[1]) / max(t - prev[0], 1):.0f}%"
                pts.append(f"{t / 1000:.0f}s {rss / 1024:.0f}/{anon / 1024:.0f}{share}")
                prev = (t, cons)
            print(f"- {r['arch']} {r['config']} {r['build']} ({r['spawned']:,} processes): " + ", ".join(pts))

    failed = [r for r in all_runs if r.get("error")]
    print(f"\n{len(runs)} runs, {len(failed)} failed, {len(early)} left out as stopped before the backlog ended")
    for r in early:
        print(f"- {r['job']} {r['arch']} {r['workload']} {r['config']} {r['rate']} {r['build']} rep {r['rep']}")
    for r in failed:
        print(f"- {r['job']} {r['workload']} {r['config']} {r['rate']} {r['build']} rep {r['rep']}: {r['error']}")

    if "--csv" in sys.argv:
        with open(sys.argv[sys.argv.index("--csv") + 1], "w", newline="") as f:
            out = csv.writer(f)
            head = ["job", "arch", "workload", "config", "rate", "build", "rep", "position"]
            out.writerow(head + COLS + ["lost"])
            for r in runs:
                out.writerow([r[h] for h in head] + [round(r["d"][c], 4) for c in COLS + ["lost"]])


if __name__ == "__main__":
    main()
