#!/usr/bin/env bash
# Scans a fixture tree with tss's native backend and its portable one, and
# reports every directory where they disagree (plan, section 12.5). Exits 1
# if any does.
#
#   scripts/crosscheck.sh FIXTURE_PATH
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
tree=$(require_fixture "${1:-}")
cd "$(dirname "$0")/.."
exec cargo run --release --quiet -p xtask -- crosscheck "$tree"
