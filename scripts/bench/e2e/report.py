#!/usr/bin/env python3
"""Turns BENCH lines of the end-to-end benchmark into a Markdown report.

Usage: report.py RESULTS_DIR [BASE_LABEL]

RESULTS_DIR holds bench-<arch>-<kernel>.jsonl files (one BENCH line per run)
and accel-<arch>-<kernel>.txt files. Every build is compared with the base
build (main by default) on the same kernel, scenario and rate, so kernels and
machines are never compared with each other.

Gates, per build and kernel, all against the base build:
  runs      every run completed, and every build has every scenario, rate
            and repetition that any build ran on that kernel (base build too)
  names     every run checked user names, and no event of the load carried
            a wrong one (base build too)
  loss      no repetition lost events where no repetition of the base build
            did
  capture   the best repetition's share of the load's spawns seen as its own
            execve events at least the base build's worst repetition's, less
            2 points
  events    execve, clone and exit_group per spawn within 10% of the base,
            while the base build keeps up (captures 99% of spawns)
  delay     worst output delay at most 200 ms above the base build's, while
            the base build keeps up, and not in emulated guests
Exit status is 1 if any gate fails.
"""

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path

EVENTS_TOLERANCE = 0.10
CAPTURE_MARGIN = 0.02
# events a repetition may lose where the base build lost none
LOSS_TOLERANCE = 0
LOAD_TYPES = ("execve", "clone", "exit_group")
FREQUENT_TYPE = 100
DELAY_MARGIN_MS = 200.0
THREADS = ("kunai-reader", "kunai-consumer")


def load(results):
    runs, accel = [], {}
    for f in sorted(Path(results).glob("bench-*.jsonl")):
        for line in f.read_text().splitlines():
            if line.startswith("BENCH "):
                r = json.loads(line[len("BENCH "):])
                r["where"] = f.stem[len("bench-"):]
                runs.append(r)
    for f in sorted(Path(results).glob("accel-*.txt")):
        accel[f.stem[len("accel-"):]] = f.read_text().strip()
    return runs, accel


def capture(r):
    # records older than load_execve count every execve, background ones too
    execs = r["load_execve"] if "load_execve" in r else r["events"].get("execve", 0)
    return execs / max(r["spawned"], 1)


def per_event(r, thread):
    events = r["events_total"] or 1
    return r["cpu_ns"].get(thread, 0) / events


def median(values):
    values = [v for v in values if v is not None]
    return statistics.median(values) if values else None


def summarize(runs):
    """Median over repetitions of the metrics of one build."""
    ok = [r for r in runs if not r["error"]]
    if not ok:
        return None
    s = {
        "spawned": median(r["spawned"] for r in ok),
        "events": median(r["events_total"] for r in ok),
        "lost": max(r["lost"] for r in ok),
        "lost_reps": [r["lost"] for r in sorted(ok, key=lambda r: r["rep"])],
        "unchecked": sum(1 for r in ok if not r["names_checked"]),
        "capture": median(capture(r) for r in ok),
        "capture_range": (min(capture(r) for r in ok), max(capture(r) for r in ok)),
        "drain_ms": median(r["drain_ms"] for r in ok),
        "delay_max": max(r["delay_ms_max"] for r in ok),
        "delay_p99": median(r["delay_ms_p99"] for r in ok),
        "names_wrong": sum(r["names_wrong"] for r in ok),
        "names_checked": sum(r["names_checked"] for r in ok),
        "per_spawn": {},
    }
    for t in THREADS:
        s[t] = median(per_event(r, t) for r in ok)
    types = set().union(*(r["events"] for r in ok))
    for t in types:
        counts = [r["events"].get(t, 0) for r in ok]
        spawns = [max(r["spawned"], 1) for r in ok]
        s["per_spawn"][t] = (statistics.median(c / n for c, n in zip(counts, spawns)), sum(counts))
    return s


def own_gates(build, runs):
    """Gates that hold for every build, the base one included."""
    failed = []
    if any(r["error"] for r in runs):
        failed.append("runs: " + "; ".join(sorted({r["error"] for r in runs if r["error"]}))[:200])
    if build is None:
        return failed + ["runs: no completed run"]
    if build["unchecked"]:
        failed.append(f"names: none checked in {build['unchecked']} of the runs")
    if build["names_wrong"]:
        failed.append(f"names: {build['names_wrong']} of {build['names_checked']} wrong")
    return failed


def missing_runs(runs):
    """Runs missing from the grid each kernel ran, by kernel and build.

    The grid is every build, scenario and rate seen on a kernel, times as many
    repetitions as any of them had, as a run that never ends prints nothing.
    """
    seen = defaultdict(set)
    for r in runs:
        seen[r["where"]].add((r["build"], r["scenario"], r["rate"], r["rep"]))
    missing = {}
    for where, done in sorted(seen.items()):
        builds, scenarios, rates, reps = (sorted({k[i] for k in done}) for i in range(4))
        for b in builds:
            for scenario in scenarios:
                for rate in rates:
                    gone = [i for i in range(reps[-1] + 1) if (b, scenario, rate, i) not in done]
                    if gone:
                        missing[(where, b, scenario, rate)] = f"runs: repetitions {gone} missing"
    return missing


