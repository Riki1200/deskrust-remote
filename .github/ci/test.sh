#!/usr/bin/env bash
# Run the workspace tests. When something fails, the failing tests, their
# panic messages and compile errors become GitHub annotations: they show on
# the run's summary page and anyone can read them through the API, without
# the full log.
set -u
log="$(mktemp)"
cargo test --workspace --locked --no-fail-fast "$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if [ "$status" -ne 0 ]; then
  awk '
    /^error(\[E[0-9]+\])?: / { print "::error::" $0; n++ }
    /panicked at/ { msg = $0; getline next_line; print "::error::" msg " " next_line; n++ }
    /^test .* FAILED$/ { print "::error::" $0; n++ }
    n >= 40 { exit }
  ' "$log"
fi
exit "$status"
