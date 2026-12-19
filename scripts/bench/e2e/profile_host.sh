#!/usr/bin/env bash
# Profiles kunai's consumer thread on this host while the end-to-end harness
# runs one plan. perf samples only the CPUs kunai is pinned to, so the load
# and the harness stay out of the profile.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 DIST PLAN OUT_DIR"
    echo "  DIST     directory with bench-e2e and one kunai-<label> build"
    echo "  PLAN     plan template, as for run_host.sh"
    echo "  OUT_DIR  perf data, reports and BENCH lines are written there"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root (eBPF, perf on all CPUs)" >&2
    exit 1
fi

# must match KUNAI_CPUS of run_host.sh, which pins kunai to the last CPUs
readonly KUNAI_CPUS=2
# low rate and a bounded stack copy keep perf's own cost and data small
readonly FREQ=499
readonly STACK_BYTES=8192
readonly THREAD=kunai-consumer

find_perf() {
    # the perf wrapper fails when no package matches the running kernel,
    # while any installed perf binary can sample user space
    if perf --version >/dev/null 2>&1; then
        command -v perf
        return
    fi
    local bin
    bin=$(find /usr/lib/linux-tools* -name perf -type f 2>/dev/null | sort | tail -n 1)
    if [[ -z "${bin}" ]]; then
        echo "no perf binary found" >&2
        exit 1
    fi
    echo "${bin}"
}

report() {
    local perf=$1 data=$2 out=$3
    # percentages relative to the consumer's own samples, as perf samples
    # both of kunai's CPUs and most of their time is not the consumer's
    "${perf}" report -i "${data}" --comm "${THREAD}" --percentage relative \
        --no-children --sort dso,symbol --percent-limit 0.05 --stdio \
        >"${out}/self.txt" 2>/dev/null
    "${perf}" report -i "${data}" --comm "${THREAD}" --percentage relative --children \
        --sort symbol --percent-limit 2 --stdio -g caller,0.5,callee \
        >"${out}/children.txt" 2>/dev/null
}

main() {
    if [[ $# -ne 3 ]]; then
        usage >&2
        exit 1
    fi
    local dist plan out perf n cpus data pid rc=0
    dist=$(realpath "$1")
    plan=$(realpath "$2")
    mkdir -p "$3"
    out=$(realpath "$3")
    perf=$(find_perf)
    "${perf}" --version | tee "${out}/perf-version.txt"

    sysctl -q kernel.perf_event_paranoid=-1
    sysctl -q kernel.kptr_restrict=0

    n=$(nproc)
    cpus="$((n - KUNAI_CPUS))-$((n - 1))"
    data="${out}/perf.data"
    "${perf}" record -q -C "${cpus}" -F "${FREQ}" \
        --call-graph "dwarf,${STACK_BYTES}" -o "${data}" &
    pid=$!
    # perf needs a moment to open its events before the load starts
    sleep 2

    "$(dirname "$0")/run_host.sh" "${dist}" "${plan}" "${out}" || rc=$?

    kill -INT "${pid}"
    wait "${pid}" || true
    report "${perf}" "${data}" "${out}"
    rm -f "${data}"
    return "${rc}"
}

main "$@"
