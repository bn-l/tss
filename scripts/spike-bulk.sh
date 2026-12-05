#!/usr/bin/env bash
# The phase 2 getattrlistbulk spike (plan, section 13), on macOS: reads a
# fixture tree at each thread count and buffer size, three times each, warm,
# then once more asking for every file's private size.
#
#   scripts/spike-bulk.sh FIXTURE_PATH
#
# Writes target/bench/spike-bulk.csv.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
cd "$(dirname "$0")/.."

cargo build --release --quiet -p tss-sys --example bulk_spike
spike=target/release/examples/bulk_spike
out=target/bench/spike-bulk.csv
mkdir -p target/bench
# One read first, so every run after it finds the tree in the cache.
"$spike" "$tree" 8 128 >/dev/null
echo "threads,buffer_kib,private_size,entries,seconds,entries_per_second,files,files_with_private_size,unreadable" >"$out"
for threads in 1 2 4 6 8 10 12 16; do
    for kib in 32 64 128 256; do
        for _ in 1 2 3; do
            "$spike" "$tree" "$threads" "$kib" | tee -a "$out"
        done
    done
done
for _ in 1 2 3; do
    "$spike" "$tree" 8 128 --private-size | tee -a "$out"
done
echo "$out"
