#!/usr/bin/env python3
"""Compares the detections of two `kunai replay` outputs, event by event.

The rule, tag, attack and action lists come from hash sets, so their order
is not stable: they are sorted before comparing. Prints one line and
exits 1 if the outputs differ.

usage: compare_outputs.py LABEL A_OUT B_OUT
"""
import json
import sys


def canon(v):
    if isinstance(v, dict):
        return {k: canon(x) for k, x in v.items()}
    if isinstance(v, list):
        x = [canon(i) for i in v]
        return sorted(x, key=json.dumps) if all(isinstance(i, str) for i in x) else x
    return v


def load(p):
    return [json.dumps(canon(json.loads(l)), sort_keys=True) for l in open(p) if l.strip()]


label, a, b = sys.argv[1:]
x, y = load(a), load(b)
same = x == y
diff = next((i for i, (p, q) in enumerate(zip(x, y)) if p != q), min(len(x), len(y)))
print(f"- {label}: {len(x)} vs {len(y)} output events, "
      + ("identical" if same else f"DIFFERENT from event {diff}"))
sys.exit(0 if same else 1)
