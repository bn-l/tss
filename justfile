# tss development tasks. Run `just` to list them.
#
# Demo recipes read no files: everything on screen is generated in memory.
# Extra arguments pass through to tss, e.g. `just demo --tab tree`.

# Logs from development runs stay in the repo, not in ~/Library/Logs.
export TSS_LOG := "target/dev-state/tss.log"

# The compiler rust-toolchain.toml pins.
toolchain := `sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml`

tour_script := "wait:5 key:Down key:Right wait:1 key:Enter wait:1.5 key:Down wait:1.5 key:Backspace wait:1.5 key:d key:y wait:1.5 key:2 wait:1 key:j key:j wait:0.6 key:3 wait:2 key:1 wait:1"

# List the recipes
default:
    @just --list

# Open the interface on generated demo data
demo *ARGS:
    cargo run --release -p tss -- --demo {{ARGS}}

# Demo with a slow simulated scan, to watch the map fill in
slow *ARGS:
    cargo run --release -p tss -- --demo --rate 2000 {{ARGS}}

# Demo with a large tree (about 300,000 entries)
big *ARGS:
    cargo run --release -p tss -- --demo --entries 300000 {{ARGS}}

# Demo opening on one tab: tree, ncdu or duplicates
tab NAME *ARGS:
    cargo run --release -p tss -- --demo --tab {{NAME}} {{ARGS}}

# Open the look studies; optionally a page, or a page and letter: just studies looks-1:B
studies PAGE="":
    cargo run --release -p tss -- --studies {{PAGE}}

# Open the demo in one complete look: current, workshop, mosaic, cushion, dusk, neon, daylight, quiet
look NAME *ARGS:
    cargo run --release -p tss -- --demo --look {{NAME}} {{ARGS}}

# Render study pages to target/studies/PAGE.png (every page when none are given)
study-shots *PAGES:
    scripts/study-shots.sh {{PAGES}}

# Render a still to target/shots/NAME.png, e.g. just shot tree "wait:6 key:Down"
shot NAME SCRIPT="wait:6" *ARGS:
    scripts/shot.sh {{NAME}} --still --script "{{SCRIPT}}" {{ARGS}}

# Render an animated GIF to target/shots/NAME.gif
gif NAME SCRIPT="wait:6" *ARGS:
    scripts/shot.sh {{NAME}} --script "{{SCRIPT}}" {{ARGS}}

# Record the tour of every tab to target/shots/tour.gif
tour:
    scripts/shot.sh tour --size 160x44 --script "{{tour_script}}"

# Build the release binary
build:
    cargo build --release -p tss

# Run every test
test:
    cargo test --workspace

# Lint, with warnings as errors
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Format the code
fmt:
    cargo fmt --all

# Check formatting without changing anything
fmt-check:
    cargo fmt --all -- --check

# Lint for Windows too, with the pinned compiler, so code for Windows compiles (it first runs in phase 9)
clippy-windows:
    rustup toolchain install
    rustup target add x86_64-pc-windows-msvc
    PATH="$(dirname "$(rustup which rustc)"):$PATH" cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc --target-dir target/windows -- -D warnings

# Run the real terminal loop in a pseudo-terminal and check it exits cleanly
smoke: build
    python3 -I scripts/pty-smoke.py target/release/tss

# Everything CI will run: formatting, lints, tests, smoke test
check: fmt-check clippy clippy-windows test smoke

# Follow the development log
log:
    tail -f {{TSS_LOG}}
