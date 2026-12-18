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
    echo "usage: $0 DIST PLAN OUT_DIR"
    echo "  DIST     directory with bench-e2e and kunai-<label> builds"
    echo "  PLAN     plan template; builds and CPUs are filled in here"
    echo "  OUT_DIR  BENCH lines are written there"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root (eBPF, mount namespaces)" >&2
    exit 1
fi

readonly KUNAI_CPUS=2

fill_plan() {
    local dist=$1 template=$2 plan=$3
    python3 - "${dist}" "${template}" "${plan}" "${KUNAI_CPUS}" <<'EOF'
import json, os, sys
dist, template, out, kunai_cpus = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
plan = json.load(open(template))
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
    if [[ $# -ne 3 ]]; then
        usage >&2
        exit 1
    fi
    local dist plan out arch
    dist=$(realpath "$1")
    mkdir -p "$3"
    out=$(realpath "$3")
    arch=$(uname -m)
    plan="${out}/plan-host-${arch}.json"
    fill_plan "${dist}" "$(realpath "$2")" "${plan}"
    # arguments are resolved first, as they may be relative to the caller
    cd "$(dirname "$0")"
    echo "kernel=$(uname -r) arch=${arch} accel=host" | tee "${out}/accel-${arch}-host.txt"
    "${dist}/bench-e2e" run "${plan}" | tee "${out}/console-${arch}-host.log"
    grep -E '^BENCH ' "${out}/console-${arch}-host.log" >"${out}/bench-${arch}-host.jsonl" || true
}

main "$@"
