#!/usr/bin/env bash
# Runs inside the Linux container (`just bench-dupes-linux`): compares tss's
# duplicate finder with fclones (plan, phase 6) with scripts/bench-dupes.sh,
# on a tree written once into the container's own fixtures volume.
#
#   docker/bench-dupes-linux.sh TREE [bench-dupes.sh options]
#
# TREE is large (the fixture, with its planted duplicate files and folders)
# or near-identical: eight pairs of 1 GiB files, each pair the same but for
# one byte in the middle, so prefix and suffix checks can't tell them apart.
# They are sparse, so they take almost no disk.
set -euo pipefail
cd "$(dirname "$0")/.."
tree=${1:?usage: docker/bench-dupes-linux.sh large|near-identical [bench-dupes.sh options]}
shift

cargo build --release --quiet --locked -p xtask
case $tree in
    large)
        [[ -d fixtures/large ]] || target/release/xtask fixture --size large
        path=fixtures/large
        ;;
    near-identical)
        path=fixtures/near-identical
        if [[ ! -f $path/.written ]]; then
            mkdir -p "$path"
            for i in $(seq 8); do
                for side in a b; do
                    file=$path/pair$i-$side.bin
                    truncate -s 1G "$file"
                    printf 'pair %d: the same header in both' "$i" | dd of="$file" conv=notrunc status=none
                done
                printf x | dd of="$path/pair$i-b.bin" bs=1 seek=$((512 << 20)) conv=notrunc status=none
            done
            touch "$path/.written"
        fi
        ;;
    *)
        echo "unknown tree: $tree" >&2
        exit 2
        ;;
esac
scripts/bench-dupes.sh "$path" --label "$tree" "$@"
