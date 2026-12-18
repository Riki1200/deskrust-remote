#!/usr/bin/env bash
# Run the workspace tests. When something fails, the failing tests, their
# panic messages, compile errors and tests that seem stuck become GitHub
# annotations: they show on the run's summary page and anyone can read them
# through the API, without the full log.
set -u
log="$(mktemp)"
limit="${TEST_TIMEOUT:-1500}"
# No `timeout` on macOS; and its bash 3.2 rejects empty arrays under
# `set -u`, so no array of optional words here.
if command -v timeout >/dev/null 2>&1; then
  timeout "$limit" cargo test --workspace --locked --no-fail-fast "$@" 2>&1 | tee "$log"
else
  cargo test --workspace --locked --no-fail-fast "$@" 2>&1 | tee "$log"
fi
status=${PIPESTATUS[0]}
if [ "$status" -ne 0 ]; then
  awk '
    /^error(\[E[0-9]+\])?: / { print "::error::" $0; n++ }
    /panicked at/ { msg = $0; getline next_line; print "::error::" msg " " next_line; n++ }
    /^test .* FAILED$/ { print "::error::" $0; n++ }
    /has been running for over/ { print "::error::" $0; n++ }
    n >= 40 { exit }
  ' "$log"
  if [ "$status" -eq 124 ]; then
    echo "::error::the tests did not finish within ${limit} seconds"
    # the last test binary that started, to find the one that hangs
    grep -E '^\s+Running ' "$log" | tail -1 | sed 's/^/::error::last started: /'
  fi
fi
exit "$status"
