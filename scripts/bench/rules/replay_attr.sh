#!/usr/bin/env bash
# E0, E1 and the replay half of E2: replays one trace through rule sets R0
# to R3 with three kunai builds of the same baseline:
#   stats  gene-stats counters (attribution only, slower)
#   plain  the release build, for scan times
#   fp     frame pointers and symbols, for scan times and perf profiles
# R1 to R3 are those of replay_rules.sh. Each timing is repeated REPS times.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 DIST RULES_DIR TRACE_JSON OUT_DIR REPS"
    echo "  DIST        directory with kunai-stats, kunai-plain and kunai-fp"
    echo "  RULES_DIR   output directory of fetch_rules.sh"
    echo "  TRACE_JSON  trace, uncompressed"
    echo "  OUT_DIR     receives stats, timings and profiles"
    echo "  REPS        repetitions of each timing and profile"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

readonly DIGISQUAD_PROFILE=config/server.rules
readonly PERF_FREQ=2999
HERE=$(cd "$(dirname "$0")" && pwd)
readonly HERE
readonly TASKS="${HERE}/../tasks"

find_perf() {
    if perf --version >/dev/null 2>&1; then
        command -v perf
        return
    fi
    find /usr/lib/linux-tools* -name perf -type f 2>/dev/null | sort | tail -n 1
}

# R1 as in make_configs.py: the server profile minus r1-exclude.txt
r1_files() {
    local dig=$1
    grep -o 'rules_v0.1/[^"]*\.yaml' "${dig}/${DIGISQUAD_PROFILE}" |
        grep -v -x -F -f <(grep -v '^#' "${TASKS}/r1-exclude.txt" | sed 's|^|rules_v0.1/|') |
        sed "s|^|${dig}/|"
}

# prints -r PATH for each argument
rule_args() {
    local p
    for p in "$@"; do
        printf -- '-r\n%s\n' "${p}"
    done
}

main() {
    if [[ $# -ne 5 ]]; then
        usage >&2
        exit 1
    fi
    local dist rules trace out reps perf
    dist=$(realpath "$1")
    rules=$(realpath "$2")
    trace=$(realpath "$3")
    mkdir -p "$4"
    out=$(realpath "$4")
    reps=$5
    perf=$(find_perf)

    local com="${rules}/community"
    local -a r1 sets
    mapfile -t r1 < <(r1_files "${rules}/digisquad")
    declare -A args
    args[R0]=""
    args[R1]=$(rule_args "${r1[@]}")
    args[R2]=$(rule_args "${com}")
    args[R3]=$(rule_args "${r1[@]}" "${com}")
    sets=(R0 R1 R2 R3)

    rm -f "${out}/bench.txt"
    local set build rep a
    for set in "${sets[@]}"; do
        mapfile -t a <<<"${args[${set}]}"
        [[ -z "${a[0]-}" ]] && a=()
        "${dist}/kunai-stats" replay --bench --rule-stats "${out}/stats-${set}.json" "${a[@]}" "${trace}" \
            >"${out}/stats-${set}.txt" 2>"${out}/stats-${set}.log"
        # interleaved so that drift on the runner affects both builds alike
        for ((rep = 0; rep < reps; rep++)); do
            for build in plain fp; do
                "${dist}/kunai-${build}" replay --bench "${a[@]}" "${trace}" 2>>"${out}/bench.log" |
                    sed -n "s/^scan duration: /${set} ${build} ${rep} /p" >>"${out}/bench.txt"
            done
        done
        if [[ -n "${perf}" && "${set}" != R0 ]]; then
            "${perf}" record -q -F "${PERF_FREQ}" --call-graph fp -o "${out}/perf-${set}.data" -- \
                bash -c 'for ((i = 0; i < $1; i++)); do "${@:2}" >/dev/null; done' _ "${reps}" \
                "${dist}/kunai-fp" replay --bench "${a[@]}" "${trace}" 2>>"${out}/perf.log"
            "${perf}" script -i "${out}/perf-${set}.data" -F comm,ip,sym >"${out}/perf-${set}.script" 2>>"${out}/perf.log"
            "${perf}" report -i "${out}/perf-${set}.data" --no-children --sort symbol \
                --percent-limit 0.5 --stdio >"${out}/self-${set}.txt" 2>>"${out}/perf.log"
            rm -f "${out}/perf-${set}.data"
        fi
    done
}

main "$@"
