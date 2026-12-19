#!/usr/bin/env python3
"""Writes the kunai configurations of rule sets R0 to R3 and a plan that
runs each of them.

Usage: make_configs.py KUNAI RULES_DIR PLAN_IN PLAN_OUT CONF_DIR

KUNAI      kunai binary, for its default configuration
RULES_DIR  output directory of fetch_rules.sh
PLAN_IN    plan template; its "configs" are replaced
PLAN_OUT   plan with one config per rule set
CONF_DIR   receives r0.yaml to r3.yaml

R0 is kunai's default configuration, which prints every event. R1 takes the
rules, events, buffer sizes and minimum severity of the DIGISQUAD server
profile, minus the files in r1-exclude.txt. R2 is community-rules with the
default events. R3 is R1 plus community-rules. R1 to R3 print only
detections, so each also loads canary.kun, which the harness needs to see
that kunai is ready.
"""

import json
import subprocess
import sys
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
PROFILE = "config/server.rules"
# settings of the DIGISQUAD profile that R1 and R3 keep
PROFILE_KEYS = ("max_buffered_events", "max_eps_fs")
# minimum severity of R2, the same as the DIGISQUAD server profile
R2_MIN_SEVERITY = 3


def excluded() -> set[str]:
    lines = (HERE / "r1-exclude.txt").read_text().splitlines()
    return {l.strip() for l in lines if l.strip() and not l.startswith("#")}


def main() -> int:
    if len(sys.argv) != 6:
        print(__doc__, file=sys.stderr)
        return 2
    kunai, rules_dir, plan_in, plan_out, conf_dir = sys.argv[1:]
    rules = Path(rules_dir).resolve()
    out = Path(conf_dir).resolve()
    out.mkdir(parents=True, exist_ok=True)

    dump = subprocess.run([kunai, "config", "--dump"], capture_output=True, text=True, check=True)
    default = yaml.safe_load(dump.stdout)
    profile = yaml.safe_load((rules / "digisquad" / PROFILE).read_text())
    skip = excluded()
    r1_rules = [
        str(rules / "digisquad" / p.removeprefix("./"))
        for p in profile["scanner"]["rules"]
        if Path(p).name not in skip
    ]
    community = str(rules / "community")
    canary = str(HERE / "canary.kun")

    def profile_config(extra: list[str]) -> dict:
        c = yaml.safe_load(dump.stdout)
        for key in PROFILE_KEYS:
            c[key] = profile[key]
        # only events this kunai build knows, so that the file stays valid
        for name, ev in profile["events"].items():
            if name in c["events"]:
                c["events"][name] = ev
        c["scanner"]["rules"] = r1_rules + extra + [canary]
        c["scanner"]["min_severity"] = profile["scanner"]["min_severity"]
        return c

    r2 = yaml.safe_load(dump.stdout)
    r2["scanner"]["rules"] = [community, canary]
    r2["scanner"]["min_severity"] = R2_MIN_SEVERITY

    configs = {"R0": default, "R1": profile_config([]), "R2": r2, "R3": profile_config([community])}
    plan = json.loads(Path(plan_in).read_text())
    plan["configs"] = []
    for label, c in configs.items():
        path = out / f"{label.lower()}.yaml"
        path.write_text(yaml.safe_dump(c))
        plan["configs"].append({"label": label, "path": str(path)})
        print(f"{label}: {len(c['scanner']['rules'])} rule paths, min_severity {c['scanner']['min_severity']}, {path}")
    Path(plan_out).write_text(json.dumps(plan, indent=1) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
