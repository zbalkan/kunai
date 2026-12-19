#!/usr/bin/env python3
"""Attributes rule-engine cost from gene's scan counters (E1) and checks
every operand on a list field against the trace it was replayed on (E0).

Usage: attribute.py TRACE LABEL=STATS_JSON [LABEL=STATS_JSON ...]

TRACE       the JSON-lines trace given to `kunai replay`
STATS_JSON  output of `kunai replay --rule-stats`, built with gene-stats

Counter build timings include the counters' own clock reads, so they
attribute cost between operands; they do not measure throughput. Times
of `rule(name)` operands and rules include the dependencies they evaluate,
so they overlap; field operands ("leaf" below) do not.

E0 evaluates each list-field operand on every trace event that has the
field, with Python's re module, under three semantics:
  list    any element matches: gene 0.9 on kunai's ancestors list
  joined  the elements joined with "|": the string form before kunai #274
  parent  the last element only, the parent, which `$` anchored before #274
It flags patterns that can never match one list element (they need a "|"
separator or a "^" at the start of the whole string), and patterns that
match at least a quarter of the events carrying the field.
"""

import json
import re
import statistics
import sys
from collections import Counter, defaultdict
from pathlib import Path

TOP = 15
OVERMATCH_SHARE = 0.25
EXPR = re.compile(
    r"^\s*(?P<path>\.\S+)\s+(?P<op>~=|matches|imatches|==|is|iequals|contains|icontains|"
    r"startswith|istartswith|endswith|iendswith)\s+(?P<value>.+?)\s*$"
)


def us(ns: float) -> str:
    return f"{ns / 1e3:,.1f}"


def get(event: dict, path: str):
    cur = event
    for seg in path.lstrip(".").split("."):
        if not isinstance(cur, dict) or seg not in cur:
            return None
        cur = cur[seg]
    return cur


def unquote(v: str) -> str:
    # gene strips the quotes and keeps the content as is, escapes included
    if len(v) >= 2 and v[0] == v[-1] and v[0] in "'\"":
        return v[1:-1]
    return v


def matcher(op: str, value: str):
    v = unquote(value)
    if op in ("~=", "matches"):
        rx = re.compile(v)
        return lambda s: rx.search(s) is not None
    if op == "imatches":
        rx = re.compile(v, re.IGNORECASE)
        return lambda s: rx.search(s) is not None
    if op in ("==", "is"):
        return lambda s: s == v
    lo = v.lower()
    return {
        "iequals": lambda s: s.lower() == lo,
        "contains": lambda s: v in s,
        "icontains": lambda s: lo in s.lower(),
        "startswith": lambda s: s.startswith(v),
        "istartswith": lambda s: s.lower().startswith(lo),
        "endswith": lambda s: s.endswith(v),
        "iendswith": lambda s: s.lower().endswith(lo),
    }[op]


def static_flags(op: str, value: str) -> list[str]:
    v = unquote(value)
    flags = []
    if op in ("~=", "matches", "imatches"):
        if "\\|" in v:
            flags.append("needs a pipe separator")
        if v.startswith("^") or "(^|" in v:
            flags.append("`^` anchors one element")
    elif "|" in v:
        flags.append("needs a pipe separator")
    return flags


def load_trace(path: Path) -> list[dict]:
    events = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            try:
                events.append(json.loads(line))
            except ValueError:
                pass
    return events


def depth_table(events: list[dict]) -> None:
    by_type: dict[str, list[int]] = defaultdict(list)
    for e in events:
        a = get(e, ".data.ancestors")
        if isinstance(a, list):
            by_type[get(e, ".info.event.name") or "?"].append(len(a))
    print("#### Ancestors list length in the trace")
    print()
    print("| Event | Events | Mean | Median | P90 | Max |")
    print("|---|---:|---:|---:|---:|---:|")
    for name, d in sorted(by_type.items(), key=lambda kv: -len(kv[1])):
        d.sort()
        p90 = d[min(len(d) - 1, int(0.9 * len(d)))]
        print(f"| {name} | {len(d)} | {statistics.mean(d):.1f} | {statistics.median(d):g} | {p90} | {d[-1]} |")
    print()


