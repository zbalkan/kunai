#!/usr/bin/env python3
"""Summarises the criterion output of kunai/benches/hashers.rs as Markdown.

For every workload, each hasher's mean time per operation with its 95%
bootstrap confidence interval, and its speedup over SipHash. A speedup is
called distinct only when the two confidence intervals do not overlap.

usage: report.py CRITERION_DIR [OUT.md]
"""

import json
import sys
from pathlib import Path

BASELINE = "siphash"
ORDER = [BASELINE, "foldhash", "fxhash", "ahash"]


def load(criterion_dir):
    """Returns {workload: {hasher: (mean, lo, hi, elements)}} in ns per op."""
    results = {}
    for est in sorted(Path(criterion_dir).glob("**/new/estimates.json")):
        bench = json.loads((est.parent / "benchmark.json").read_text())
        group, hasher = bench["group_id"], bench["function_id"]
        elements = (bench.get("throughput") or {}).get("Elements", 1)
        mean = json.loads(est.read_text())["mean"]
        ci = mean["confidence_interval"]
        per_op = [v / elements for v in (mean["point_estimate"], ci["lower_bound"], ci["upper_bound"])]
        results.setdefault(group, {})[hasher] = tuple(per_op)
    return results


def table(results):
    hashers = [h for h in ORDER if any(h in r for r in results.values())]
    lines = [
        "| workload | " + " | ".join(f"{h} ns/op" for h in hashers) + " | "
        + " | ".join(f"{h} vs {BASELINE}" for h in hashers if h != BASELINE) + " |",
        "|---" * (2 * len(hashers)) + "|",
    ]
    for group in sorted(results):
        r = results[group]
        cells = []
        for h in hashers:
            if h in r:
                m, lo, hi = r[h]
                cells.append(f"{m:.2f} [{lo:.2f}, {hi:.2f}]")
            else:
                cells.append("–")
        base = r.get(BASELINE)
        for h in hashers:
            if h == BASELINE:
                continue
            if base is None or h not in r:
                cells.append("–")
                continue
            m, lo, hi = r[h]
            distinct = hi < base[1] or lo > base[2]
            cells.append(f"{base[0] / m:.2f}x" + ("" if distinct else " (overlap)"))
        lines.append(f"| {group} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    results = load(sys.argv[1])
    if not results:
        sys.exit(f"no criterion estimates under {sys.argv[1]}")
    out = (
        "Mean time per operation, 95% CI in brackets; speedup is SipHash mean "
        "over the hasher's mean, (overlap) when the CIs overlap.\n\n" + table(results) + "\n"
    )
    if len(sys.argv) == 3:
        Path(sys.argv[2]).write_text(out)
    print(out)


if __name__ == "__main__":
    main()
