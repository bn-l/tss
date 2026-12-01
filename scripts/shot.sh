#!/usr/bin/env bash
# Renders a scripted demo session for reviewing the look. Demo data only: reads no files.
#
#   scripts/shot.sh NAME [tss args...]
#
# Writes target/shots/NAME.cast and NAME.gif, and NAME.png when --still is given.
# Example:
#   scripts/shot.sh tree --still --size 200x56 --script "wait:6 key:Right"
set -euo pipefail
cd "$(dirname "$0")/.."

name=${1:?usage: scripts/shot.sh NAME [tss args...]}
shift
out=target/shots
mkdir -p "$out" target/dev-state
export TSS_LOG=target/dev-state/tss.log

still=0
for a in "$@"; do
    [[ $a == --still ]] && still=1
done

cargo build --release -q -p tss
./target/release/tss --demo --record "$out/$name.cast" "$@"
agg --font-size "${SHOT_FONT_SIZE:-14}" --line-height "${SHOT_LINE_HEIGHT:-1.0}" \
    --fps-cap 30 --idle-time-limit 2 --theme github-dark \
    "$out/$name.cast" "$out/$name.gif" >/dev/null 2>&1
if [[ $still == 1 ]]; then
    sips -s format png "$out/$name.gif" --out "$out/$name.png" >/dev/null
    echo "$out/$name.png"
else
    echo "$out/$name.gif"
fi
