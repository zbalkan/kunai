#!/usr/bin/env python3
"""Turns `strace -c` summaries into syscalls per event, baseline against fix.

Expects <dir>/syscalls-<scenario>-<side>-<events>.txt for side base and fix,
once with 0 events and once with EVENTS events, so that the start-up of the
benchmark process cancels out.
"""

import argparse
import sys
from pathlib import Path


def calls(path: Path) -> dict[str, int]:
    """Calls per syscall from a `strace -c` table; the errors column may be
    empty, so the count is the fourth field and the name the last one."""
    counts = {}
    for line in path.read_text().splitlines():
        fields = line.split()
        if len(fields) >= 5 and fields[-1] != "total" and fields[3].isdigit():
            counts[fields[-1]] = int(fields[3])
    return counts


def per_event(d: Path, scenario: str, side: str, events: int) -> dict[str, float]:
    full = calls(d / f"syscalls-{scenario}-{side}-{events}.txt")
    idle = calls(d / f"syscalls-{scenario}-{side}-0.txt")
    return {name: (n - idle.get(name, 0)) / events for name, n in full.items()}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dir", type=Path)
    parser.add_argument("events", type=int)
    parser.add_argument("scenarios", nargs="+")
    args = parser.parse_args()

    print("#### Syscalls per event\n")
    print("| Scenario | Syscall | Base | Fix |")
    print("|---|---|---|---|")
    for scenario in args.scenarios:
        base = per_event(args.dir, scenario, "base", args.events)
        fix = per_event(args.dir, scenario, "fix", args.events)
        for name in sorted(set(base) | set(fix)):
            b, f = base.get(name, 0.0), fix.get(name, 0.0)
            # start-up noise rounds to zero over thousands of events
            if round(b, 2) or round(f, 2):
                print(f"| {scenario} | {name} | {b:.2f} | {f:.2f} |")
        print(f"| {scenario} | **total** | **{sum(base.values()):.2f}** "
              f"| **{sum(fix.values()):.2f}** |")
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
