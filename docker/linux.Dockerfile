# The Linux that tss is tested and benchmarked on, in a container on your Mac
# (plan, section 2.2): the pinned compiler with clippy, and the disk tools the
# benchmarks compare, at the versions used on the Mac where they exist.
#
# Built by `just linux-image`; used by `just test-linux` and `just bench-linux`.
FROM rust:1.99.1-slim

RUN rustup component add clippy rustfmt

# GNU time for peak memory, mkfs for the loop-mounted benchmark images, git
# for the Smart tab's check of what git tracks.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl e2fsprogs xfsprogs time git \
    && rm -rf /var/lib/apt/lists/*

RUN cargo install --locked hyperfine@2.0.0 dua-cli@2.45.1 du-dust@1.2.4 diskus@0.9.0 dfdu@0.6.0 \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git

# ncdu's and gdu's own static builds. ncdu publishes them up to 2.9.1.
RUN arch=$(uname -m) \
    && case $arch in aarch64) gdu=arm64 ;; x86_64) gdu=amd64 ;; esac \
    && curl -fsSL "https://dev.yorhel.nl/download/ncdu-2.9.1-linux-$arch.tar.gz" | tar -xz -C /usr/local/bin ncdu \
    && curl -fsSL "https://github.com/dundee/gdu/releases/download/v5.39.0/gdu_linux_$gdu.tgz" | tar -xz -C /tmp \
    && mv "/tmp/gdu_linux_$gdu" /usr/local/bin/gdu

# Python runs scripts/peak-mem.sh's pseudo-terminal.
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*

# jq joins scripts/bench.sh's rounds into one result.
RUN apt-get update \
    && apt-get install -y --no-install-recommends jq \
    && rm -rf /var/lib/apt/lists/*

# The duplicate finders the Duplicates tab is compared with (plan, section
# 12.2), and btrfs for the clone tests' images (XFS's tools are above);
# strace counts the bytes each finder reads, and fincore what reading for
# duplicates leaves in the page cache.
RUN apt-get update \
    && apt-get install -y --no-install-recommends btrfs-progs rmlint jdupes strace util-linux-extra \
    && rm -rf /var/lib/apt/lists/*
RUN cargo install --locked fclones@0.35.0 \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git
