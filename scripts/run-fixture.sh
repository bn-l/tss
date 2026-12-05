#!/usr/bin/env bash
# Runs tss on a fixture, with tss's own state kept in target/dev-state/: its
# cache, config, log and deleted items (plan, section 2.2).
#
#   scripts/run-fixture.sh FIXTURE_PATH [tss args...]
#
# Example: scripts/run-fixture.sh fixtures/small
set -euo pipefail
# shellcheck source=lib/fixture-guard.sh
source "$(dirname "$0")/lib/fixture-guard.sh"
fixture=$(require_fixture "${1:-}")
shift
cd "$(dirname "$0")/.."

state=$PWD/target/dev-state
mkdir -p "$state/cache" "$state/trash"
export TSS_CACHE_DIR=$state/cache
export TSS_CONFIG_PATH=$state/config.json
export TSS_LOG=$state/tss.log
export TSS_TRASH_DIR=$state/trash

cargo build --release -q -p tss
exec target/release/tss "$@" "$fixture"
