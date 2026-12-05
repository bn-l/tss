#!/usr/bin/env bash
# Times disk tools scanning one fixture tree with hyperfine (plan, section 12.8):
# wall-clock, user and system time, and peak memory. Warm by default: two
# runs first fill the cache. Each tool runs as dfdu's published benchmarks run
# it: scan, print the total, keep nothing else.
#
#   scripts/bench.sh FIXTURE_PATH [--cold] [--runs N] [--label NAME]
#
# Writes target/bench/OS-LABEL[-cold].json and .md; LABEL is the tree's folder
# name unless given. --cold drops the page cache before every run: as root on
# Linux; on macOS with `sudo purge`, which asks for your password.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
shift
cold=0
runs=10
label=$(basename "$tree")
while [[ $# -gt 0 ]]; do
    case $1 in
        --cold) cold=1 ;;
        --runs) runs=${2:?--runs needs a number}; shift ;;
        --label) label=${2:?--label needs a name}; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
cd "$(dirname "$0")/.."

names=()
commands=()
# add NAME PROGRAM ARGS...: benchmark PROGRAM ARGS TREE, if PROGRAM is installed.
add() {
    local name=$1 program=$2
    shift 2
    if ! command -v "$program" >/dev/null; then
        echo "skipping $name: $program isn't installed" >&2
        return
    fi
    names+=("$name")
    commands+=("$(printf '%q ' "$program" "$@" "$tree")")
}
add dfdu dfdu scan --bytes --no-history
add dua dua aggregate
# Homebrew installs gdu as gdu-go, beside coreutils' gdu.
add gdu "$(command -v gdu-go || echo gdu)" -n -p -s
add dust dust -d 0
if [[ $(ncdu --version 2>/dev/null) == "ncdu 2."* ]]; then
    add ncdu ncdu -t 8 -0 -o /dev/null
else
    add ncdu ncdu -0 -o /dev/null
fi
add diskus diskus
add du du -s

os=$(uname -s | tr '[:upper:]' '[:lower:]')
out=target/bench/$os-$label
# Fixtures hold unreadable folders on purpose, so tools finish with a total
# and a non-zero status (du's 1, dfdu's 3); that isn't a failed run.
args=(--runs "$runs" --ignore-failure --metrics "time_wall_clock,time_user,time_system,memory_peak_resident" --style basic)
if [[ $cold == 1 ]]; then
    out+=-cold
    if [[ $os == darwin ]]; then
        args+=(--prepare "sync && sudo purge")
    else
        args+=(--prepare "sync && echo 3 > /proc/sys/vm/drop_caches")
    fi
else
    args+=(--warmup 2)
fi
mkdir -p target/bench
for i in "${!names[@]}"; do
    args+=(--command-name "${names[$i]}" "${commands[$i]}")
done
hyperfine "${args[@]}" --export-json "$out.json" --export-markdown "$out.md"
echo "$out.json"
