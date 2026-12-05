#!/usr/bin/env bash
# Measures peak resident memory on a fixture tree (plan, section 12.8): what a
# tool needs while it holds the whole tree, as tss does. For now that is ncdu
# browsing it interactively; tss joins in phase 3. Three runs each, after one
# that warms the cache.
#
#   scripts/peak-mem.sh FIXTURE_PATH [--label NAME]
#
# Appends to target/bench/OS-LABEL-memory.csv; LABEL is the tree's folder name
# unless given.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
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
measure() { python3 -I scripts/lib/peak_rss_interactive.py 3600 "Total disk usage" ncdu -t 8 "$tree"; }
measure >/dev/null
for _ in 1 2 3; do
    echo "ncdu,$version,$label,$(measure)" | tee -a "$out"
done
