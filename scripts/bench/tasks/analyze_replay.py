#!/usr/bin/env python3
"""Analyzes the replays of replay_rules.sh as Markdown: matches per rule,
the overlap between DIGISQUAD (R1) and community-rules (R2) detections on the
same events, and the rule engine's speed per rule set.

Usage: analyze_replay.py OUT_DIR RULES_DIR TRACE_JSON
"""

import json
import re
import statistics
import sys
from collections import Counter
from pathlib import Path

NAME = re.compile(r"^name:\s*(\S+)", re.M)
DURATION = re.compile(r"scan duration:\s*([\d.]+)\s*(ns|µs|us|ms|s)\b")
UNIT_MS = {"ns": 1e-6, "µs": 1e-3, "us": 1e-3, "ms": 1.0, "s": 1e3}
TOP_PAIRS = 15


def rule_names(rules: Path) -> tuple[set[str], set[str]]:
    r1 = {n for f in (rules / "digisquad" / "rules_v0.1").glob("*.yaml") for n in NAME.findall(f.read_text())}
    r2 = {n for f in (rules / "community").glob("*.kun") for n in NAME.findall(f.read_text())}
    return r1, r2


def detections(path: Path) -> dict[str, set[str]]:
    """Rules matched per event uuid."""
    out: dict[str, set[str]] = {}
    for line in path.read_text().splitlines():
        try:
            v = json.loads(line)
        except ValueError:
            continue
        rules = v.get("detection", {}).get("rules") or []
        if rules:
            out[v["info"]["event"]["uuid"]] = set(rules)
    return out


def bench_ms(out: Path) -> dict[str, list[float]]:
    times: dict[str, list[float]] = {}
    path = out / "bench.txt"
    for line in path.read_text().splitlines() if path.exists() else []:
        label, _, rest = line.partition(" ")
        m = DURATION.search(rest)
        if m:
            times.setdefault(label, []).append(float(m.group(1)) * UNIT_MS[m.group(2)])
    return times


def main() -> int:
    if len(sys.argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    out, rules, trace = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    r1_names, r2_names = rule_names(rules)
    events = sum(1 for _ in trace.open(encoding="utf-8", errors="replace"))
    runs = {label: detections(out / f"{label}.jsonl") for label in ("R1", "R2", "R3")}

    print("### Replay of the reference trace")
    print()
    print(f"{events} events replayed.")
    print()
    print("| Set | Events with a detection | Distinct rules matched |")
    print("|---|---|---|")
    for label, d in runs.items():
        rules_hit = {r for rs in d.values() for r in rs}
        print(f"| {label} | {len(d)} | {len(rules_hit)} |")

    # overlap, from R3 where both sets ran on the same events
    only1 = only2 = both = 0
    pairs: Counter[tuple[str, str]] = Counter()
    for rs in runs["R3"].values():
        a, b = rs & r1_names, rs & r2_names
        if a and b:
            both += 1
            pairs.update((x, y) for x in sorted(a) for y in sorted(b))
        elif a:
            only1 += 1
        elif b:
            only2 += 1
    print()
    print("#### Overlap in R3")
    print()
    print(f"Events flagged by DIGISQUAD rules only: {only1}; by community rules only: {only2}; by both: {both}.")
    union = set(runs["R1"]) | set(runs["R2"])
    if union != set(runs["R3"]):
        print(f"R3 flags {len(set(runs['R3']))} events where R1 and R2 together flag {len(union)}.")
    if pairs:
        print()
        print("| DIGISQUAD rule | community rule | Shared events |")
        print("|---|---|---|")
        for (x, y), n in pairs.most_common(TOP_PAIRS):
            print(f"| {x} | {y} | {n} |")

    print()
    print("#### Matches per rule")
    print()
    print("| Set | Rule | Events |")
    print("|---|---|---|")
    for label in ("R1", "R2"):
        counts = Counter(r for rs in runs[label].values() for r in rs)
        for name, n in counts.most_common():
            print(f"| {label} | {name} | {n} |")

    times = bench_ms(out)
    print()
    print("#### Rule engine speed (`kunai replay --bench`)")
    print()
    print("| Set | Scan time, median of runs (ms) | Runs | µs per event |")
    print("|---|---|---|---|")
    for label, ms in sorted(times.items()):
        med = statistics.median(ms)
        print(f"| {label} | {med:.2f} | {len(ms)} | {med * 1e3 / events:.2f} |")
    return 0


if __name__ == "__main__":
    sys.exit(main())
