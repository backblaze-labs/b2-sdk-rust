#!/usr/bin/env bash
# Run the SDK's standalone integration suite using a checkout or a running server.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ "$#" -eq 1 ]; then
    # The pinned simulator and sdkharness share these lifecycle helpers.
    # shellcheck disable=SC1091
    source "$1/bin/lib/simulator.sh"
    log=$(mktemp)
    trap 'sim_stop; rm -f "$log"' EXIT
    if ! sim_start "$log"; then
        cat "$log" >&2
        exit 1
    fi
elif [ "$#" -ne 0 ] || [ -z "${B2SIM_URL:-}" ]; then
    echo 'Usage: bash scripts/test-standalone-simulator.sh <simulator-checkout> or set B2SIM_URL' >&2
    exit 2
fi

# The tests supply their own fixed simulator credentials. Avoid sending loopback
# traffic through the caller's HTTP proxy.
export B2SIM_URL
export NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost
cargo test --locked --features unstable-data-plane,reqwest-backend --test standalone_simulator -- --ignored --nocapture
