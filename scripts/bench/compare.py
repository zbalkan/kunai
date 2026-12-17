#!/usr/bin/env python3
"""Compares the alternating base and fix runs saved by ab.sh.

For every pair, criterion compares the saved fix baseline with the saved
base baseline of the same pair without sampling again, so each pair gets
criterion's own change estimate and p-value. A benchmark counts as improved
or regressed only when every pair agrees and is significant.
"""

import argparse
import csv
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
    args = parser.parse_args()

    with open(args.out_dir / "runs.tsv", newline="") as f:
        runs = list(csv.DictReader(f, delimiter="\t"))
    pairs = sorted({int(r["pair"]) for r in runs})
    steal = {r["label"]: float(r["steal_pct"]) for r in runs}
    first = {int(r["pair"]): r["side"] for r in runs if int(r["order"]) % 2 == 1}

    results = {p: compare_pair(args.exe, args.out_dir, p) for p in pairs}
    names = sorted({n for changes in results.values() for n in changes})

    print("### Summary\n")
    print("| Benchmark | Median change | Change per pair | Verdict |")
    print("|---|---|---|---|")
    for n in names:
        per_pair = [results[p][n] for p in pairs if n in results[p]]
        mids = [c["mid"] for c in per_pair]
        listed = ", ".join(f"{m:+.1f}%" for m in mids)
        print(f"| {n} | {median(mids):+.1f}% | {listed} | {verdict(per_pair)} |")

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
