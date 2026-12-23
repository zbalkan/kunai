#!/usr/bin/env python3
"""Writes adversarial variants of the execve events of a kunai trace.

The R1 regex operands on .data.exe.path and .data.ancestors end with `$`;
the question is whether attacker-chosen values of those fields make G2
(one reverse DFA per field) slower than gene 0.9's one regex per operand.
Values are near-misses: paths made of the literal words of the R1
patterns, so that many patterns stay alive for many bytes.

usage: gen_adversarial.py TRACE_JSON PATTERNS_JSON OUT_DIR [EVENTS]

Writes OUT_DIR/adv-<class>.json, each with up to EVENTS execve events
(default 2000; 200 for the 64 KiB class) of TRACE_JSON, changed so:
  exe-4k     .data.exe.path a 4096-byte near-miss path (PATH_MAX)
  exe-64k    .data.exe.path a 65536-byte one (beyond what Linux allows)
  anc-1k     .data.ancestors 1024 near-miss paths of 24 bytes
  anc-4k     .data.ancestors 4096 of them
  anc-long   .data.ancestors 64 near-miss paths of 4096 bytes
"""
import json
import os
import random
import re
import sys


def words(patterns):
    w = set()
    for p in patterns:
        w.update(x for x in re.split(r"[^A-Za-z0-9._-]", p) if len(x) >= 2)
    return sorted(w)


def path(rng, w, n):
    s = ""
    while len(s) < n:
        s += "/" + rng.choice(w) + rng.choice(["-x.1", "-", "", ""])
    return s[:n]


def main():
    trace, pats, out = sys.argv[1:4]
    n = int(sys.argv[4]) if len(sys.argv) > 4 else 2000
    p = json.load(open(pats))
    w = words(p[".data.exe.path"] + p[".data.ancestors"])
    execs = []
    for line in open(trace):
        e = json.loads(line)
        if e["info"]["event"]["name"] == "execve":
            execs.append(e)
        if len(execs) >= n:
            break
    rng = random.Random(1)

    def exe(k):
        return lambda e: e["data"]["exe"].__setitem__("path", path(rng, w, k))

    def anc(count, k):
        return lambda e: e["data"].__setitem__("ancestors", [path(rng, w, k) for _ in range(count)])

    classes = {
        "exe-4k": (exe(4096), n),
        "exe-64k": (exe(1 << 16), n // 10),
        "anc-1k": (anc(1024, 24), n),
        "anc-4k": (anc(4096, 24), n // 4),
        "anc-long": (anc(64, 4096), n // 10),
    }
    os.makedirs(out, exist_ok=True)
    for name, (change, count) in classes.items():
        with open(os.path.join(out, f"adv-{name}.json"), "w") as f:
            for e in execs[:count]:
                e = json.loads(json.dumps(e))
                change(e)
                f.write(json.dumps(e) + "\n")
        print(f"adv-{name}: {min(count, len(execs))} execve events")


main()
