#!/usr/bin/env bash
# Measures peak resident memory on a fixture tree (plan, section 12.8): what a
# tool needs while it holds the whole tree. Both browse it interactively:
# each is quit once its scan has finished, ncdu when its footer shows, tss
# when its log says so. Three runs each, after one that warms the cache.
# tss is measured three ways: keeping no scan (--no-cache); saving one, as
# the first look at a folder does (--refresh); and opening the one saved and
# catching up with what changed since, as every look after does on macOS
# (elsewhere tss keeps no scan, so only the first is measured there).
#
#   scripts/peak-mem.sh FIXTURE_PATH [--label NAME]
#
# Appends to target/bench/OS-LABEL-memory.csv; LABEL is the tree's folder name
# unless given.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
shift
label=$(basename "$tree")
if [[ ${1:-} == --label ]]; then
    label=${2:?--label needs a name}
fi
cd "$(dirname "$0")/.."

os=$(uname -s | tr '[:upper:]' '[:lower:]')
out=target/bench/$os-$label-memory.csv
mkdir -p target/bench
[[ -f $out ]] || echo "tool,version,tree,peak_rss_bytes" >"$out"
version=$(ncdu --version)
# ncdu shows its browser, with this footer, once the scan is done.
measure() { python3 -I scripts/lib/peak_rss.py 3600 "Total disk usage" ncdu -t 8 "$tree"; }
measure >/dev/null
for _ in 1 2 3; do
    echo "ncdu,$version,$label,$(measure)" | tee -a "$out"
done

version=$("$tss" --version)
hows=(--no-cache --refresh "")
[[ $os == darwin ]] || hows=("")
for how in "${hows[@]}"; do
    args=()
    [[ -n $how ]] && args=("$how")
    # Reopening ends once caught up with what changed, not with a scan.
    done_when="the scan finished"
    [[ $os == darwin && -z $how ]] && done_when="caught up with the changes since the snapshot"
    for _ in 1 2 3; do
        : >"$TSS_LOG"
        peak=$(python3 -I scripts/lib/peak_rss.py 3600 "log:$TSS_LOG:$done_when" "$tss" "${args[@]}" "$tree")
        echo "tss${how:+ $how},$version,$label,$peak" | tee -a "$out"
    done
done
