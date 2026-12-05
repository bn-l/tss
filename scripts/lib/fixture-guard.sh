# shellcheck shell=bash
# Sourced by every script that runs tss or another disk tool (plan, section 2.2).
#
#   fixture=$(require_fixture PATH)
#
# Fails with status 2 unless PATH resolves, through any symbolic links, to
# somewhere inside this repo's fixtures/ folder, and fixtures/ holds the
# marker `cargo xtask fixture` writes. Prints the resolved path.

require_fixture() {
    local repo fixtures resolved
    repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
    fixtures="$repo/fixtures"
    if [[ $# -ne 1 || -z $1 ]]; then
        echo "refusing to run: give a path inside $fixtures" >&2
        exit 2
    fi
    if [[ ! -f $fixtures/.tss-fixture ]]; then
        echo "refusing to run: $fixtures has no .tss-fixture marker; make it with \`cargo xtask fixture\`" >&2
        exit 2
    fi
    fixtures=$(realpath "$fixtures")
    # GNU realpath resolves a path whose last part doesn't exist, so check
    # first; -e also refuses a link to nothing.
    if [[ ! -e $1 ]] || ! resolved=$(realpath "$1" 2>/dev/null); then
        echo "refusing to run on $1: it doesn't exist" >&2
        exit 2
    fi
    if [[ $resolved != "$fixtures"/* ]]; then
        echo "refusing to run on $1: disk tools run only on paths inside $fixtures" >&2
        exit 2
    fi
    echo "$resolved"
}
