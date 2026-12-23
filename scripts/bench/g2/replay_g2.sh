#!/usr/bin/env bash
# G2 replay qualification: replays each trace through the rule sets R1 to
# R3 with two kunai builds of the same baseline, gene 0.9.0 (base) and gene
# with per-field reverse DFAs (g2):
#   1. detections of both builds, compared event by event
#   2. `kunai replay --bench` scan time, REPS repetitions, builds interleaved
# R1 to R3 are those of replay_rules.sh.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 DIST RULES_DIR OUT_DIR REPS TRACE_JSON..."
    echo "  DIST        directory with kunai-base and kunai-g2"
    echo "  RULES_DIR   output directory of fetch_rules.sh"
    echo "  OUT_DIR     receives outputs, comparisons and timings"
    echo "  REPS        repetitions of each timing"
    echo "  TRACE_JSON  traces, uncompressed; the label is the file name"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

readonly DIGISQUAD_PROFILE=config/server.rules
HERE=$(cd "$(dirname "$0")" && pwd)
readonly HERE
readonly TASKS="${HERE}/../tasks"

# R1 as in make_configs.py: the server profile minus r1-exclude.txt
r1_files() {
    local dig=$1
    grep -o 'rules_v0.1/[^"]*\.yaml' "${dig}/${DIGISQUAD_PROFILE}" |
        grep -v -x -F -f <(grep -v '^#' "${TASKS}/r1-exclude.txt" | sed 's|^|rules_v0.1/|') |
        sed "s|^|${dig}/|"
}

rule_args() {
    local p
    for p in "$@"; do
        printf -- '-r\n%s\n' "${p}"
    done
}

main() {
    if [[ $# -lt 5 ]]; then
        usage >&2
        exit 1
    fi
    local dist rules out reps
    dist=$(realpath "$1")
    rules=$(realpath "$2")
    mkdir -p "$3"
    out=$(realpath "$3")
    reps=$4
    shift 4

    local com="${rules}/community"
    local -a r1
    mapfile -t r1 < <(r1_files "${rules}/digisquad")
    declare -A args
    args[R1]=$(rule_args "${r1[@]}")
    args[R2]=$(rule_args "${com}")
    args[R3]=$(rule_args "${r1[@]}" "${com}")

    local rc=0 trace t set build rep a
    rm -f "${out}/bench.txt" "${out}/compare.md"
    for trace in "$@"; do
        trace=$(realpath "${trace}")
        t=$(basename "${trace}" .json)
        for set in R1 R2 R3; do
            mapfile -t a <<<"${args[${set}]}"
            for build in base g2; do
                "${dist}/kunai-${build}" replay "${a[@]}" "${trace}" \
                    >"${out}/out-${t}-${set}-${build}.jsonl" 2>"${out}/out-${t}-${set}-${build}.log"
            done
            python3 "${HERE}/compare_outputs.py" "${t} ${set}" \
                "${out}/out-${t}-${set}-base.jsonl" "${out}/out-${t}-${set}-g2.jsonl" \
                >>"${out}/compare.md" || rc=1
            # the error log lines, as scan errors must match too
            if ! cmp -s <(sort "${out}/out-${t}-${set}-base.log") <(sort "${out}/out-${t}-${set}-g2.log"); then
                echo "- ${t} ${set}: logs DIFFER" >>"${out}/compare.md"
                rc=1
            fi
            # interleaved, odd repetitions reversed, so that drift favours neither
            for ((rep = 0; rep < reps; rep++)); do
                local order=(base g2)
                ((rep % 2)) && order=(g2 base)
                for build in "${order[@]}"; do
                    "${dist}/kunai-${build}" replay --bench "${a[@]}" "${trace}" 2>>"${out}/bench.log" |
                        sed -n "s/^scan duration: /${t} ${set} ${build} ${rep} /p" >>"${out}/bench.txt"
                done
            done
        done
    done
    cat "${out}/compare.md"
    return "${rc}"
}

main "$@"
