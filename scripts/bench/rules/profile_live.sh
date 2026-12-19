#!/usr/bin/env bash
# The live half of E2: runs kunai under each rule configuration with the
# end-to-end harness, while perf samples kunai's CPUs with frame-pointer
# call graphs, one recording per configuration.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 DIST PLAN CONF_PLAN OUT_DIR LABEL..."
    echo "  DIST       directory with bench-e2e and one kunai-<label> build"
    echo "  PLAN       plan template, as for run_host.sh"
    echo "  CONF_PLAN  plan written by make_configs.py, for its configs"
    echo "  OUT_DIR    receives BENCH lines, perf scripts and reports"
    echo "  LABEL      configurations to run, e.g. R0 R1"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root (eBPF, perf on all CPUs)" >&2
    exit 1
fi

# as in run_host.sh, which pins kunai to the last two CPUs
readonly KUNAI_CPUS=2
readonly FREQ=499
HERE=$(cd "$(dirname "$0")" && pwd)
readonly HERE

find_perf() {
    if perf --version >/dev/null 2>&1; then
        command -v perf
        return
    fi
    find /usr/lib/linux-tools* -name perf -type f 2>/dev/null | sort | tail -n 1
}

main() {
    if [[ $# -lt 5 ]]; then
        usage >&2
        exit 1
    fi
    local dist plan conf out perf n cpus label pid rc=0
    dist=$(realpath "$1")
    plan=$(realpath "$2")
    conf=$(realpath "$3")
    mkdir -p "$4"
    out=$(realpath "$4")
    shift 4
    perf=$(find_perf)
    sysctl -q kernel.perf_event_paranoid=-1
    sysctl -q kernel.kptr_restrict=0
    n=$(nproc)
    cpus="$((n - KUNAI_CPUS))-$((n - 1))"

    for label in "$@"; do
        python3 - "${plan}" "${conf}" "${label}" "${out}/plan-${label}.json" <<'PY'
import json, sys
plan, conf, label, dst = sys.argv[1:]
p = json.load(open(plan))
p["configs"] = [c for c in json.load(open(conf))["configs"] if c["label"] == label]
if not p["configs"]:
    sys.exit(f"no configuration {label}")
json.dump(p, open(dst, "w"), indent=1)
PY
        "${perf}" record -q -C "${cpus}" -F "${FREQ}" --call-graph fp \
            -o "${out}/perf-live-${label}.data" &
        pid=$!
        sleep 2
        "${HERE}/../e2e/run_host.sh" "${dist}" "${out}/plan-${label}.json" "${out}/run-${label}" || rc=$?
        kill -INT "${pid}"
        wait "${pid}" || true
        "${perf}" script -i "${out}/perf-live-${label}.data" -F comm,ip,sym \
            >"${out}/perf-live-${label}.script" 2>/dev/null
        "${perf}" report -i "${out}/perf-live-${label}.data" --comm kunai-consumer --no-children \
            --sort symbol --percent-limit 0.5 --stdio >"${out}/self-live-${label}.txt" 2>/dev/null
        rm -f "${out}/perf-live-${label}.data"
    done
    return "${rc}"
}

main "$@"
