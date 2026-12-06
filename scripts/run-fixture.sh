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
# shellcheck source=lib/tss-env.sh
source "$(dirname "$0")/lib/tss-env.sh"
exec "$tss" "$@" "$fixture"
