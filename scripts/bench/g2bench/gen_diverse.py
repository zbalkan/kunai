#!/usr/bin/env python3
"""Writes execve inputs with diverse paths, for g2bench.

Usage: gen_diverse.py N OUT

The recorded trace repeats 35 distinct (ancestors, exe) pairs, which keeps
regex caches warm. This draws N events whose 8 ancestors and exe path are
picked, with a fixed seed, from the executables of this machine's /usr/bin,
/usr/sbin and /usr/lib, so that most strings differ between events.
"""

import json
import os
import random
import sys


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    n, out = int(sys.argv[1]), sys.argv[2]
    paths = []
    for root in ("/usr/bin", "/usr/sbin", "/usr/lib"):
        for d, _, files in os.walk(root):
            paths += [os.path.join(d, f) for f in files]
            if len(paths) > 200000:
                break
    paths.sort()
    rng = random.Random(274)
    with open(out, "w") as f:
        for _ in range(n):
            f.write(json.dumps({"a": rng.sample(paths, 8), "x": rng.choice(paths)}) + "\n")
    print(f"{n} events from {len(paths)} paths")
    return 0


if __name__ == "__main__":
    sys.exit(main())
