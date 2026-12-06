#!/usr/bin/env bash
# Runs a command under a RAM watchdog, so a test or benchmark that runs away
# with memory is killed in well under a second instead of filling the Mac's
# RAM. Every justfile recipe that builds, tests or benchmarks runs under it.
#
#   scripts/ram-guard.sh [--floor MIB] [--swap PAGES] -- COMMAND [ARGS...]
#
# Every 0.3 s it checks two things:
#   1. available RAM (free + speculative + inactive + purgeable, the figure
#      `memory_pressure` reports) below --floor MiB (default 3072);
#   2. a swap storm: more than --swap pages (default 20000, about 0.3 GiB)
#      paged out in one interval.
# When either fires, it SIGKILLs the command's whole process group, then
# every container labelled `tss`: killing `docker run` on the Mac leaves its
# container running in Docker's VM. It then exits with 42. Otherwise it
# exits with the command's own status. Each trigger is logged to
# target/ram-guard.log.
set -uo pipefail

floor=3072
swap=20000
while [[ $# -gt 0 && $1 != -- ]]; do
    case $1 in
        --floor) floor=${2:?--floor needs MiB}; shift ;;
        --swap) swap=${2:?--swap needs pages}; shift ;;
        *) echo "ram-guard: unknown option $1" >&2; exit 2 ;;
    esac
    shift
done
[[ ${1:-} == -- ]] || { echo "usage: ram-guard.sh [--floor MIB] [--swap PAGES] -- COMMAND..." >&2; exit 2; }
shift
[[ $# -gt 0 ]] || { echo "ram-guard: no command given" >&2; exit 2; }

log=$(cd "$(dirname "$0")/.." && pwd -P)/target/ram-guard.log
mkdir -p "$(dirname "$log")"
note() { echo "[ram-guard $(date +%H:%M:%S)] $*" | tee -a "$log" >&2; }

# Prints available RAM in MiB, and pages paged out since boot.
if [[ $(uname -s) == Darwin ]]; then
    page=$(sysctl -n hw.pagesize)
    sample() {
        vm_stat | awk -v pg="$page" '
            /Pages free/        {gsub("[^0-9]","",$3); f=$3}
            /Pages speculative/ {gsub("[^0-9]","",$3); s=$3}
            /Pages inactive/    {gsub("[^0-9]","",$3); i=$3}
            /Pages purgeable/   {gsub("[^0-9]","",$3); p=$3}
            /Pageouts/          {gsub("[^0-9]","",$NF); o=$NF}
            END {print int((f+s+i+p)*pg/1048576), o}'
    }
else
    sample() { echo "$(awk '/MemAvailable/ {print int($2/1024)}' /proc/meminfo) $(awk '/pswpout/ {print $2}' /proc/vmstat)"; }
fi

# The command gets a process group of its own, so killing it kills
# everything it started.
set -m
"$@" &
child=$!
set +m

what=$*
# stop STATUS WHY: kills the command and tss's containers, and exits.
stop() {
    note "$2: killing $what"
    kill -9 -- "-$child" 2>/dev/null
    if command -v docker >/dev/null; then
        local containers
        containers=$(docker ps -q --filter label=tss 2>/dev/null)
        # shellcheck disable=SC2086 # one id per word
        [[ -n $containers ]] && docker kill $containers >/dev/null 2>&1
    fi
    exit "$1"
}
trap 'stop 130 "interrupted"' INT TERM

read -r _ before < <(sample)
while kill -0 "$child" 2>/dev/null; do
    read -r mib now < <(sample)
    if [[ -n $mib && $mib -lt $floor ]]; then
        stop 42 "TRIGGER: available RAM ${mib} MiB is under ${floor} MiB"
    fi
    if [[ -n $now && -n $before && $((now - before)) -gt $swap ]]; then
        stop 42 "TRIGGER: $((now - before)) pages paged out in 0.3 s, over ${swap}"
    fi
    before=$now
    sleep 0.3
done
wait "$child"
