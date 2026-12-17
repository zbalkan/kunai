#!/usr/bin/env bash
#
# Runs a baseline and a fix benchmark executable in alternating order
# (base-fix, fix-base, base-fix, ...) on one CPU kept for the benchmark, so
# that drift on the host weighs on both sides alike. Each run is a new
# process, which also varies memory layout between runs.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    cat <<'EOF'
Usage: sudo ./ab.sh BASE_EXE FIX_EXE OUT_DIR PAIRS [-- EXE_ARGS...]

Runs PAIRS alternating pairs of two benchmark executables on one CPU. Where the host allows it, the CPU's other hardware threads go offline,
every other task is confined to the remaining CPUs, and interrupts move to
CPU 0. Each run gets the label base-<n> or fix-<n>; its console output
goes to OUT_DIR/<label>.txt, and the order and steal time of each run to
OUT_DIR/runs.tsv.

Arguments after "--" go to both executables, with "{label}" replaced by
the run's label, for example for criterion
  -- --bench --save-baseline {label} --warm-up-time 10 --noplot
Each run also gets CRITERION_HOME=OUT_DIR/criterion, BENCH_OUT_DIR=OUT_DIR,
BENCH_LABEL=<label> and every BENCH_* variable of the caller.

Environment:
  TRACE=1   print every command
EOF
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "error: must run as root to take CPUs offline, confine tasks and raise priority" >&2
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
readonly -a EXE_ARGS=("$@")

# negative nice needs root; -10 leaves room for kernel threads
readonly NICE_LEVEL=-10
# interrupts are moved to this CPU, away from the measured one
readonly HOUSEKEEPING_CPU=0
# systemd units holding every task except the benchmark
readonly -a CONFINED_UNITS=(init.scope system.slice user.slice)
readonly BENCH_SLICE=bench.slice

# state undone by restore_host on exit
OFFLINED=()
SHIELDED=0

cd "$(dirname "$0")"

# The last CPU, which runner services use least.
pick_cpu() {
    local count
    count="$(nproc --all)"
    echo $((count > 1 ? count - 1 : 0))
}

# Prints the CPUs of a cpulist such as "2-3" or "1,3", one per line.
expand_cpulist() {
    local part
    local -a parts
    IFS=, read -ra parts <<<"$1"
    for part in "${parts[@]}"; do
        if [[ "$part" == *-* ]]; then
            seq "${part%-*}" "${part#*-}"
        else
            echo "$part"
        fi
    done
}

# Hardware threads sharing a core with the CPU, which would compete with
# the benchmark for the same execution units.
take_siblings_offline() {
    local cpu="$1" list sibling
    list="/sys/devices/system/cpu/cpu${cpu}/topology/thread_siblings_list"
    if [[ ! -r "$list" ]]; then
        echo "smt siblings: topology not exposed"
        return
    fi
    for sibling in $(expand_cpulist "$(<"$list")"); do
        [[ "$sibling" -eq "$cpu" ]] && continue
        if echo 0 >"/sys/devices/system/cpu/cpu${sibling}/online" 2>/dev/null; then
            OFFLINED+=("$sibling")
        fi
    done
    echo "smt siblings of CPU ${cpu}: $(<"$list"), taken offline: ${OFFLINED[*]:-none}"
}

# Online CPUs other than the measured one, as a cpulist.
housekeeping_cpus() {
    local cpu="$1"
    expand_cpulist "$(</sys/devices/system/cpu/online)" | { grep -vx "$cpu" || true; } | paste -sd,
}

# Confines every other task to the housekeeping CPUs through cgroup cpusets,
# leaving the measured CPU to the benchmark slice. Without systemd the
# benchmark is only pinned, and other tasks may still run on its CPU.
shield_cpu() {
    local cpu="$1" housekeeping unit
    housekeeping="$(housekeeping_cpus "$cpu")"
    if ! command -v systemd-run >/dev/null || [[ ! -d /run/systemd/system ]] || [[ -z "$housekeeping" ]]; then
        echo "cpu shield: not available, the benchmark is pinned only"
        return
    fi
    for unit in "${CONFINED_UNITS[@]}"; do
        if ! systemctl set-property --runtime "$unit" AllowedCPUs="$housekeeping"; then
            echo "cpu shield: failed on ${unit}, the benchmark is pinned only"
            unshield_cpu
            return
        fi
    done
    if systemd-run --quiet --scope --slice="$BENCH_SLICE" -p AllowedCPUs="$cpu" true; then
        SHIELDED=1
        echo "cpu shield: other tasks confined to CPUs ${housekeeping}"
    else
        echo "cpu shield: benchmark slice refused, the benchmark is pinned only"
        unshield_cpu
    fi
}

unshield_cpu() {
    local unit
    for unit in "${CONFINED_UNITS[@]}"; do
        systemctl set-property --runtime "$unit" AllowedCPUs= || true
    done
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

    take_siblings_offline "$cpu"
    shield_cpu "$cpu"
}

restore_host() {
    local sibling
    if [[ "$SHIELDED" -eq 1 ]]; then
        unshield_cpu
    fi
    for sibling in "${OFFLINED[@]}"; do
        echo 1 >"/sys/devices/system/cpu/cpu${sibling}/online" || true
    done
    # hand results back to the calling user for the upload step
    if [[ -n "${SUDO_UID-}" ]]; then
        # shellcheck disable=SC2153 # set by sudo together with SUDO_UID
        chown -R "${SUDO_UID}:${SUDO_GID}" "$OUT_DIR"
    fi
}

# Prints "<steal> <total>" ticks of one CPU from /proc/stat.
cpu_ticks() {
    awk -v name="cpu$1" '$1 == name { t = 0; for (i = 2; i <= 9; i++) t += $i; print $9, t }' /proc/stat
}

run_one() {
    local cpu="$1" order="$2" pair="$3" side="$4" exe="$5"
    local label="${side}-${pair}"
    local before after arg name
    local -a launcher=() args=() vars=()
    if [[ "$SHIELDED" -eq 1 ]]; then
        launcher=(systemd-run --quiet --scope --slice="$BENCH_SLICE" -p AllowedCPUs="$cpu" --)
    fi
    for arg in "${EXE_ARGS[@]}"; do
        args+=("${arg//\{label\}/$label}")
    done
    # passed explicitly, as a systemd scope may not keep the environment
    while IFS='=' read -r name _; do
        if [[ "$name" == BENCH_* && "$name" != BENCH_OUT_DIR && "$name" != BENCH_LABEL ]]; then
            vars+=("${name}=${!name}")
        fi
    done < <(env)

    before="$(cpu_ticks "$cpu")"
    "${launcher[@]}" env "${vars[@]}" CRITERION_HOME="$OUT_DIR/criterion" \
        BENCH_OUT_DIR="$OUT_DIR" BENCH_LABEL="$label" \
        nice -n "$NICE_LEVEL" taskset -c "$cpu" "$exe" "${args[@]}" \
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
    lscpu --extended=CPU,CORE,SOCKET,ONLINE
    trap restore_host EXIT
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
    cat "$OUT_DIR/runs.tsv"
}

main "$@"
