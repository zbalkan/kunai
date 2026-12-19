#!/usr/bin/env python3
"""Loss accounting per run, for the follow-up to run 50528978277.

Usage: gap.py RESULTS_DIR

expected   events the load must cause: 7 per spawn (execve, clone,
           exit_group, 4 commit_creds) plus one mmap_exec per burst file
           for burst:N, or one connect per op for connect
window     expected - events written within the drain window - lost
           reported in the output by then (the earlier metric)
final      the same with the whole output once kunai has exited
kunai      expected - (read + lost) of kunai's last loss log line; the
           kernel's lost-sample count is cumulative, so this is complete
           only if no loss happened after that line
Negative values are background events of other processes. kexec and
kconn are the kernel-side execve and connect counts in that log line,
counted when each eBPF program pipes an event, before the perf buffer.
"""

import json
import re
import sys
from pathlib import Path


def runs(results):
    for f in sorted(Path(results).glob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                r = json.loads(line[len("BENCH "):])
                r["where"] = f.stem[len("bench-"):]
                yield r


def top(r, name):
    m = re.search(rf"\b{name}=(\d+)", r.get("kunai_top", ""))
    return int(m.group(1)) if m else None


def main():
    print("| machine | workload | rate | rep | build | expected | written | final | lost out | lost kunai | read kunai "
          "| gap window | gap final | gap kunai | kexec | kconn | clean stop | kunai errors |")
    print("|" + "---|" * 18)
    examples = set()
    for r in sorted(runs(sys.argv[1]), key=lambda r: (r["where"], r["workload"], r["rate"] or 10**9, r["rep"], r["build"])):
        if r["workload"].startswith("burst"):
            exp = 7 * r["spawned"] + r.get("burst_files", 0)
        else:
            exp = r["ops"]
        kun = exp - r.get("kunai_read", 0) - r.get("kunai_lost", 0) if r.get("kunai_read") else ""
        print(f"| {r['where']} | {r['workload']} | {r['rate']} | {r['rep']} | {r['build']} | {exp} | "
              f"{r['events_total']} | {r.get('final_events_total', '')} | {r['lost']} | {r.get('kunai_lost', '')} | "
              f"{r.get('kunai_read', '')} | {exp - r['events_total'] - r['lost']} | "
              f"{exp - r.get('final_events_total', 0) - r.get('final_lost', 0)} | {kun} | "
              f"{top(r, 'execve')} | {top(r, 'connect')} | {r.get('stopped_cleanly')} | {r.get('kunai_errors', '')} |")
        examples.update(r.get("kunai_error_examples", []))
    if examples:
        print("\nKunai error examples:")
        for e in sorted(examples)[:20]:
            print(f"- `{e}`")


if __name__ == "__main__":
    main()
