#!/usr/bin/env bash
# Records tss's interface on a fixture in a pseudo-terminal, with scripted
# keys, for reviewing the look (plan, section 12.3): target/shots/NAME.cast,
# NAME.gif and its last frame, NAME.png.
#
#   scripts/shot.sh NAME FIXTURE_PATH [--size COLSxROWS] [--script STEPS] [tss args...]
#
# STEPS are `wait:S` and `key:NAME`, such as "wait:3 key:Down key:Enter".
# Example: scripts/shot.sh tree fixtures/small --size 160x44 --script "wait:4"
set -euo pipefail
name=${1:?usage: scripts/shot.sh NAME FIXTURE_PATH [--size COLSxROWS] [--script STEPS] [tss args...]}
shift
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
fixture=$(require_fixture "${1:-}")
shift
size=160x44
steps="wait:4"
args=()
while [[ $# -gt 0 ]]; do
    case $1 in
        --size) size=${2:?--size needs COLSxROWS}; shift ;;
        --script) steps=${2:?--script needs steps}; shift ;;
        *) args+=("$1") ;;
    esac
    shift
done
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
out=$tss_repo/target/shots
mkdir -p "$out"
uv run --no-project python "$tss_repo/scripts/lib/pty_record.py" "$out/$name.cast" "$size" "$steps" -- \
    "$tss" ${args[@]+"${args[@]}"} "$fixture" || true
agg --font-size "${SHOT_FONT_SIZE:-14}" --line-height "${SHOT_LINE_HEIGHT:-1.0}" --fps-cap 30 \
    --idle-time-limit 2 --theme github-dark "$out/$name.cast" "$out/$name.gif" >/dev/null 2>&1
# Every frame written over the one before, leaving the last.
ffmpeg -y -loglevel error -i "$out/$name.gif" -update 1 "$out/$name.png"
echo "$out/$name.png"
