#!/usr/bin/env bash
# T2: records a reference trace with a kunai build while mixed_load.sh runs,
# with every event enabled except read, and no rules, so that every event is
# printed. The gzipped trace feeds the rule replay of T3.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 KUNAI OUT_DIR"
    echo "  KUNAI    kunai binary to record with"
    echo "  OUT_DIR  receives trace.json.gz, the configuration and the logs"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root, to load kunai's eBPF programs" >&2
    exit 1
fi

readonly READY_TIMEOUT_S=180
# events wait 100 ms in the reader to be ordered; this leaves room to drain
readonly DRAIN_S=3
# read events of every process would swamp the trace
readonly DISABLED_EVENTS=read
readonly BUFFERED_EVENTS=8192

configure() {
    local kunai=$1 cfg=$2 trace=$3
    "${kunai}" config --dump >"${cfg}.default"
    python3 - "${cfg}.default" "${cfg}" "${trace}" "${DISABLED_EVENTS}" "${BUFFERED_EVENTS}" <<'EOF'
import sys
import yaml

src, dst, trace, disabled, buffered = sys.argv[1:]
c = yaml.safe_load(open(src))
for name, ev in c["events"].items():
    ev["enable"] = name not in disabled.split(",")
c["output"]["path"] = trace
c["max_buffered_events"] = int(buffered)
yaml.safe_dump(c, open(dst, "w"))
EOF
}

wait_ready() {
    local trace=$1 pid=$2 waited=0
    until [[ -s "${trace}" ]]; do
        if ! kill -0 "${pid}" 2>/dev/null; then
            echo "kunai exited before writing events" >&2
            return 1
        fi
        if [[ ${waited} -ge ${READY_TIMEOUT_S} ]]; then
            echo "kunai wrote no event within ${READY_TIMEOUT_S}s" >&2
            return 1
        fi
        sleep 1
        waited=$((waited + 1))
    done
    echo "kunai ready after ${waited}s"
}

main() {
    if [[ $# -ne 2 ]]; then
        usage >&2
        exit 1
    fi
    local kunai out pid
    kunai=$(realpath "$1")
    mkdir -p "$2"
    out=$(realpath "$2")
    cd "$(dirname "$0")"

    local cfg="${out}/kunai.yaml" trace="${out}/trace.json"
    rm -f "${trace}" "${trace}.gz"
    configure "${kunai}" "${cfg}" "${trace}"
    "${kunai}" run -c "${cfg}" 2>"${out}/kunai.log" &
    pid=$!
    wait_ready "${trace}" "${pid}"

    ./mixed_load.sh >"${out}/load.log" 2>&1
    sleep "${DRAIN_S}"
    kill -INT "${pid}"
    wait "${pid}" || true

    ./summarize_trace.py "${trace}"
    gzip "${trace}"
}

main "$@"
