#!/usr/bin/env bash
# Runs the end-to-end plan on this host's kernel, as root: kunai on the last
# two CPUs, the load on the others, then keeps the BENCH lines.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 DIST PLAN OUT_DIR [SCENARIO]"
    echo "  DIST     directory with bench-e2e and kunai-<label> builds"
    echo "  PLAN     plan template; builds and CPUs are filled in here"
    echo "  OUT_DIR  BENCH lines are written there"
    echo "  SCENARIO run only this scenario of the plan, so that a plan can be"
    echo "           split across machines"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root (eBPF, mount namespaces)" >&2
    exit 1
fi

# CPUs given to kunai, the last ones; the load gets the others
readonly KUNAI_CPUS=${KUNAI_CPUS:-2}

fill_plan() {
    local dist=$1 template=$2 plan=$3 scenario=$4
    python3 - "${dist}" "${template}" "${plan}" "${KUNAI_CPUS}" "${scenario}" <<'EOF'
import json, os, sys
dist, template, out = sys.argv[1], sys.argv[2], sys.argv[3]
kunai_cpus, scenario = int(sys.argv[4]), sys.argv[5]
plan = json.load(open(template))
if scenario:
    if scenario not in plan["scenarios"]:
        sys.exit(f"scenario {scenario} is not in the plan")
    plan["scenarios"] = [scenario]
n = os.cpu_count()
if n < kunai_cpus + 1:
    sys.exit(f"needs more than {kunai_cpus} CPUs, has {n}")
plan["kunai_cpus"] = list(range(n - kunai_cpus, n))
plan["load_cpus"] = list(range(0, n - kunai_cpus))
# no CPU left for the harness: it shares the load's, so output delays at
# the highest rates include its own wait
plan["harness_cpus"] = plan["load_cpus"]
plan["builds"] = [
    {"label": f[len("kunai-"):], "path": os.path.join(dist, f)}
    for f in sorted(os.listdir(dist)) if f.startswith("kunai-")
]
json.dump(plan, open(out, "w"), indent=1)
EOF
}

main() {
    if [[ $# -lt 3 || $# -gt 4 ]]; then
        usage >&2
        exit 1
    fi
    local dist plan out arch tag scenario=${4-}
    dist=$(realpath "$1")
    mkdir -p "$3"
    out=$(realpath "$3")
    arch=$(uname -m)
    tag="${arch}-host${scenario:+-${scenario}}"
    plan="${out}/plan-${tag}.json"
    fill_plan "${dist}" "$(realpath "$2")" "${plan}" "${scenario}"
    # arguments are resolved first, as they may be relative to the caller
    cd "$(dirname "$0")"
    echo "kernel=$(uname -r) arch=${arch} accel=host" | tee "${out}/accel-${tag}.txt"
    "${dist}/bench-e2e" run "${plan}" | tee "${out}/console-${tag}.log"
    grep -E '^BENCH ' "${out}/console-${tag}.log" >"${out}/bench-${tag}.jsonl" || true
}

main "$@"
