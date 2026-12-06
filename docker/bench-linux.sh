#!/usr/bin/env bash
# Runs inside the Linux container (`just bench-linux`): writes a tree into the
# container's own fixtures volume, once, then benchmarks the disk tools on it
# with scripts/bench.sh, which accepts only fixture paths.
#
#   docker/bench-linux.sh TREE [bench.sh options]
#   docker/bench-linux.sh TREE --memory    (scripts/peak-mem.sh instead)
#
# TREE is small or large (the fixtures), 10m (a 10-million-entry home-like
# tree) or 10m-wide (one folder of 9,999,999 files). The 10m trees go in a
# loop-mounted ext4 image formatted with enough inodes (plan, section 12.8).
set -euo pipefail
cd "$(dirname "$0")/.."
tree=${1:?usage: docker/bench-linux.sh small|large|10m|10m-wide [bench.sh options]}
shift

cargo build --release --quiet --locked -p xtask
xtask=target/release/xtask

# The ext4 image for the 10m trees: sparse, with an inode for every entry.
ext4() {
    local image=fixtures/ext4.img
    if [[ ! -f $image ]]; then
        truncate -s 64G "$image"
        mkfs.ext4 -q -F -N 24000000 "$image"
    fi
    mkdir -p fixtures/ext4
    # noatime: reading the trees must never write to the image, which lives
    # on the Mac's disk. Without it, the first scan after a day writes the
    # access time of every folder.
    mountpoint -q fixtures/ext4 || mount -o loop,noatime "$image" fixtures/ext4
}

case $tree in
    small | large)
        [[ -d fixtures/$tree ]] || "$xtask" fixture --size "$tree"
        path=fixtures/$tree
        ;;
    10m)
        ext4
        [[ -d fixtures/ext4/gen-10m ]] || "$xtask" gen --entries 10000000 --name ext4/gen-10m
        path=fixtures/ext4/gen-10m
        ;;
    10m-wide)
        ext4
        [[ -d fixtures/ext4/gen-10m-wide ]] || "$xtask" gen --entries 2000 --wide 9999999 --name ext4/gen-10m-wide
        path=fixtures/ext4/gen-10m-wide/Library/Caches/com.example.thumbnails/large
        ;;
    *)
        echo "unknown tree: $tree" >&2
        exit 2
        ;;
esac
if [[ ${1:-} == --memory ]]; then
    scripts/peak-mem.sh "$path" --label "$tree"
else
    scripts/bench.sh "$path" --label "$tree" "$@"
fi
