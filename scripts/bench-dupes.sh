#!/usr/bin/env bash
# Compares tss's duplicate finder with fclones on one fixture tree (plan,
# sections 12.2 and 13, phase 6): wall-clock time with hyperfine, the tools
# taking turns round by round as in scripts/bench.sh, then the bytes each
# reads from the tree's files, counted with strace.
#
#   scripts/bench-dupes.sh FIXTURE_PATH [--cold] [--runs N] [--label NAME]
#
# Both look at every file of 1 MiB or more, hidden ones too, and treat hard
# links as one file. tss starts with an empty hash cache each time, a new
# folder each run, so it reads what it would the first time. --cold empties
# the page cache before every run: as root on Linux; on macOS with
# `sudo purge`, which asks for your password. Writes
# target/bench/OS-dupes-LABEL[-cold].json and .md.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
shift
runs=5
cold=0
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
command -v fclones >/dev/null || { echo "fclones isn't installed" >&2; exit 2; }

# Each run's hash cache: a new folder in this one, emptied at the end.
caches=$tss_state/dupes-caches
mkdir -p "$caches"
tss_args=$(printf '%q ' "$tss" --duplicates --format json --progress none "$tree")
tss_cmd="env TSS_CACHE_DIR=\"\$(mktemp -d $(printf '%q' "$caches")/run.XXXXXX)\" $tss_args"
fclones_cmd=$(printf '%q ' fclones group --min 1048576 --hidden --no-ignore "$tree")

os=$(uname -s | tr '[:upper:]' '[:lower:]')
out=target/bench/$os-dupes-$label
prepare=true
if [[ $cold == 1 ]]; then
    out+=-cold
    case $os in
        darwin) sudo -v; prepare="sync && sudo purge" ;;
        *) prepare="sync && echo 3 > /proc/sys/vm/drop_caches" ;;
    esac
fi
mkdir -p target/bench
round=$out.round.json
next=$out.next.json
echo '{"results": []}' >"$out.json"
for i in $(seq "$runs"); do
    echo "round $i of $runs" >&2
    first=()
    [[ $i == 1 ]] && first=(--warmup 1)
    # Fixtures hold unreadable folders on purpose, so tss ends with a
    # non-zero status; that isn't a failed run. A shell, as hyperfine 2 runs
    # commands without one unless asked: tss's makes its cache folder, and
    # --cold's empties the page cache. hyperfine subtracts its cost.
    hyperfine --shell=bash --style basic --runs 1 --ignore-failure ${first[@]+"${first[@]}"} \
        --metrics "time_wall_clock,time_user,time_system,memory_peak_resident" \
        --prepare "$prepare" --command-name tss "$tss_cmd" \
        --prepare "$prepare" --command-name fclones "$fclones_cmd" \
        --export-json "$round"
    jq -s '.[0].results as $all | .[1].results as $new
        | {results: [range($new | length) as $t
            | $new[$t] + {measurements: (($all[$t].measurements // []) + $new[$t].measurements)}
            | del(.summary)]}' \
        "$out.json" "$round" >"$next"
    cp "$next" "$out.json"
done
cargo run --release --quiet --locked -p xtask -- bench-table "$out.json" | tee "$out.md"

# Bytes read from files under the tree, every read call of the tool and its
# threads, by strace's paths of the descriptors read. One trace a thread
# (-ff): in one, a call two threads make at once is split over two lines,
# and only the first names the file.
read_bytes() {
    local traces
    traces=$(mktemp -d)
    strace -ff -qq -y -s 0 -e trace=read,pread64,readv,preadv,preadv2 -o "$traces/t" "$@" >/dev/null 2>&1 || true
    awk -v tree="<$tree/" 'index($0, tree) && match($0, / = [0-9]+$/) { sum += substr($0, RSTART + 3) } END { printf "%d\n", sum }' "$traces"/t.*
    rm -rf "$traces"
}
if command -v strace >/dev/null; then
    tss_bytes=$(read_bytes env "TSS_CACHE_DIR=$(mktemp -d "$caches/run.XXXXXX")" "$tss" --duplicates --format json --progress none "$tree")
    fclones_bytes=$(read_bytes fclones group --min 1048576 --hidden --no-ignore "$tree")
    {
        echo
        echo "| Tool | Bytes read from the tree |"
        echo "|---|---:|"
        echo "| tss | $tss_bytes |"
        echo "| fclones | $fclones_bytes |"
    } | tee -a "$out.md"
else
    echo "strace isn't installed: bytes read not counted" >&2
fi
if command -v trash >/dev/null; then trash "$caches"; else rm -rf "$caches"; fi
echo "$out.md"
