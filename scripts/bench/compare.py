#!/usr/bin/env python3
"""Compares the alternating base and fix runs saved by ab.sh.

For every pair, criterion compares the saved fix baseline with the saved
base baseline of the same pair without sampling again, so each pair gets
criterion's own change estimate and p-value. A benchmark counts as improved
or regressed only when every pair agrees and is significant.

Each run is also checked against the other runs of its side, and its
samples against each other, so that a run disturbed by another task on the
host shows up instead of silently shifting one pair.
"""

import argparse
import csv
import json
import re
import subprocess
import sys
from pathlib import Path
from statistics import median

# "decode/exit/contiguous  time:   [...]" or a name alone on its line
NAME_RE = re.compile(r"^(\S+/\S+)(?:\s+time:|\s*$)")
# "time:   [−72.290% −71.055% −69.804%] (p = 0.00 < 0.05)" after "change:"
CHANGE_RE = re.compile(
    r"time:\s+\[(\S+)%\s+(\S+)%\s+(\S+)%\]\s+\(p = ([0-9.]+) ([<>]) ([0-9.]+)\)"
)


def parse_float(text: str) -> float:
    # criterion prints a Unicode minus sign
    return float(text.replace("\u2212", "-"))


def compare_pair(exe: Path, out_dir: Path, pair: int) -> dict[str, dict]:
    """Runs criterion's comparison of fix-<pair> against base-<pair>."""
    result = subprocess.run(
        [str(exe), "--bench", "--load-baseline", f"fix-{pair}",
         "--baseline", f"base-{pair}", "--noplot"],
        env={"CRITERION_HOME": str(out_dir / "criterion"), "PATH": "/usr/bin:/bin"},
        capture_output=True, text=True, check=True,
    )
    (out_dir / f"compare-{pair}.txt").write_text(result.stdout)

    changes: dict[str, dict] = {}
    name, in_change = None, False
    for line in result.stdout.splitlines():
        if m := NAME_RE.match(line):
            name, in_change = m.group(1), False
        elif line.strip() == "change:":
            in_change = True
        elif in_change and name and (m := CHANGE_RE.search(line)):
            low, mid, high = (parse_float(m.group(i)) for i in (1, 2, 3))
            changes[name] = {"low": low, "mid": mid, "high": high,
                             "p": float(m.group(4)),
                             "significant": m.group(5) == "<"}
            in_change = False
    return changes


def run_stats(criterion_dir: Path, name: str, label: str) -> tuple[float, float]:
    """Median time per iteration of one run, and its drift from the first
    half of its samples to the second half."""
    sample = json.loads((criterion_dir / name / label / "sample.json").read_text())
    per_iter = [t / i for t, i in zip(sample["times"], sample["iters"])]
    half = len(per_iter) // 2
    drift = median(per_iter[half:]) / median(per_iter[:half]) - 1
    return median(per_iter), drift


def flag_runs(criterion_dir: Path, names: list[str], pairs: list[int],
              limit: float) -> list[tuple[int, str, str, float, float]]:
    """Runs whose median strays from the median of the same side's runs, or
    whose samples drift within the run, by more than `limit`."""
    flagged = []
    for name in names:
        for side in ("base", "fix"):
            stats = {p: run_stats(criterion_dir, name, f"{side}-{p}") for p in pairs}
            side_median = median(m for m, _ in stats.values())
            for p, (m, drift) in stats.items():
                deviation = m / side_median - 1
                if abs(deviation) > limit or abs(drift) > limit:
                    flagged.append((p, side, name, deviation, drift))
    return flagged


def verdict(per_pair: list[dict]) -> str:
    if all(c["significant"] and c["high"] < 0 for c in per_pair):
        return "improved in every pair"
    if all(c["significant"] and c["low"] > 0 for c in per_pair):
        return "regressed in every pair"
    return "inconclusive"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out_dir", type=Path, help="OUT_DIR given to ab.sh")
    parser.add_argument("exe", type=Path,
                        help="either benchmark executable, used only to load baselines")
    parser.add_argument("--limit", type=float, default=5.0,
                        help="percent beyond which a run counts as disturbed (default 5)")
    args = parser.parse_args()
    limit = args.limit / 100

    with open(args.out_dir / "runs.tsv", newline="") as f:
        runs = list(csv.DictReader(f, delimiter="\t"))
    pairs = sorted({int(r["pair"]) for r in runs})
    steal = {r["label"]: float(r["steal_pct"]) for r in runs}
    first = {int(r["pair"]): r["side"] for r in runs if int(r["order"]) % 2 == 1}

    results = {p: compare_pair(args.exe, args.out_dir, p) for p in pairs}
    names = sorted({n for changes in results.values() for n in changes})
    flagged = flag_runs(args.out_dir / "criterion", names, pairs, limit)
    flagged_pairs = {(name, p) for p, _, name, _, _ in flagged}

    print("### Summary\n")
    print("| Benchmark | Median change | Change per pair | Disturbed pairs | Verdict |")
    print("|---|---|---|---|---|")
    for n in names:
        per_pair = [results[p][n] for p in pairs if n in results[p]]
        mids = [c["mid"] for c in per_pair]
        listed = ", ".join(f"{m:+.1f}%" for m in mids)
        disturbed = ", ".join(str(p) for p in pairs if (n, p) in flagged_pairs) or "none"
        print(f"| {n} | {median(mids):+.1f}% | {listed} | {disturbed} | {verdict(per_pair)} |")

    print("\n### Run consistency\n")
    if flagged:
        print(f"Runs straying more than {args.limit:g}% from the other runs of their side, "
              "or drifting more than that within themselves:\n")
        print("| Run | Benchmark | Deviation from side median | Drift within run |")
        print("|---|---|---|---|")
        for p, side, name, deviation, drift in flagged:
            print(f"| {side}-{p} | {name} | {deviation:+.1%} | {drift:+.1%} |")
    else:
        print(f"No run strayed more than {args.limit:g}% from the other runs of its side "
              "or drifted more than that within itself.")

    print("\n### Pairs\n")
    print("| Pair | First | Steal base / fix | Benchmark | Change (95% CI) | p |")
    print("|---|---|---|---|---|---|")
    for p in pairs:
        for n in names:
            c = results[p].get(n)
            if c is None:
                continue
            print(f"| {p} | {first[p]} | {steal[f'base-{p}']:.2f}% / {steal[f'fix-{p}']:.2f}% "
                  f"| {n} | {c['mid']:+.2f}% [{c['low']:+.2f}%, {c['high']:+.2f}%] "
                  f"| {c['p']:.2f} |")

    worst = max(steal.values(), default=0.0)
    if worst > 1.0:
        print(f"\nSteal time reached {worst:.2f}% in at least one run, "
              "so another tenant shared the measured CPU; treat those pairs with care.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
