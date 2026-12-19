#!/usr/bin/env bash
# T1: checks that the profiling rule sets load in a kunai build, and prints a
# Markdown summary. Uses `kunai test` without logs, which compiles the rules
# and needs no eBPF.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 KUNAI RULES_DIR OUT_DIR"
    echo "  KUNAI      kunai binary to test the rules with"
    echo "  RULES_DIR  output directory of fetch_rules.sh"
    echo "  OUT_DIR    receives one log per check"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root, as kunai reads system information when it starts" >&2
    exit 1
fi

# the DIGISQUAD profiles list their rules one by one: kunai loads the .yaml
# files of a rule directory as templates, not as rules
readonly DIGISQUAD_PROFILE=config/server.rules
readonly MAX_ERRORS=20

KUNAI=""
OUT=""
DETECTIONS=()
FAILING=()

# Runs `kunai test` on the given rule paths, logging to OUT/LOG. Prints the
# number of rules loaded, or "failed".
check() {
    local log=$1
    shift
    local args=()
    for p in "$@"; do
        args+=(-r "${p}")
    done
    if "${KUNAI}" -v test "${args[@]}" >"${OUT}/${log}" 2>&1; then
        grep -o 'detection engine initialized rules=[0-9]*' "${OUT}/${log}" | tail -n 1 | cut -d= -f2
    else
        echo failed
    fi
}

first_error() {
    grep -iE 'error|failed' "${OUT}/$1" | head -n 1 | cut -c1-300
}

r1_files() {
    local dig=$1
    grep -o 'rules_v0.1/[^"]*\.yaml' "${dig}/${DIGISQUAD_PROFILE}" | sed "s|^|${dig}/|"
}

# Loads each R1 detection file with every dependency file, to name the files
# that fail when the whole set does.
isolate_r1() {
    local -a deps=("$@")
    local f n=0
    echo
    echo "### R1 files that fail on their own"
    echo
    if [[ "$(check r1-deps.log "${deps[@]}")" == failed ]]; then
        echo "The dependency rules alone fail: $(first_error r1-deps.log)"
        return
    fi
    for f in "${DETECTIONS[@]}"; do
        if [[ "$(check r1-one.log "${deps[@]}" "${f}")" == failed ]]; then
            FAILING+=("${f}")
            echo "- \`$(basename "${f}")\`: $(first_error r1-one.log)"
            n=$((n + 1))
            if [[ ${n} -ge ${MAX_ERRORS} ]]; then
                echo "- (stopped after ${MAX_ERRORS} files)"
                return
            fi
        fi
    done
    if [[ ${n} -eq 0 ]]; then
        echo "None: every detection file loads with the dependencies."
    fi
}

main() {
    if [[ $# -ne 3 ]]; then
        usage >&2
        exit 1
    fi
    KUNAI=$(realpath "$1")
    local rules
    rules=$(realpath "$2")
    mkdir -p "$3"
    OUT=$(realpath "$3")
    cd "$(dirname "$0")"

    local dig="${rules}/digisquad" com="${rules}/community"
    local -a r1 deps
    mapfile -t r1 < <(r1_files "${dig}")
    mapfile -t deps < <(printf '%s\n' "${r1[@]}" | grep 'dependency')
    mapfile -t DETECTIONS < <(printf '%s\n' "${r1[@]}" | grep -v 'dependency')

    local n1 n2 n3
    n1=$(check r1.log "${r1[@]}")
    n2=$(check r2.log "${com}")
    n3=$(check r3.log "${r1[@]}" "${com}")

    local version
    version=$("${KUNAI}" --version 2>/dev/null || true)
    echo "### Rule sets on ${version:-kunai}"
    echo
    echo "| Set | Paths given | Rules loaded | First error |"
    echo "|---|---|---|---|"
    echo "| R1 DIGISQUAD server profile | ${#r1[@]} files | ${n1} | $([[ ${n1} == failed ]] && first_error r1.log) |"
    echo "| R2 community-rules | 1 directory | ${n2} | $([[ ${n2} == failed ]] && first_error r2.log) |"
    echo "| R3 both | $((${#r1[@]} + 1)) paths | ${n3} | $([[ ${n3} == failed ]] && first_error r3.log) |"

    if [[ ${n1} == failed ]]; then
        isolate_r1 "${deps[@]}"
        without_failing "${r1[@]}"
    fi
}

# Loads R1 again without the files that failed on their own, which is the
# set later tasks can use.
without_failing() {
    local -a kept=()
    local f bad
    for f in "$@"; do
        for bad in "${FAILING[@]}"; do
            [[ "${f}" == "${bad}" ]] && continue 2
        done
        kept+=("${f}")
    done
    echo
    echo "R1 without those files: ${#kept[@]} files, $(check r1-kept.log "${kept[@]}") rules loaded."
}

main "$@"
