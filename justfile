# tss development tasks. Run `just` to list them.
#
# The playground recipes run the demo app and the look studies, which read no
# files: everything on screen is generated in memory. Extra arguments pass
# through, e.g. `just demo --tab tree`.

# The compiler rust-toolchain.toml pins.
toolchain := `sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml`

# Every recipe that builds, tests or benchmarks runs under this RAM watchdog,
# which kills it, and tss's containers, before it can fill the Mac's memory.
# The interactive playground recipes don't: a terminal app under it can't
# read the keyboard.
guard := "scripts/ram-guard.sh --"

# Docker runs: labelled, so the watchdog can find and kill them, and capped,
# so a container can't take all of Docker's VM, and with it the Mac's RAM.
container := "docker run --rm --label tss --memory 6g --memory-swap 6g"

tour_script :="wait:5 key:Down key:Right wait:1 key:Enter wait:1.5 key:Down wait:1.5 key:Backspace wait:1.5 key:d key:y wait:1.5 key:2 wait:1 key:j key:j wait:0.6 key:3 wait:2 key:1 wait:1"

# List the recipes
default:
    @just --list

# Playground: open the demo app
demo *ARGS:
    cargo run --release -p tss-playground -- {{ARGS}}

# Playground: the demo with a slow simulated scan, to watch the map fill in
slow *ARGS:
    cargo run --release -p tss-playground -- --rate 2000 {{ARGS}}

# Playground: the demo with a large tree (about 300,000 entries)
big *ARGS:
    cargo run --release -p tss-playground -- --entries 300000 {{ARGS}}

# Playground: the demo opening on one tab: tree, ncdu or duplicates
tab NAME *ARGS:
    cargo run --release -p tss-playground -- --tab {{NAME}} {{ARGS}}

# Playground: open the look studies; optionally a page, or a page and letter: just studies looks-1:B
studies PAGE="":
    cargo run --release -p tss-playground -- --studies {{PAGE}}

# Playground: the demo in one complete look: current, workshop, mosaic, cushion, dusk, neon, daylight, quiet
look NAME *ARGS:
    cargo run --release -p tss-playground -- --look {{NAME}} {{ARGS}}

# Playground: render study pages to target/studies/PAGE.png (every page when none are given)
study-shots *PAGES:
    {{guard}} playground/scripts/study-shots.sh {{PAGES}}

# Playground: render a still to target/shots/NAME.png, e.g. just shot tree "wait:6 key:Down"
shot NAME SCRIPT="wait:6" *ARGS:
    {{guard}} playground/scripts/shot.sh {{NAME}} --still --script "{{SCRIPT}}" {{ARGS}}

# Playground: render an animated GIF to target/shots/NAME.gif
gif NAME SCRIPT="wait:6" *ARGS:
    {{guard}} playground/scripts/shot.sh {{NAME}} --script "{{SCRIPT}}" {{ARGS}}

# Playground: record the tour of every tab to target/shots/tour.gif
tour:
    {{guard}} playground/scripts/shot.sh tour --size 160x44 --script "{{tour_script}}"

# Playground: run the demo in a pseudo-terminal and check it exits cleanly
smoke:
    {{guard}} cargo build --release -p tss-playground
    {{guard}} python3 -I playground/scripts/pty-smoke.py target/release/tss-playground

# Write the generated fixture tree to fixtures/SIZE (small: about 50,000 entries; large: about a million)
fixture SIZE="small" SEED="1":
    {{guard}} cargo xtask fixture --size {{SIZE}} --seed {{SEED}}

# Run every test, the playground's included
test:
    {{guard}} cargo nextest run --workspace

# Lint, with warnings as errors
clippy:
    {{guard}} cargo clippy --workspace --all-targets -- -D warnings

# Format the code
fmt:
    cargo fmt --all

# Check formatting without changing anything
fmt-check:
    cargo fmt --all -- --check

# Lint for Windows too, with the pinned compiler, so code for Windows compiles (it first runs in phase 9)
clippy-windows: (clippy-for "x86_64-pc-windows-msvc" "windows")

# Lint for Linux from the Mac, which needs no Docker; `just test-linux` runs it there
clippy-linux: (clippy-for "x86_64-unknown-linux-gnu" "linux-lint")

# Linting links nothing, so no C is compiled for the other OS, which needs its headers: blake3 is told it
# is pure Rust, and zstd to take the Mac's libzstd through pkg-config.
[private]
clippy-for TARGET DIR:
    rustup toolchain install
    rustup target add {{TARGET}}
    PATH="$(dirname "$(rustup which rustc)"):$PATH" CARGO_FEATURE_PURE=1 ZSTD_SYS_USE_PKG_CONFIG=1 PKG_CONFIG_ALLOW_CROSS=1 {{guard}} cargo clippy --workspace --all-targets --target {{TARGET}} --target-dir target/{{DIR}} -- -D warnings

# Build the Linux container's image: the pinned compiler and the benchmarked tools
linux-image:
    {{guard}} docker build --quiet -t tss-linux -f docker/linux.Dockerfile docker

