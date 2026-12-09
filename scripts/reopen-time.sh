#!/usr/bin/env bash
# Times reopening a fixture from the scan cache (PLAN_scan-cache-and-keys.md;
# PLAN_responsive-interface.md, 9), on macOS, the one system tss keeps a scan
# on. A fresh scan (--refresh) saves one and gives the time to compare with;
# then, each run, a file is added in each of five folders and tss is opened
# again, quit once its log says it has caught up. Each time is read from
# tss's log, from its first line: when the snapshot was loaded, and when
# catching up ended, with how many folders it read. The files added go to
# the Trash at the end.
#
#   scripts/reopen-time.sh FIXTURE_PATH [--runs N]
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
shift
runs=3
if [[ ${1:-} == --runs ]]; then
    runs=${2:?--runs needs a number}
fi
if [[ $(uname -s) != Darwin ]]; then
    echo "the scan cache is kept on macOS alone" >&2
    exit 1
fi
cd "$(dirname "$0")/.."

# tss in a pseudo-terminal until its log holds $1; the rest are its arguments.
run() {
    local until=$1
    shift
    : >"$TSS_LOG"
    python3 -I scripts/lib/peak_rss.py 600 "log:$TSS_LOG:$until" "$tss" "$@" "$tree" >/dev/null
}

# Seconds from the log's first line to the first line holding each of the
# arguments, and the fields of the last one's line.
since_start() {
    python3 -I - "$TSS_LOG" "$@" <<'EOF'
import datetime, sys
lines = open(sys.argv[1]).read().splitlines()
at = lambda line: datetime.datetime.fromisoformat(line.split()[0].replace("Z", "+00:00"))
start = at(lines[0])
found = [next(l for l in lines if what in l) for what in sys.argv[2:]]
spans = ", ".join(f"{w}: {(at(l) - start).total_seconds():.3f} s" for w, l in zip(sys.argv[2:], found))
print(f"{spans} ({' '.join(p for p in found[-1].split() if '=' in p)})")
EOF
}

run "the scan finished" --refresh
echo "a fresh scan: $(since_start "the scan finished")"
folders=()
while IFS= read -r d; do folders+=("$d"); done < <(find "$tree" -mindepth 1 -maxdepth 1 -type d | sort | head -5)
added=()
for ((r = 1; r <= runs; r++)); do
    for d in "${folders[@]}"; do
        head -c 1024 /dev/urandom >"$d/.tss-reopen-$r"
        added+=("$d/.tss-reopen-$r")
    done
    # macOS takes about a second to put a change in its history.
    sleep 2
    run "caught up with the changes since the snapshot"
    echo "reopened, run $r: $(since_start "scan cache hit" "caught up with the changes since the snapshot")"
done
trash "${added[@]}"
