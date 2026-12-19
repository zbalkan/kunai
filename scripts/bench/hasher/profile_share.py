#!/usr/bin/env python3
"""Sums the consumer's self time spent hashing and in hash tables.

Reads the self.txt reports that profile_host.sh writes (perf report --stdio,
--no-children, percentages relative to the consumer thread) and prints, per
profile, the hashing share and the table share, with their symbols.

usage: profile_share.py PROFILE_DIR...
"""

import re
import sys
from pathlib import Path

LINE = re.compile(r"^\s+([0-9.]+)%\s+\S+\s+\[\.\]\s+(.*?)\s+-\s+-\s*$")
HASHING = re.compile(r"sip::|SipHasher|hash_one|foldhash|FoldHasher|rustc_hash|FxHasher|ahash|AHasher")
TABLE = re.compile(r"hashbrown|RawTable|hash_map|hash_set|HashMap|HashSet|LruHashMap")


def share(path):
    hashing, table = [], []
    for line in Path(path).read_text(errors="replace").splitlines():
        m = LINE.match(line)
        if not m:
            continue
        pct, sym = float(m.group(1)), m.group(2)
        if HASHING.search(sym):
            hashing.append((pct, sym))
        elif TABLE.search(sym):
            table.append((pct, sym))
    return hashing, table


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    for d in sys.argv[1:]:
        hashing, table = share(Path(d) / "self.txt")
        print(f"## {d}")
        print(f"hashing {sum(p for p, _ in hashing):.2f}% of consumer self time, "
              f"tables {sum(p for p, _ in table):.2f}% (symbols at or above 0.05% only)")
        for p, s in sorted(hashing + table, reverse=True):
            print(f"  {p:5.2f}%  {s[:160]}")
        print()


if __name__ == "__main__":
    main()
