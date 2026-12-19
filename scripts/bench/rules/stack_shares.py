#!/usr/bin/env python3
"""Splits perf samples by where the rule engine spends them (E2).

Usage: stack_shares.py PERF_SCRIPT_TXT [COMM]

PERF_SCRIPT_TXT  output of `perf script -F comm,ip,sym` on a recording made
                 with --call-graph fp
COMM             keep only samples of this thread name (kunai-consumer for
                 a live run); all samples otherwise

A sample is in the engine when a frame of gene's Engine::scan is on its
stack. Samples in the engine are classified by their innermost frame; when
it belongs to no known library the first known frame towards the root
decides, so that a regex helper inlined into an unnamed frame still counts
as regex. Frame pointers break in code built without them (musl's libc and
the prebuilt Rust standard library), which can drop the frame just above
such a leaf: classification uses the leaf itself, so it is unaffected, but
"in the engine" can be undercounted.
"""

import re
import sys
from collections import Counter

CATEGORIES = [
    ("regex", re.compile(r"regex|aho_corasick|memchr")),
    ("allocation", re.compile(r"malloc|free|realloc|calloc|alloc::|__rust_alloc|__rust_dealloc|mmap|brk")),
    ("field lookup", re.compile(r"get_from_iter|get_from_path|FieldGetter|FieldValue|FieldNameIterator|XPath")),
    ("memory copy/compare", re.compile(r"\bmem(cpy|move|cmp|set)\b|bcmp")),
    ("rule logic", re.compile(r"gene::")),
]
SCAN = re.compile(r"gene::engine::Engine::scan")
TOP = 20


def classify(frames: list[str]) -> str:
    for f in frames:
        for name, rx in CATEGORIES:
            if rx.search(f):
                return name
    return "other"


def samples(path: str):
    comm, frames = None, []
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            if not line.strip():
                if comm is not None:
                    yield comm, frames
                comm, frames = None, []
            elif not line[0].isspace():
                comm = line.split()[0]
            else:
                parts = line.split(None, 1)
                frames.append(parts[1].strip() if len(parts) > 1 else "")
    if comm is not None:
        yield comm, frames


def main() -> int:
    if len(sys.argv) not in (2, 3):
        print(__doc__, file=sys.stderr)
        return 2
    want = sys.argv[2] if len(sys.argv) == 3 else None
    total = in_scan = 0
    cats: Counter[str] = Counter()
    leaves: Counter[str] = Counter()
    for comm, frames in samples(sys.argv[1]):
        if want and not comm.startswith(want[:15]):
            continue
        total += 1
        if not any(SCAN.search(f) for f in frames):
            continue
        in_scan += 1
        cats[classify(frames)] += 1
        leaf = re.sub(r"\+0x[0-9a-f]+.*$", "", frames[0]) if frames else "?"
        leaves[leaf[:110]] += 1
    print(f"{total} samples{' of ' + want if want else ''}; {in_scan} ({in_scan / max(total, 1):.1%}) under Engine::scan.")
    print()
    print("| Inside Engine::scan | Samples | Share of scan | Share of all |")
    print("|---|---:|---:|---:|")
    for name, n in cats.most_common():
        print(f"| {name} | {n} | {n / max(in_scan, 1):.1%} | {n / max(total, 1):.1%} |")
    print()
    print("| Innermost frame under Engine::scan | Samples | Share of scan |")
    print("|---|---:|---:|")
    for leaf, n in leaves.most_common(TOP):
        print(f"| `{leaf.replace('|', '/')}` | {n} | {n / max(in_scan, 1):.1%} |")
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
