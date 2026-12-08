#!/usr/bin/env bash
set -euo pipefail

for attempt in 1 2 3; do
  if timeout 5m "$LIVE_TEST_BIN" --ignored --exact live_fixture_sweep --nocapture |
      tee "$RUNNER_TEMP/b2-live-sweep.log" &&
      grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$RUNNER_TEMP/b2-live-sweep.log"; then
    exit 0
  fi
  echo "Fixture sweep attempt $attempt failed."
done
exit 1
