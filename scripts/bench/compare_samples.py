#!/usr/bin/env python3
"""Compares the alternating base and fix runs saved by ab.sh as JSON samples.

Each run file <label>.json holds "ns_per_event", one value per sample. For
every pair, the change in mean time per event comes with a bootstrap 95%
confidence interval and a Mann-Whitney U p-value. A scenario counts as
improved or regressed only when every pair agrees and is significant, and
runs that stray from their side or drift within themselves are flagged.
"""

import argparse
import csv
import json
import math
import random
import sys
from pathlib import Path
from statistics import fmean, median

BOOTSTRAP_RESAMPLES = 5_000
SIGNIFICANCE = 0.05


def load(out_dir: Path, label: str) -> list[float]:
    return json.loads((out_dir / f"{label}.json").read_text())["ns_per_event"]


def mann_whitney_p(a: list[float], b: list[float]) -> float:
    """Two-sided p-value of the U test, normal approximation with ties."""
    ranked = sorted([(v, 0) for v in a] + [(v, 1) for v in b])
    ranks = [0.0] * len(ranked)
    tie_term = 0.0
    i = 0
    while i < len(ranked):
        j = i
        while j + 1 < len(ranked) and ranked[j + 1][0] == ranked[i][0]:
            j += 1
        for k in range(i, j + 1):
            ranks[k] = (i + j) / 2 + 1
        t = j - i + 1
        tie_term += t**3 - t
        i = j + 1
    n1, n2 = len(a), len(b)
    n = n1 + n2
    r1 = sum(r for r, (_, side) in zip(ranks, ranked) if side == 0)
    u1 = r1 - n1 * (n1 + 1) / 2
    sigma = math.sqrt(n1 * n2 / 12 * ((n + 1) - tie_term / (n * (n - 1))))
    if sigma == 0:
        return 1.0
    z = (u1 - n1 * n2 / 2) / sigma
    return math.erfc(abs(z) / math.sqrt(2))


def change(base: list[float], fix: list[float], rng: random.Random) -> dict:
    """Relative change in mean, with a percentile bootstrap 95% CI."""
    point = fmean(fix) / fmean(base) - 1
    boot = sorted(
        fmean(rng.choices(fix, k=len(fix))) / fmean(rng.choices(base, k=len(base))) - 1
        for _ in range(BOOTSTRAP_RESAMPLES)
    )
    low = boot[int(0.025 * BOOTSTRAP_RESAMPLES)]
    high = boot[int(0.975 * BOOTSTRAP_RESAMPLES) - 1]
    p = mann_whitney_p(base, fix)
    return {"mid": point, "low": low, "high": high, "p": p,
            "base": fmean(base), "fix": fmean(fix)}


def verdict(per_pair: list[dict]) -> str:
    if all(c["p"] < SIGNIFICANCE and c["high"] < 0 for c in per_pair):
        return "improved in every pair"
    if all(c["p"] < SIGNIFICANCE and c["low"] > 0 for c in per_pair):
        return "regressed in every pair"
    return "inconclusive"


def flag_runs(out_dir: Path, pairs: list[int], limit: float) -> list[tuple]:
    flagged = []
    for side in ("base", "fix"):
        stats = {}
        for p in pairs:
            samples = load(out_dir, f"{side}-{p}")
            half = len(samples) // 2
            stats[p] = (median(samples), median(samples[half:]) / median(samples[:half]) - 1)
        side_median = median(m for m, _ in stats.values())
        for p, (m, drift) in stats.items():
            deviation = m / side_median - 1
            if abs(deviation) > limit or abs(drift) > limit:
                flagged.append((p, side, deviation, drift))
    return flagged


def report(out_dir: Path, limit: float, rng: random.Random) -> None:
    with open(out_dir / "runs.tsv", newline="") as f:
        runs = list(csv.DictReader(f, delimiter="\t"))
    pairs = sorted({int(r["pair"]) for r in runs})
    steal = {r["label"]: float(r["steal_pct"]) for r in runs}
    first = {int(r["pair"]): r["side"] for r in runs if int(r["order"]) % 2 == 1}
    scenario = json.loads((out_dir / "base-1.json").read_text())["scenario"]

    results = {p: change(load(out_dir, f"base-{p}"), load(out_dir, f"fix-{p}"), rng)
               for p in pairs}
    flagged = flag_runs(out_dir, pairs, limit)
    mids = [results[p]["mid"] for p in pairs]

    print(f"#### Scenario: {scenario}\n")
    print("| Median change | Change per pair | Disturbed pairs | Verdict |")
    print("|---|---|---|---|")
    disturbed = ", ".join(sorted({str(p) for p, *_ in flagged})) or "none"
    listed = ", ".join(f"{m:+.1%}" for m in mids)
    print(f"| {median(mids):+.1%} | {listed} | {disturbed} "
          f"| {verdict(list(results.values()))} |\n")

    print("| Pair | First | Steal base / fix | Base | Fix | Change (95% CI) | p |")
    print("|---|---|---|---|---|---|---|")
    for p in pairs:
        c = results[p]
        print(f"| {p} | {first[p]} | {steal[f'base-{p}']:.2f}% / {steal[f'fix-{p}']:.2f}% "
              f"| {c['base']:,.0f} ns | {c['fix']:,.0f} ns "
              f"| {c['mid']:+.2%} [{c['low']:+.2%}, {c['high']:+.2%}] | {c['p']:.2g} |")

    if flagged:
        print(f"\nRuns straying more than {limit:.0%} from the other runs of their side, "
              "or drifting more than that within themselves:\n")
        print("| Run | Deviation from side median | Drift within run |")
        print("|---|---|---|")
        for p, side, deviation, drift in flagged:
            print(f"| {side}-{p} | {deviation:+.1%} | {drift:+.1%} |")
    print()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out_dirs", type=Path, nargs="+", help="OUT_DIR given to ab.sh")
    parser.add_argument("--limit", type=float, default=5.0,
                        help="percent beyond which a run counts as disturbed (default 5)")
    args = parser.parse_args()
    # fixed seed, so that a report can be reproduced from the same files
    rng = random.Random(0)
    for out_dir in args.out_dirs:
        report(out_dir, args.limit / 100, rng)
    return 0


if __name__ == "__main__":
    sys.exit(main())
