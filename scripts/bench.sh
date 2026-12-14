#!/usr/bin/env bash
# Times disk tools scanning one fixture tree with hyperfine (plan, section 12.8):
# wall-clock, user and system time, and peak memory. Warm by default: each
# timed run comes straight after an untimed run of the same tool, as when a
# tree is scanned again. Each tool runs as dfdu's published benchmarks run
# it: scan, print the total, keep nothing else; tss runs a second time as
# tss-tree, keeping the whole tree as its interface does.
#
#   scripts/bench.sh FIXTURE_PATH [--cold] [--runs N] [--label NAME] [--only TOOL,...]
#
# Writes target/bench/OS-LABEL[-cold].json and .md; LABEL is the tree's folder
# name unless given. --only times just the tools named, such as tss,ncdu.
# --cold empties the file cache before every run: on Linux as root, or
# through sudo; on macOS with `sudo purge`, which asks for your password; on
# Windows with Sysinternals' RAMMap, its path in RAMMAP, as an administrator.
# On Windows it runs in Git's bash, as GitHub Actions runs it.
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
shift
cold=0
runs=10
only=
label=$(basename "$tree")
while [[ $# -gt 0 ]]; do
    case $1 in
        --cold) cold=1 ;;
        --runs) runs=${2:?--runs needs a number}; shift ;;
        --label) label=${2:?--label needs a name}; shift ;;
        --only) only=,${2:?--only needs tool names},; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
cd "$(dirname "$0")/.."

os=$(uname -s | tr '[:upper:]' '[:lower:]')
metrics=time_wall_clock,time_user,time_system,memory_peak_resident
case $os in
    mingw* | msys* | cygwin*)
        os=windows
        # The tools are Windows programs, run without a shell: they take
        # Windows paths, not the ones Git's bash shows. cygpath adds the
        # .exe itself.
        tree=$(cygpath -m "$tree")
        tss=$(cygpath -m "$tss")
        [[ $tss == *.exe ]] || tss+=.exe
        # hyperfine can't measure peak memory on Windows: see below.
        metrics=time_wall_clock,time_user,time_system
        if [[ $cold == 1 && ! -x ${RAMMAP:-} ]]; then
            echo "--cold on Windows needs RAMMap: its path in RAMMAP" >&2
            exit 2
        fi
        ;;
esac

names=()
commands=()
# add NAME PROGRAM ARGS...: benchmark PROGRAM ARGS TREE, if PROGRAM is installed.
add() {
    local name=$1 program=$2
    shift 2
    if [[ -n $only && $only != *",$name,"* ]]; then
        return
    fi
    if ! command -v "$program" >/dev/null; then
        echo "skipping $name: $program isn't installed" >&2
        return
    fi
    names+=("$name")
    commands+=("$(printf '%q ' "$program" "$@" "$tree")")
}
add tss "$tss" -s
# The tree kept whole, as the interface keeps it, only the top printed.
add tss-tree "$tss" -n -d 0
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

out=target/bench/$os-$label
# Fixtures hold unreadable folders on purpose, so tools finish with a total
# and a non-zero status (du's 1, dfdu's 3); that isn't a failed run.
args=(--ignore-failure --metrics "$metrics" --style basic)
if [[ $cold == 1 ]]; then
    out+=-cold
    # hyperfine 2 runs commands without a shell unless asked, and these
    # need one; asking costs every tool the same, and hyperfine subtracts it.
    # Windows's needs none: there, `bash` is Windows's own, for its Linux
    # subsystem, which a runner hasn't got.
    [[ $os == windows ]] || args+=(--shell=bash)
    if [[ $os == darwin ]]; then
        # The password now, not inside a run where nothing can ask for it.
        sudo -v
        args+=(--prepare "sync && sudo purge")
    elif [[ $os == windows ]]; then
        # Every process's pages, then the cache's: the modified pages
        # written out and the standby list, which holds what was read.
        rammap=$(cygpath -m "$RAMMAP")
        args+=(--prepare "powershell -NoProfile -Command \"foreach (\$e in '-Ew', '-Es', '-Em', '-Et') { Start-Process '$rammap' -ArgumentList '-accepteula', \$e -Wait }\"")
    elif [[ $EUID == 0 ]]; then
        args+=(--prepare "sync && echo 3 > /proc/sys/vm/drop_caches")
    else
        args+=(--prepare "sync && echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null")
    fi
else
    # Every round, not just the first: once the other tools have scanned a
    # tree larger than the cache holds, a tool's own last run is gone, and
    # its timed run would start part cold. hyperfine runs a command's
    # warm-up just before that command's timed run.
    args+=(--warmup 1)
fi
mkdir -p target/bench
# The tools take turns (plan, section 14): each round runs every tool once,
# so whatever else changes on the machine, such as the page cache or another
# program waking, falls on every tool alike. In blocks, one tool's ten runs
# could all land in a slow minute. Each round starts one tool further on,
# so no tool always runs first, after the last tool's long run. Each
# round's runs join the ones before, by tool, in the first round's order.
round=$out.round.json
next=$out.next.json
echo '{"results": []}' >"$out.json"
for i in $(seq "$runs"); do
    echo "round $i of $runs" >&2
    turns=()
    for j in "${!names[@]}"; do
        k=$(((i - 1 + j) % ${#names[@]}))
        turns+=(--command-name "${names[$k]}" "${commands[$k]}")
    done
    hyperfine "${args[@]}" "${turns[@]}" --runs 1 --export-json "$round"
    jq -s '.[0].results as $all | .[1].results as $new
        | ($all + $new | reduce .[].name as $n ([]; if index([$n]) then . else . + [$n] end)) as $order
        | {results: [$order[] as $name
            | $new[] | select(.name == $name)
            | . + {measurements: ((first($all[] | select(.name == $name) | .measurements) // []) + .measurements)}
            | del(.summary)]}' \
        "$out.json" "$round" >"$next"
    cp "$next" "$out.json"
done
if [[ $os == windows ]]; then
    # hyperfine can't measure peak memory on Windows, so each tool runs once
    # more, under xtask's peak-memory, which reads the peak working set
    # Windows keeps for a process; each of the tool's runs is given it. A
    # scan holds about as much from a cold cache as from a warm one.
    cargo build --release --quiet --locked -p xtask
    for i in "${!names[@]}"; do
        # The command as its words again: `add` quoted each for hyperfine.
        words=()
        eval "words=(${commands[$i]})"
        peak=$(target/release/xtask.exe peak-memory -- "${words[@]}")
        jq --arg name "${names[$i]}" --argjson peak "$peak" \
            '(.results[] | select(.name == $name) | .measurements[]) += {memory_peak_resident: {value: $peak, unit: "byte"}}' \
            "$out.json" >"$next"
        cp "$next" "$out.json"
    done
fi
cargo run --release --quiet --locked -p xtask -- bench-table "$out.json" | tee "$out.md"
echo "$out.json"
