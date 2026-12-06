#!/usr/bin/env bash
# Compares tss's duplicate finder with fclones on one fixture tree (plan,
# sections 12.2 and 13, phase 6): wall-clock time with hyperfine, the tools
# taking turns round by round as in scripts/bench.sh, then the bytes each
# reads from the tree's files, counted with strace.
#
#   scripts/bench-dupes.sh FIXTURE_PATH [--runs N] [--label NAME]
#
# Both look at every file of 1 MiB or more, hidden ones too, and treat hard
# links as one file. tss starts with an empty hash cache each time, so it
# reads what it would the first time. Writes target/bench/OS-dupes-LABEL.json
# and .md.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
shift
runs=5
label=$(basename "$tree")
while [[ $# -gt 0 ]]; do
    case $1 in
        --runs) runs=${2:?--runs needs a number}; shift ;;
        --label) label=${2:?--label needs a name}; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
cd "$(dirname "$0")/.."
command -v fclones >/dev/null || { echo "fclones isn't installed" >&2; exit 2; }

cache=$tss_state/dupes-cache
tss_cmd=$(printf '%q ' env "TSS_CACHE_DIR=$cache" "$tss" --duplicates --format json --progress none "$tree")
fclones_cmd=$(printf '%q ' fclones group --min 1048576 --hidden --no-ignore "$tree")

os=$(uname -s | tr '[:upper:]' '[:lower:]')
out=target/bench/$os-dupes-$label
mkdir -p target/bench
round=$out.round.json
next=$out.next.json
echo '{"results": []}' >"$out.json"
for i in $(seq "$runs"); do
    echo "round $i of $runs" >&2
    first=()
    [[ $i == 1 ]] && first=(--warmup 1)
    # Each tool its own preparation: tss's emptied cache; nothing for fclones.
    # Fixtures hold unreadable folders on purpose, so tss ends with a
    # non-zero status; that isn't a failed run.
    hyperfine --style basic --runs 1 --ignore-failure ${first[@]+"${first[@]}"} \
        --metrics "time_wall_clock,time_user,time_system,memory_peak_resident" \
        --prepare "rm -rf $(printf '%q' "$cache")" --command-name tss "$tss_cmd" \
        --prepare "true" --command-name fclones "$fclones_cmd" \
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
    rm -rf "$cache"
    tss_bytes=$(read_bytes env "TSS_CACHE_DIR=$cache" "$tss" --duplicates --format json --progress none "$tree")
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
echo "$out.md"
