#!/usr/bin/env bash
# Boots one Ubuntu mainline kernel in QEMU with bench-e2e as init, and the
# kunai builds of DIST in the initramfs, then keeps the BENCH lines.
#
# The kernel lookup follows scripts/ci/test_kernel.sh. KVM is used when
# /dev/kvm is usable and the guest has the host's architecture.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 ARCH KERNEL DIST PLAN OUT_DIR"
    echo "  ARCH     x86_64 or aarch64"
    echo "  KERNEL   major.minor, e.g. 6.1"
    echo "  DIST     directory with bench-e2e and kunai-<label> builds"
    echo "  PLAN     plan for the guest, see kunai/src/tests/bench_e2e.rs"
    echo "  OUT_DIR  console log and BENCH lines are written there"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

if [[ "$(id -u)" -ne 0 ]]; then
    echo "must run as root (KVM access, kernel cache)" >&2
    exit 1
fi

readonly MAINLINE=https://kernel.ubuntu.com/mainline
# relative to the repository root, as scripts/ci/test_kernel.sh caches it
readonly CACHE_ROOT=cache/vmlinuz
readonly GUEST_MEM=4G
# two for kunai, two for the load and one for the harness, see the plans
readonly GUEST_CPUS=5
readonly BOOT_TIMEOUT=6h

find_image() {
    local arch=$1 kernel=$2 version image
    while read -r version; do
        image=$(curl -sL "${MAINLINE}/${version}/${arch}/" |
            grep -oP 'linux-image-unsigned-.*?-generic.*?\.deb' |
            grep "${arch}.deb" | grep -F "linux-image-unsigned-${kernel}" | tail -n 1 || true)
        if [[ -n "${image}" ]]; then
            echo "${version} ${image}"
            return
        fi
    done < <(curl -s "${MAINLINE}/" | grep -oP 'href="v\d+\.\d+(\.\d+)?/"' |
        cut -d '"' -f 2 | tr -d '/' | sort -rV | grep -E "v${kernel}($|\.)")
    echo "no image found for kernel ${kernel}" >&2
    return 1
}

fetch_kernel() {
    local arch=$1 kernel=$2 tmp=$3 version image cache_dir
    read -r version image < <(find_image "${arch}" "${kernel}")
    cache_dir="${CACHE_ROOT}/${arch}/ubuntu/${image}"
    if [[ ! -d "${cache_dir}" ]]; then
        curl -sf -o "${tmp}/${image}" "${MAINLINE}/${version}/${arch}/${image}"
        dpkg --fsys-tarfile "${tmp}/${image}" | tar -C "${tmp}" --wildcards --extract "./boot/*vmlinuz*"
        mkdir -p "${cache_dir}"
        mv "${tmp}"/boot/vmlinuz* "${cache_dir}"
    fi
    echo "${cache_dir}"/vmlinuz*
}

# recent arm64 kernels are zstd EFI zboot images QEMU cannot load
unpack_zboot() {
    local image=$1 tmp=$2 offset size
    if [[ $(head -c 8 "${image}" | tail -c 4) == "zimg" && $(tail -c +25 "${image}" | head -c 4) == "zstd" ]]; then
        offset=$(od -An -t u4 -j 8 -N 4 "${image}")
        size=$(od -An -t u4 -j 12 -N 4 "${image}")
        tail -c +$((offset + 1)) "${image}" | head -c "${size}" | zstd -dc >"${tmp}/Image"
        echo "${tmp}/Image"
    else
        echo "${image}"
    fi
}

make_initramfs() {
    local dist=$1 plan=$2 tmp=$3
    local root="${tmp}/root"
    mkdir -p "${root}/builds"
    cp "${dist}/bench-e2e" "${root}/init"
    cp "${dist}"/kunai-* "${root}/builds/"
    cp "${plan}" "${root}/plan.json"
    chmod +x "${root}/init" "${root}"/builds/*
    (cd "${root}" && find . | cpio --quiet -o -H newc | gzip -1) >"${tmp}/initramfs.img"
    echo "${tmp}/initramfs.img"
}

main() {
    if [[ $# -ne 5 ]]; then
        usage >&2
        exit 1
    fi
    local arch=$1 kernel=$2 dist plan out tmp deb_arch image initramfs log
    dist=$(realpath "$3")
    plan=$(realpath "$4")
    mkdir -p "$5"
    out=$(realpath "$5")
    # arguments are resolved first, as they may be relative to the caller
    cd "$(dirname "$0")/../../.."
    tmp=$(mktemp -d)
    # expanded now: tmp is local and gone when the trap runs
    # shellcheck disable=SC2064
    trap "rm -rf '${tmp}'" EXIT

    case "${arch}" in
    x86_64) deb_arch=amd64 ;;
    aarch64) deb_arch=arm64 ;;
    *)
        echo "unsupported architecture ${arch}" >&2
        exit 1
        ;;
    esac

    image=$(fetch_kernel "${deb_arch}" "${kernel}" "${tmp}")
    initramfs=$(make_initramfs "${dist}" "${plan}" "${tmp}")
    log="${out}/console-${arch}-${kernel}.log"

    local qemu=(-smp "${GUEST_CPUS}" -m "${GUEST_MEM}" -initrd "${initramfs}" -nographic -no-reboot)
    local accel=tcg
    if [[ -w /dev/kvm && "${arch}" == "$(uname -m)" ]]; then
        accel=kvm
        qemu+=(-accel kvm -cpu host)
    fi
    echo "kernel=${kernel} arch=${arch} accel=${accel}" | tee "${out}/accel-${arch}-${kernel}.txt"

    if [[ "${arch}" == "x86_64" ]]; then
        timeout "${BOOT_TIMEOUT}" qemu-system-x86_64 "${qemu[@]}" -kernel "${image}" \
            -append "lsm=bpf console=ttyS0 quiet loglevel=1" | tee "${log}"
    else
        # older arm64 kernels only boot on cortex-a57 under TCG
        if [[ "${accel}" == "tcg" ]]; then
            qemu+=(-cpu cortex-a57)
        fi
        timeout "${BOOT_TIMEOUT}" qemu-system-aarch64 -M virt "${qemu[@]}" \
            -kernel "$(unpack_zboot "${image}" "${tmp}")" -append "lsm=bpf quiet loglevel=1" | tee "${log}"
    fi

    tr -d '\r' <"${log}" | grep -E '^BENCH ' >"${out}/bench-${arch}-${kernel}.jsonl" || true
    if ! grep -q '^BENCH-DONE' <(tr -d '\r' <"${log}"); then
        echo "guest did not finish the plan" >&2
        exit 1
    fi
}

main "$@"
