# shellcheck shell=bash
# Sourced by every script that runs tss (plan, section 2.2): builds the
# release binary, and keeps tss's own state, its cache, config, log and
# deleted items, under target/dev-state/, so nothing reaches your real
# Trash or caches.
#
#   source scripts/lib/tss-env.sh
#   "$tss" ARGS...

tss_repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
tss_state=$tss_repo/target/dev-state
# In Git's bash on Windows, tss takes Windows paths.
if command -v cygpath >/dev/null; then
    tss_state=$(cygpath -m "$tss_state")
fi
mkdir -p "$tss_state/cache" "$tss_state/trash"
export TSS_CACHE_DIR=$tss_state/cache
export TSS_CONFIG_PATH=$tss_state/config.json
export TSS_LOG=$tss_state/tss.log
export TSS_TRASH_DIR=$tss_state/trash

cargo build --release --quiet --manifest-path "$tss_repo/Cargo.toml" -p tss
# shellcheck disable=SC2034 # used by the scripts that source this
tss=$tss_repo/target/release/tss
