#!/usr/bin/env python3
"""Summarizes the BENCH lines of the T4 workload smoke run as Markdown.

Usage: summarize_workloads.py RESULTS_DIR

Each row checks that a workload produced the events it exists for, so that
the profiling runs can rely on it. A check is a sanity bound, not a
measurement: the smoke run is short and runs at a low rate.
"""

import json
import sys
from pathlib import Path


def load(results: Path) -> list[dict]:
    runs = []
    for f in sorted(results.glob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                runs.append(json.loads(line[len("BENCH "):]))
    return runs


def check(r: dict) -> str:
    """What the workload must show, as `ok` or the reason it does not."""
    if r.get("error"):
        return "error: " + r["error"].splitlines()[0]
    ev = r["events"]
    execs = ev.get("execve", 0)
    creds = ev.get("commit_creds", 0)
    w = r["workload"]
    if w == "files":
        if r.get("ops", 0) == 0:
            return "no file operations"
        missing = [t for t in ("file_create", "file_rename", "file_unlink") if not ev.get(t)]
        return "missing " + ", ".join(missing) if missing else "ok"
    if r["spawned"] == 0:
        return "nothing spawned"
    # hashing each new 20 MB binary may stall the consumer long enough to
    # lose events, which is what the workload is for (finding C10)
    if w == "fresh" and r["lost"] > 0:
        return f"ok, {r['lost']} events lost while hashing"
    # every spawned process execs once; kunai may also see other execs
    if execs < 0.9 * r["spawned"]:
        return f"only {execs} execve for {r['spawned']} processes"
    per_exec = creds / execs if execs else 0
    if w == "spawn" and per_exec < 3:
        return f"{per_exec:.1f} commit_creds per execve, expected about 4"
    if w != "spawn" and per_exec > 1.5:
        return f"{per_exec:.1f} commit_creds per execve, expected about 1"
    return "ok"


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    runs = load(Path(sys.argv[1]))
    if not runs:
        print("no BENCH lines found")
        return 1
    print("| scenario | workload | spawned | ops | execve | commit_creds | file events | lost | check |")
    print("|---|---|---|---|---|---|---|---|---|")
    failed = 0
    for r in runs:
        ev = r["events"]
        files = sum(v for k, v in ev.items() if k.startswith("file_"))
        verdict = check(r)
        failed += not verdict.startswith("ok")
        print(
            f"| {r['scenario']} | {r['workload']} | {r['spawned']} | {r['ops']} "
            f"| {ev.get('execve', 0)} | {ev.get('commit_creds', 0)} | {files} "
            f"| {r['lost']} | {verdict} |"
        )
    print(f"\n{len(runs) - failed} of {len(runs)} runs passed their check.")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