def e1(label: str, st: dict) -> None:
    scans = st["scans"] or 1
    ops = st["operands"]
    leaf = [o for o in ops if not o["expr"].lstrip().startswith("rule(")]
    leaf_ns = sum(o["nanos"] for o in leaf)
    lists = [o for o in leaf if o["vector_collects"]]
    list_ns = sum(o["nanos"] for o in lists)
    print(f"### {label}: rule engine counters (E1)")
    print()
    print(
        f"{st['scans']} scans, {us(st['scan_nanos'])} µs scanning ({st['scan_nanos'] / scans:,.0f} ns per scan, "
        "counter build). Leaf operands account for "
        f"{us(leaf_ns)} µs ({leaf_ns / max(st['scan_nanos'], 1):.0%} of scan time); "
        f"list-field operands for {us(list_ns)} µs ({list_ns / max(st['scan_nanos'], 1):.0%})."
    )
    print()

    # per field
    fields: dict[str, Counter] = defaultdict(Counter)
    nops: dict[str, set] = defaultdict(set)
    for o in leaf:
        m = EXPR.match(o["expr"])
        path = m["path"] if m else "?"
        f = fields[path]
        for k in ("evals", "true_", "nanos", "field_lookups", "lookup_nanos", "vector_collects",
                  "vector_elements", "elements_tested", "match_nanos"):
            f[k] += o[k]
        nops[path].add((o["rule"], o["operand"]))
    print("#### Cost by field (leaf operands)")
    print()
    print("| Field | Operands | Evals | Evals per scan | True | Lookup µs | Match µs | Total µs | Share of scan | "
          "List collects | Elements per collect | Elements tested |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for path, f in sorted(fields.items(), key=lambda kv: -kv[1]["nanos"])[:TOP]:
        epc = f["vector_elements"] / f["vector_collects"] if f["vector_collects"] else 0
        print(
            f"| `{path}` | {len(nops[path])} | {f['evals']} | {f['evals'] / scans:.2f} | {f['true_']} "
            f"| {us(f['lookup_nanos'])} | {us(f['match_nanos'])} | {us(f['nanos'])} "
            f"| {f['nanos'] / max(st['scan_nanos'], 1):.1%} | {f['vector_collects']} | {epc:.1f} "
            f"| {f['elements_tested']} |"
        )
    print()

    print("#### Costliest leaf operands")
    print()
    print("| Rule | Operand | Expression | Evals | True | Total µs | Lookup µs | Match µs | Elements tested |")
    print("|---|---|---|---:|---:|---:|---:|---:|---:|")
    for o in sorted(leaf, key=lambda o: -o["nanos"])[:TOP]:
        expr = o["expr"].replace("|", "\\|")
        if len(expr) > 90:
            expr = expr[:87] + "..."
        print(
            f"| {o['rule']} | `{o['operand']}` | `{expr}` | {o['evals']} | {o['true_']} | {us(o['nanos'])} "
            f"| {us(o['lookup_nanos'])} | {us(o['match_nanos'])} | {o['elements_tested']} |"
        )
    print()

    print("#### Costliest rules (inclusive of dependencies)")
    print()
    print("| Rule | Type | Visits | Evals | True | Memo hits | Match-on skips | Inclusive µs |")
    print("|---|---|---:|---:|---:|---:|---:|---:|")
    for r in sorted(st["rules"], key=lambda r: -r["nanos"])[:TOP]:
        print(
            f"| {r['rule']} | {r['ty']} | {r['visits']} | {r['evals']} | {r['true_']} | {r['memo_hits']} "
            f"| {r['match_on_skips']} | {us(r['nanos'])} |"
        )
    print()

    print("#### Scans by event id")
    print()
    print("| Source | Id | Scans | µs | ns per scan |")
    print("|---|---:|---:|---:|---:|")
    for e in sorted(st["events"], key=lambda e: -e["nanos"])[:TOP]:
        print(f"| {e['source']} | {e['id']} | {e['scans']} | {us(e['nanos'])} | {e['nanos'] / e['scans']:,.0f} |")
    print()


def e0(label: str, st: dict, events: list[dict]) -> None:
    seen = set()
    rows = []
    for o in st["operands"]:
        if not o["vector_collects"]:
            continue
        m = EXPR.match(o["expr"])
        if not m:
            rows.append((o, None, "unparsed"))
            continue
        key = (o["rule"], o["operand"])
        if key in seen:
            continue
        seen.add(key)
        try:
            fn = matcher(m["op"], m["value"])
        except re.error as err:
            rows.append((o, None, f"py-regex: {err}"))
            continue
        n = lst = joined = parent = 0
        for e in events:
            v = get(e, m["path"])
            if not isinstance(v, list):
                continue
            v = [x for x in v if isinstance(x, str)]
            n += 1
            lst += any(fn(x) for x in v)
            joined += fn("|".join(v))
            parent += bool(v) and fn(v[-1])
        flags = static_flags(m["op"], m["value"])
        if n and lst / n >= OVERMATCH_SHARE:
            flags.append(f"matches {lst / n:.0%} of events")
        if lst == 0 and joined > 0:
            flags.append("never matches as list, matched as string")
        if lst > joined:
            flags.append("list widens string form")
        rows.append((o, (n, lst, joined, parent), "; ".join(flags)))

    print(f"### {label}: list-field operands on the trace (E0)")
    print()
    print("| Rule | Operand | Expression | Gene evals | Gene true | Events with field | List | Joined (pre-#274) "
          "| Parent only | Flags |")
    print("|---|---|---|---:|---:|---:|---:|---:|---:|---|")
    for o, c, flags in sorted(rows, key=lambda r: (-(r[1][1] if r[1] else -1), r[0]["rule"])):
        expr = o["expr"].replace("|", "\\|")
        if len(expr) > 80:
            expr = expr[:77] + "..."
        cells = " | ".join(str(x) for x in c) if c else "- | - | - | -"
        print(f"| {o['rule']} | `{o['operand']}` | `{expr}` | {o['evals']} | {o['true_']} | {cells} | {flags} |")
    print()
    never = sum(1 for _, c, _ in rows if c and c[1] == 0)
    hot = sum(1 for _, c, _ in rows if c and c[0] and c[1] / c[0] >= OVERMATCH_SHARE)
    print(
        f"{len(rows)} list-field operands; {never} never match on this trace; "
        f"{hot} match at least {OVERMATCH_SHARE:.0%} of the events carrying the field."
    )
    print()


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    events = load_trace(Path(sys.argv[1]))
    print(f"Trace: {len(events)} events.")
    print()
    depth_table(events)
    for arg in sys.argv[2:]:
        label, path = arg.split("=", 1)
        st = json.loads(Path(path).read_text())
        e1(label, st)
        e0(label, st, events)
    return 0


if __name__ == "__main__":
    sys.exit(main())