# Lint and run every test in the Linux container (Docker must be running), on the container's own fixture trees, read-only. Privileged, because tests mount file systems inside their temporary folders.
test-linux: linux-image
    {{guard}} {{container}} --privileged -v "{{justfile_directory()}}":/work:ro -v tss-linux-target:/work/target -v tss-linux-cargo:/usr/local/cargo/registry -v tss-linux-fixtures:/work/fixtures:ro -w /work tss-linux sh -c "cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked --no-fail-fast"

# Benchmark the disk tools on a Mac fixture: `just bench large`, then bench.sh's options, e.g. --runs 5
bench TREE *OPTIONS:
    {{guard}} scripts/bench.sh fixtures/{{TREE}} {{OPTIONS}}

# Compare the duplicate finder with fclones on a Mac fixture, e.g. `just bench-dupes copies --cold` (`cargo xtask copies` writes that tree)
bench-dupes TREE *OPTIONS:
    {{guard}} scripts/bench-dupes.sh fixtures/{{TREE}} {{OPTIONS}}

# Measure peak memory while holding a Mac fixture's whole tree (ncdu, browsing it)
mem TREE:
    {{guard}} scripts/peak-mem.sh fixtures/{{TREE}}

# Measure peak memory in the Linux container, on a tree it writes there once: small, large, 10m or 10m-wide
mem-linux TREE: (bench-linux TREE "--memory")

# Benchmark the disk tools in the Linux container, on a tree it writes there once: small, large, 10m or 10m-wide
bench-linux TREE *OPTIONS: linux-image
    mkdir -p target/bench
    {{guard}} {{container}} --privileged -v "{{justfile_directory()}}":/work:ro -v tss-linux-target:/work/target -v tss-linux-cargo:/usr/local/cargo/registry -v tss-linux-fixtures:/work/fixtures -v "{{justfile_directory()}}/target/bench":/work/target/bench -w /work tss-linux docker/bench-linux.sh {{TREE}} {{OPTIONS}}

# Compare the duplicate finder with fclones in the Linux container, time and bytes read: large or near-identical
bench-dupes-linux TREE *OPTIONS: linux-image
    mkdir -p target/bench
    {{guard}} {{container}} --privileged -v "{{justfile_directory()}}":/work:ro -v tss-linux-target:/work/target -v tss-linux-cargo:/usr/local/cargo/registry -v tss-linux-fixtures:/work/fixtures -v "{{justfile_directory()}}/target/bench":/work/target/bench -w /work tss-linux docker/bench-dupes-linux.sh {{TREE}} {{OPTIONS}}

# Compare the native backend with the portable one, directory by directory, on a Mac fixture: `just crosscheck large`
crosscheck TREE:
    {{guard}} scripts/crosscheck.sh fixtures/{{TREE}}

# The same in the Linux container, on its own fixture tree, read-only: `just crosscheck-linux large`
crosscheck-linux TREE: linux-image
    {{guard}} {{container}} -v "{{justfile_directory()}}":/work:ro -v tss-linux-target:/work/target -v tss-linux-cargo:/usr/local/cargo/registry -v tss-linux-fixtures:/work/fixtures:ro -w /work tss-linux scripts/crosscheck.sh fixtures/{{TREE}}

# Write hotkeys.md from the key bindings
hotkeys:
    {{guard}} cargo xtask hotkeys

# Check for security advisories, unused dependencies, that no production crate uses the playground, and that hotkeys.md is up to date
deps:
    {{guard}} cargo deny check advisories
    {{guard}} cargo machete
    {{guard}} cargo xtask check-playground
    {{guard}} cargo xtask hotkeys --check

# The simulator, release-built, over seeds 0 to SEEDS-1 (`just check` runs 5,000; before a phase's gate, 200,000)
sim SEEDS="5000":
    TSS_SIM_SEEDS={{SEEDS}} {{guard}} cargo test --release -p tss-ingest --test sim

# Replay one simulator seed, such as one a failure printed
sim-seed SEED:
    TSS_SIM_SEED={{SEED}} {{guard}} cargo test --release -p tss-ingest --test sim

# How fast the engine applies a scan's messages on one core (phase 3's gate: 3 million entries a second)
bench-engine:
    {{guard}} cargo bench -p tss-ingest --bench apply

# How long a fixture takes to reopen from the scan cache after five files are added, and a fresh scan, on macOS: `just bench-reopen large`
bench-reopen TREE *OPTIONS:
    {{guard}} scripts/reopen-time.sh fixtures/{{TREE}} {{OPTIONS}}

# How quickly the interface answers on a 10M-entry tree in memory that never stops changing, after its scan (TSS_BUSY_ENTRIES, TSS_BUSY_SECONDS)
bench-busy:
    {{guard}} cargo bench -p tss-tui --bench busy

# How long a filter takes to work out what it keeps of ten million files
bench-filter:
    {{guard}} cargo bench -p tss-filter --bench filter

# A scan's exact heap, at its peak and at the end, on a fixture: `just heap large`
heap TREE THREADS="8":
    {{guard}} cargo run --release -q -p tss-ingest --example heap -- fixtures/{{TREE}} {{THREADS}}

# Everything checked locally on the Mac; `just test-linux` checks Linux
check: fmt-check deps clippy clippy-windows clippy-linux test sim

# Follow the playground's log
log:
    tail -f target/dev-state/playground.log
