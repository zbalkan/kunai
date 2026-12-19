#!/usr/bin/env bash
# T2: a short mixed load for the reference trace: execs on the host and in a
# mount namespace of their own, file activity, network activity, and a few
# commands the profiling rule sets are written to detect. Every trigger is
# harmless on a disposable CI runner: the services it names do not exist,
# and the files it creates are removed.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0"
    echo "  runs as root on a disposable machine only"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root, for the mount namespace and the system paths" >&2
    exit 1
fi

# HOST_EXECS and NS_EXECS may be raised to record a larger trace
readonly HOST_EXECS=${HOST_EXECS:-200}
readonly NS_EXECS=${NS_EXECS:-100}
readonly FILE_OPS=100
readonly TMPFS_DIR=/dev/shm
# names that match the rule sets' patterns without naming a real unit
readonly DUMMY_AUDIT=auditd-bench-dummy
readonly DUMMY_APPARMOR=apparmor-bench-dummy

WORK=""

cleanup() {
    rm -rf "${WORK}" "${TMPFS_DIR}/bench-true" "${TMPFS_DIR}/bench-cp" \
        /usr/lib/bench-dummy /etc/cron.d/bench-dummy
}

execs() {
    local i
    for ((i = 0; i < HOST_EXECS; i++)); do
        /bin/true
    done
    unshare --mount sh -c "for i in \$(seq ${NS_EXECS}); do /bin/true; done"
}

files() {
    local i
    for ((i = 0; i < FILE_OPS; i++)); do
        head -c 4096 /dev/zero >"${WORK}/f${i}"
        mv "${WORK}/f${i}" "${WORK}/g${i}"
        rm "${WORK}/g${i}"
    done
}

network() {
    getent hosts example.org >/dev/null || true
    curl -s -o /dev/null --max-time 5 https://example.com || true
    ssh -o BatchMode=yes -o ConnectTimeout=2 -o StrictHostKeyChecking=no \
        127.0.0.1 true 2>/dev/null || true
}

# one or more rules of each set match each command below
triggers() {
    systemctl stop "${DUMMY_AUDIT}" 2>/dev/null || true
    systemctl disable "${DUMMY_APPARMOR}" 2>/dev/null || true
    sh -c ': | crontab -l >/dev/null 2>&1' || true
    touch "${WORK}/stamp"
    touch -r /etc/hostname "${WORK}/stamp"
    touch --reference=/etc/hostname "${WORK}/stamp"
    sh -c "cp /bin/true ${WORK}/drop && chmod +x ${WORK}/drop && ${WORK}/drop && rm ${WORK}/drop"
    cp /bin/true "${TMPFS_DIR}/bench-true"
    "${TMPFS_DIR}/bench-true"
    cp /bin/cp "${TMPFS_DIR}/bench-cp"
    "${TMPFS_DIR}/bench-cp" /etc/hostname /usr/lib/bench-dummy
    if [[ -d /etc/cron.d ]]; then
        echo "# bench" >/etc/cron.d/bench-dummy
    fi
    python3 -c 'import os; fd = os.memfd_create("bench"); os.write(fd, open("/bin/true", "rb").read()); os.execv(f"/proc/self/fd/{fd}", ["bench"])' || true
    tar czf "${WORK}/etc.tgz" -C /etc hostname
    id >/dev/null
    uname -a >/dev/null
    base64 /etc/hostname >/dev/null
}

main() {
    WORK=$(mktemp -d)
    trap cleanup EXIT
    cd "$(dirname "$0")"
    execs
    files
    network
    triggers
}

main "$@"
