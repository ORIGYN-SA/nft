#!/bin/bash
# Usage: ./scripts/run_integration_tests.sh [--no-build] [-- <cargo test filter and libtest args>]
#
# Builds the wasms the tests load, then runs the integration suite.
#
# --no-build: skip the wasm builds. CI passes it because the `build` job already
# produced both the release artifacts and the inttest core_nft build.
#
# Environment:
#   TEST_THREADS            libtest threads (default 2, what the CI pod has).
#   POCKET_IC_MUTE_SERVER   muted by default. Canister logs are written by the
#                           PocketIC server, not the test, so libtest cannot
#                           capture them; unmuted they run to megabytes and push
#                           the failure report past GitLab's 4 MiB log limit.
#                           Set it to an empty string to see them.
#
# The PocketIC server binary is fetched by the `pocket-ic` crate itself, at the
# exact version it requires, into the system temp dir on first use.

set -eo pipefail

BUILD=true
while [ $# -gt 0 ]; do
    case "$1" in
        --no-build) BUILD=false; shift ;;
        --) shift; break ;;
        *) break ;;
    esac
done

# PocketIC opens many files per instance. Best effort: a lower hard limit only
# warns, as it did before this script ran under `set -e`.
ulimit -n 65536 || echo "could not raise the open file limit, continuing" >&2

if [ "$BUILD" = true ]; then
    # Release build first: it produces the shipped artifacts (index_icrc7 included,
    # the tests use its release wasm) and keeps them free of the test-only endpoints.
    ./scripts/build.sh
    # Then the core_nft build the tests actually load: same sources plus the
    # `inttest` feature, written to src/core_nft/wasm/*_inttest.*.
    ./scripts/build.sh --inttest
fi

export POCKET_IC_MUTE_SERVER="${POCKET_IC_MUTE_SERVER-1}"

cargo test -p integration_tests -- --test-threads="${TEST_THREADS:-2}" "$@"