def gates(build, base, runs, emulated):
    failed = own_gates(build, runs)
    if build is None or base is None:
        return failed
    # repetitions of one build spread by several points once it saturates,
    # so only a build whose best run is below the base's worst one fails
    # one bad repetition is enough while the base build loses nothing, as
    # loss there is not saturation
    if base["lost"] == 0 and build["lost"] > LOSS_TOLERANCE:
        failed.append(f"loss: lost {build['lost_reps']} per repetition, base none")
    best, worst = build["capture_range"][1], base["capture_range"][0]
    if best < worst - CAPTURE_MARGIN:
        failed.append(f"capture: best {best:.2f}, base worst {worst:.2f}")
    # with fewer losses, more events of every type reach the output and
    # wait longer in queues, so counts and delays are only comparable while
    # the base build keeps up
    keeps_up = base["capture"] >= 1 - CAPTURE_MARGIN / 2
    for t, (rate, total) in base["per_spawn"].items() if keeps_up else []:
        # the load's own events; background ones are too few to compare
        if t not in LOAD_TYPES or total < FREQUENT_TYPE:
            continue
        got = build["per_spawn"].get(t, (0.0, 0))[0]
        if rate and abs(got / rate - 1) > EVENTS_TOLERANCE:
            failed.append(f"events: {t} {got:.2f}/spawn, base {rate:.2f}")
    # an emulated guest delays everything by its own slowness
    if keeps_up and not emulated and build["delay_max"] > base["delay_max"] + DELAY_MARGIN_MS:
        failed.append(f"delay: max {build['delay_max']:.0f} ms, base {base['delay_max']:.0f} ms")
    return failed


def ratio(a, b):
    return f"{a / b:.2f}" if a is not None and b else "—"


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    base_label = sys.argv[2] if len(sys.argv) == 3 else "main"
    runs, accel = load(sys.argv[1])
    groups = defaultdict(lambda: defaultdict(list))
    for r in runs:
        groups[(r["where"], r["scenario"], r["rate"])][r["build"]].append(r)

    print("# End-to-end benchmark\n")
    for where, a in sorted(accel.items()):
        print(f"- `{where}`: {a}")
    print()

    verdict = defaultdict(list)
    interactions = []
    unexpected_loss = []
    missing = missing_runs(runs)
    for (where, scenario, rate), builds in sorted(groups.items()):
        base = summarize(builds.get(base_label, []))
        label = "max" if rate == 0 else f"{rate}/s"
        print(f"## {where} — {scenario}, {label}\n")
        print("| build | spawned | capture | events | lost | reader ns/event | consumer ns/event "
              "| consumer vs base | drain ms | delay p99 ms | delay max ms | names wrong | gates |")
        print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
        effects = {}
        if base and base["lost"] == 0:
            unexpected_loss += [(where, scenario, label, r) for b, rs in builds.items()
                                for r in rs if r["lost"] > LOSS_TOLERANCE]
        for b in sorted(builds, key=lambda b: (b != base_label, b)):
            s = summarize(builds[b])
            emulated = "accel=tcg" in accel.get(where, "")
            if b == base_label:
                failed = own_gates(s, builds[b])
            else:
                failed = gates(s, base, builds[b], emulated)
            if (where, b, scenario, rate) in missing:
                failed.append(missing.pop((where, b, scenario, rate)))
            verdict[(where, b)] += [f"{scenario} {label}: {f}" for f in failed]
            if s is None:
                print(f"| {b} |" + " — |" * 11 + f" {'; '.join(failed)} |")
                continue
            if base and base["kunai-consumer"]:
                effects[b] = s["kunai-consumer"] / base["kunai-consumer"]
            print(
                f"| {b} | {s['spawned']:.0f} | {s['capture']:.2f} | {s['events']:.0f} | {s['lost']} "
                f"| {s['kunai-reader']:.0f} | {s['kunai-consumer']:.0f} "
                f"| {ratio(s['kunai-consumer'], base and base['kunai-consumer'])} "
                f"| {s['drain_ms']:.0f} | {s['delay_p99']:.1f} | {s['delay_max']:.1f} "
                f"| {s['names_wrong']}/{s['names_checked']} "
                f"| {'pass' if not failed else '**fail**'} |"
            )
        print()
        parts = [effects.get(b) for b in ("issue-2", "issue-3-4", "issue-5")]
        if all(parts) and effects.get("combined"):
            predicted = parts[0] * parts[1] * parts[2]
            interactions.append((where, scenario, label, predicted, effects["combined"]))

    if interactions:
        print("## Interaction of the fixes (consumer CPU per event)\n")
        print("Predicted is the product of each fix's ratio to the base build; a combined "
              "ratio below the prediction means the fixes help each other.\n")
        print("| where | scenario | rate | predicted | combined | combined / predicted |")
        print("|---|---|---|---|---|---|")
        for where, scenario, label, p, c in interactions:
            print(f"| {where} | {scenario} | {label} | {p:.2f} | {c:.2f} | {c / p:.2f} |")
        print()

    # builds with no run at all in a scenario and rate others ran
    for (where, b, scenario, rate), failure in missing.items():
        label = "max" if rate == 0 else f"{rate}/s"
        verdict[(where, b)].append(f"{scenario} {label}: {failure}")

    if unexpected_loss:
        print("## Runs that lost events where the base build lost none\n")
        print("Position counts from 0 within a repetition; after is the build that ran just before.\n")
        print("| where | scenario | rate | build | rep | position | after | lost |")
        print("|---|---|---|---|---|---|---|---|")
        for where, scenario, label, r in unexpected_loss:
            print(f"| {where} | {scenario} | {label} | {r['build']} | {r['rep']} | {r['position']} "
                  f"| {r.get('after') or '—'} | {r['lost']} |")
        print()

    print("## Gates\n")
    print("| where | build | result |")
    print("|---|---|---|")
    failed_any = False
    for (where, b), failures in sorted(verdict.items()):
        if b == base_label and not failures:
            continue
        failed_any |= bool(failures)
        result = "pass" if not failures else "<br>".join(failures[:6])
        print(f"| {where} | {b} | {result} |")
    sys.exit(1 if failed_any else 0)


if __name__ == "__main__":
    main()
