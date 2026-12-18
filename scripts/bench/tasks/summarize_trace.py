#!/usr/bin/env python3
"""Summarizes a kunai trace as Markdown: events by type, and which event
types the profiling rule sets match on are missing from it.

Usage: summarize_trace.py TRACE
"""

import json
import sys
from collections import Counter

# event types at least one rule of R1 or R2 matches on, see
# kunai-rule-sets-for-profiling.md
RULE_EVENTS = [
    "bpf_prog_load", "bpf_socket_filter", "clone", "connect", "dns_query",
    "execve", "execve_script", "file_create", "file_rename", "file_unlink",
    "init_module", "io_uring_sqe", "kill", "mmap_exec", "mprotect_exec",
    "prctl", "ptrace", "read_config", "send_data", "write", "write_close",
]


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    counts: Counter[str] = Counter()
    size = 0
    with open(sys.argv[1], encoding="utf-8", errors="replace") as f:
        for line in f:
            size += len(line)
            try:
                counts[json.loads(line)["info"]["event"]["name"]] += 1
            except (ValueError, KeyError, TypeError):
                counts["(unparsed)"] += 1
    print("### Reference trace")
    print()
    print(f"{sum(counts.values())} events, {size / 1e6:.1f} MB before compression.")
    print()
    print("| Event | Count |")
    print("|---|---|")
    for name, n in counts.most_common():
        print(f"| {name} | {n} |")
    missing = [e for e in RULE_EVENTS if not counts[e]]
    print()
    if missing:
        print("Event types the rule sets match on but the trace lacks: " + ", ".join(missing) + ".")
    else:
        print("The trace has every event type the rule sets match on.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
