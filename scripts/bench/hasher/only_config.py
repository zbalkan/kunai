#!/usr/bin/env python3
"""Keeps one configuration of a plan written by make_configs.py.

usage: only_config.py PLAN LABEL
"""

import json
import sys


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    path, label = sys.argv[1:]
    plan = json.load(open(path))
    plan["configs"] = [c for c in plan["configs"] if c["label"] == label]
    if not plan["configs"]:
        sys.exit(f"no configuration {label} in {path}")
    json.dump(plan, open(path, "w"), indent=1)
    print(f"{path}: {plan['configs'][0]}")


if __name__ == "__main__":
    main()
