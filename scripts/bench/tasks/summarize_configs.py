#!/usr/bin/env python3
"""Summarizes the BENCH lines of the T5 rule configuration run as Markdown.

Usage: summarize_configs.py RESULTS_DIR

A run passes when kunai started with its configuration and was seen to be
ready, which under R1 to R3 relies on the canary rule. Detections are listed
for information: the load is plain execs, so few rules are expected to match.
"""

import json
import sys
from pathlib import Path

TOP_RULES = 5


def load(results: Path) -> list[dict]:
    runs = []
    for f in sorted(results.glob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                runs.append(json.loads(line[len("BENCH "):]))
    return runs


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    runs = load(Path(sys.argv[1]))
    if not runs:
        print("no BENCH lines found")
        return 1
    print("| config | workload | spawned | events printed | detections | consumer µs per process | lost | check |")
    print("|---|---|---|---|---|---|---|---|")
    failed = 0
    for r in runs:
        det = sum(r.get("detections", {}).values())
        consumer = r["cpu_ns"].get("kunai-consumer", 0)
        per_proc = consumer / r["spawned"] / 1e3 if r["spawned"] else 0
        check = "error: " + r["error"].splitlines()[0] if r.get("error") else "ok"
        failed += check != "ok"
        print(
            f"| {r['config']} | {r['workload']} | {r['spawned']} | {r['events_total']} "
            f"| {det} | {per_proc:.1f} | {r['lost']} | {check} |"
        )
    print()
    for r in runs:
        top = sorted(r.get("detections", {}).items(), key=lambda kv: -kv[1])[:TOP_RULES]
        if top:
            listed = ", ".join(f"`{name}` {n}" for name, n in top)
            print(f"- {r['config']}: {listed}")
    print(f"\n{len(runs) - failed} of {len(runs)} runs passed their check.")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
