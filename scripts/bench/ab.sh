#!/usr/bin/env bash
#
# Runs a baseline and a fix criterion executable in alternating order
# (base-fix, fix-base, base-fix, ...) on one pinned CPU at raised priority,
# so that drift on the host weighs on both sides alike. Each run is a new
# process, which also varies memory layout between runs.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    cat <<'EOF'
Usage: sudo ./ab.sh BASE_EXE FIX_EXE OUT_DIR PAIRS [-- CRITERION_ARGS...]

Runs PAIRS alternating pairs of two criterion benchmark executables on one
pinned CPU. Writes criterion baselines base-<n> and fix-<n> under
OUT_DIR/criterion, the console output of each run to OUT_DIR/<label>.txt,
and the order and steal time of each run to OUT_DIR/runs.tsv.

Arguments after "--" go to both executables unchanged, for example
  -- --warm-up-time 10 --measurement-time 30 --sample-size 300 --noplot

Environment:
  TRACE=1   print every command
EOF
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "error: must run as root to raise priority and move interrupts" >&2
    exit 1
fi

if [[ $# -lt 4 ]]; then
    usage >&2
    exit 2
fi

# resolved before changing directory, as callers pass relative paths
BASE_EXE="$(realpath -e "$1")"
FIX_EXE="$(realpath -e "$2")"
mkdir -p "$3"
OUT_DIR="$(realpath -e "$3")"
PAIRS="$4"
shift 4
if [[ "${1-}" == "--" ]]; then
    shift
fi
readonly BASE_EXE FIX_EXE OUT_DIR PAIRS
readonly -a CRITERION_ARGS=("$@")

# negative nice needs root; -10 leaves room for kernel threads
readonly NICE_LEVEL=-10
# interrupts are moved to this CPU, away from the measured one
readonly HOUSEKEEPING_CPU=0

cd "$(dirname "$0")"

# The last online CPU, which runner services use least.
pick_cpu() {
    local count
    count="$(nproc)"
    echo $((count > 1 ? count - 1 : 0))
}

# Best effort: VMs often expose neither cpufreq nor movable interrupts.
prepare_host() {
    local cpu="$1"
    local governors=(/sys/devices/system/cpu/cpu*/cpufreq/scaling_governor)
    if [[ -e "${governors[0]}" ]]; then
        for g in "${governors[@]}"; do
            echo performance >"$g" || true
        done
        echo "cpufreq governor: performance"
    else
        echo "cpufreq governor: not exposed"
    fi

    if [[ "$cpu" -eq "$HOUSEKEEPING_CPU" ]]; then
        echo "irq affinity: single CPU, left unchanged"
        return
    fi
    local moved=0
    for irq in /proc/irq/[0-9]*; do
        if echo "$HOUSEKEEPING_CPU" >"$irq/smp_affinity_list" 2>/dev/null; then
            moved=$((moved + 1))
        fi
    done
    echo "irq affinity: ${moved} interrupts moved to CPU ${HOUSEKEEPING_CPU}"
}

# Prints "<steal> <total>" ticks of one CPU from /proc/stat.
cpu_ticks() {
    awk -v name="cpu$1" '$1 == name { t = 0; for (i = 2; i <= 9; i++) t += $i; print $9, t }' /proc/stat
}

run_one() {
    local cpu="$1" order="$2" pair="$3" side="$4" exe="$5"
    local label="${side}-${pair}"
    local before after

    before="$(cpu_ticks "$cpu")"
    CRITERION_HOME="$OUT_DIR/criterion" nice -n "$NICE_LEVEL" taskset -c "$cpu" \
        "$exe" --bench --save-baseline "$label" "${CRITERION_ARGS[@]}" \
        >"$OUT_DIR/$label.txt" 2>&1
    after="$(cpu_ticks "$cpu")"

    awk -v b="$before" -v a="$after" -v o="$order" -v p="$pair" -v s="$side" -v l="$label" 'BEGIN {
        split(b, x, " "); split(a, y, " ")
        total = y[2] - x[2]
        steal = total > 0 ? 100 * (y[1] - x[1]) / total : 0
        printf "%d\t%d\t%s\t%s\t%.2f\n", o, p, s, l, steal
    }' >>"$OUT_DIR/runs.tsv"
}

main() {
    local cpu order=0
    cpu="$(pick_cpu)"
    echo "measured CPU: ${cpu}"
    prepare_host "$cpu"

    printf 'order\tpair\tside\tlabel\tsteal_pct\n' >"$OUT_DIR/runs.tsv"
    for pair in $(seq 1 "$PAIRS"); do
        # alternating which side goes first cancels linear drift over the job
        if ((pair % 2 == 1)); then
            run_one "$cpu" $((++order)) "$pair" base "$BASE_EXE"
            run_one "$cpu" $((++order)) "$pair" fix "$FIX_EXE"
        else
            run_one "$cpu" $((++order)) "$pair" fix "$FIX_EXE"
            run_one "$cpu" $((++order)) "$pair" base "$BASE_EXE"
        fi
    done

    # hand results back to the calling user for the upload step
    if [[ -n "${SUDO_UID-}" ]]; then
        # shellcheck disable=SC2153 # set by sudo together with SUDO_UID
        chown -R "${SUDO_UID}:${SUDO_GID}" "$OUT_DIR"
    fi
    cat "$OUT_DIR/runs.tsv"
}

main "$@"
