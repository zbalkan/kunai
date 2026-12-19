#!/usr/bin/env bash
# T3: replays the reference trace through rule sets R1 to R3 with
# `kunai replay`, which runs only the rule engine, and prints which rules
# match, where the sets overlap, and how fast the engine scans the trace.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 KUNAI RULES_DIR TRACE_GZ OUT_DIR"
    echo "  KUNAI      kunai binary to replay with"
    echo "  RULES_DIR  output directory of fetch_rules.sh"
    echo "  TRACE_GZ   gzipped trace recorded by record_trace.sh"
    echo "  OUT_DIR    receives the detections and logs of each replay"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root, as kunai reads system information when it starts" >&2
    exit 1
fi

readonly DIGISQUAD_PROFILE=config/server.rules
readonly BENCH_REPS=3

KUNAI=""
OUT=""
TRACE_JSON=""

# R1 as in make_configs.py: the server profile minus r1-exclude.txt
r1_files() {
    local dig=$1
    grep -o 'rules_v0.1/[^"]*\.yaml' "${dig}/${DIGISQUAD_PROFILE}" |
        grep -v -x -F -f <(grep -v '^#' r1-exclude.txt | sed 's|^|rules_v0.1/|') |
        sed "s|^|${dig}/|"
}

rule_args() {
    local p
    for p in "$@"; do
        printf -- '-r\n%s\n' "${p}"
    done
}

# Replays the trace with every detection printed, whatever its severity.
detect() {
    local label=$1
    shift
    local -a args
    mapfile -t args < <(rule_args "$@")
    "${KUNAI}" replay -s 0 "${args[@]}" "${TRACE_JSON}" >"${OUT}/${label}.jsonl" 2>"${OUT}/${label}.log"
}

# Times the rule engine alone on the trace, BENCH_REPS times.
bench() {
    local label=$1 rep
    shift
    local -a args
    mapfile -t args < <(rule_args "$@")
    for ((rep = 0; rep < BENCH_REPS; rep++)); do
        "${KUNAI}" replay --bench "${args[@]}" "${TRACE_JSON}" 2>>"${OUT}/${label}.log" |
            sed "s/^/${label} /" >>"${OUT}/bench.txt"
    done
}

main() {
    if [[ $# -ne 4 ]]; then
        usage >&2
        exit 1
    fi
    KUNAI=$(realpath "$1")
    local rules trace
    rules=$(realpath "$2")
    trace=$(realpath "$3")
    mkdir -p "$4"
    OUT=$(realpath "$4")
    cd "$(dirname "$0")"

    TRACE_JSON="${OUT}/trace.json"
    gunzip -c "${trace}" >"${TRACE_JSON}"
    rm -f "${OUT}/bench.txt"

    local com="${rules}/community"
    local -a r1
    mapfile -t r1 < <(r1_files "${rules}/digisquad")

    detect R1 "${r1[@]}"
    detect R2 "${com}"
    detect R3 "${r1[@]}" "${com}"
    bench R0
    bench R1 "${r1[@]}"
    bench R2 "${com}"
    bench R3 "${r1[@]}" "${com}"

    ./analyze_replay.py "${OUT}" "${rules}" "${TRACE_JSON}"
}

main "$@"
