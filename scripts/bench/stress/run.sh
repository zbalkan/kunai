#!/usr/bin/env bash
# Runs one plan of the combined benchmark or of the stress test on this host,
# as root, with every build under R0 (kunai's defaults, every event printed)
# and R1 (the DIGISQUAD server profile, detections printed).

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 DIST RULES PLAN OUT_DIR [SEED]"
    echo "  DIST     directory with bench-e2e and kunai-<label> builds"
    echo "  RULES    output directory of scripts/bench/tasks/fetch_rules.sh"
    echo "  PLAN     name of a plan of this directory, without plan- and .json"
    echo "  OUT_DIR  receives the results"
    echo "  SEED     added to the plan's shuffle seed, for a second machine"
    echo "SMOKE=1 shortens the plan to check that everything works"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

main() {
    if [[ $# -lt 4 || $# -gt 5 ]]; then
        usage >&2
        exit 1
    fi
    local dist rules out here seed=${5-0}
    dist=$(realpath "$1")
    rules=$(realpath "$2")
    mkdir -p "$4"
    out=$(realpath "$4")
    here=$(realpath "$(dirname "$0")")
    # main's defaults, which every build understands
    python3 "${here}/../tasks/make_configs.py" "${dist}/kunai-main" "${rules}" \
        "${here}/plan-$3.json" "${out}/plan.json" "${out}/configs"
    python3 - "${out}/plan.json" "${seed}" "${SMOKE-0}" <<'EOF'
import json, sys
path, seed, smoke = sys.argv[1], int(sys.argv[2]), sys.argv[3] == "1"
p = json.load(open(path))
p["configs"] = [c for c in p["configs"] if c["label"] in ("R0", "R1")]
p["shuffle_seed"] += seed
if smoke:
    p["reps"] = 1
    p["seconds"] = 4
    p["rates"] = sorted({p["rates"][0], p["rates"][-1]})
json.dump(p, open(path, "w"), indent=1)
EOF
    {
        echo "kernel $(uname -r)"
        echo "cpus $(nproc)"
        lscpu | grep -E 'Model name|Thread|L3' || true
        grep MemTotal /proc/meminfo
        sha256sum "${dist}"/kunai-*
    } | tee "${out}/env.txt"
    "${here}/../e2e/run_host.sh" "${dist}" "${out}/plan.json" "${out}"
}

main "$@"
