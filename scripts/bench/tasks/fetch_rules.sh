#!/usr/bin/env bash
# Fetches the public rule sets used for profiling at pinned commits, so that
# every run uses the same rules without copying them into this branch.

set -o errexit
set -o nounset
set -o pipefail
if [[ "${TRACE-0}" == "1" ]]; then
    set -o xtrace
fi

usage() {
    echo "usage: $0 OUT_DIR"
    echo "  OUT_DIR  receives digisquad/ and community/ checkouts"
}

if [[ "${1-}" =~ ^-*h(elp)?$ ]]; then
    usage
    exit 0
fi

readonly DIGISQUAD_URL=https://github.com/digisquad-repo/kunai-rules
readonly DIGISQUAD_SHA=4af9bff
readonly COMMUNITY_URL=https://github.com/kunai-project/community-rules
readonly COMMUNITY_SHA=9a2e164

# GitHub serves a commit by its full id only, so the short id is resolved
# against the default branch first
fetch() {
    local url=$1 sha=$2 dir=$3
    git init -q "${dir}"
    git -C "${dir}" remote add origin "${url}"
    git -C "${dir}" fetch -q --depth 50 origin HEAD
    git -C "${dir}" checkout -q "$(git -C "${dir}" rev-parse "${sha}")"
    echo "$(basename "${dir}") ${url} $(git -C "${dir}" rev-parse HEAD)"
}

main() {
    if [[ $# -ne 1 ]]; then
        usage >&2
        exit 1
    fi
    local out
    mkdir -p "$1"
    out=$(realpath "$1")
    cd "$(dirname "$0")"
    fetch "${DIGISQUAD_URL}" "${DIGISQUAD_SHA}" "${out}/digisquad"
    fetch "${COMMUNITY_URL}" "${COMMUNITY_SHA}" "${out}/community"
}

main "$@"
