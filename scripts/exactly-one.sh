#!/usr/bin/env bash
# Runs the `cargo test ... --exact <name>` given as its arguments, and fails
# unless its output says that exactly one test ran and passed: a name that
# matches nothing (renamed, moved, a typo) still passes `cargo test`, with
# no test run. The workflows' steps of one named test run it.
#
#   scripts/exactly-one.sh cargo test -p <package> --test <file> -- --exact <name>
set -euo pipefail

log=$(mktemp)
trap 'rm -f "$log"' EXIT

"$@" 2>&1 | tee "$log"

# Each test binary run says one `test result:` line; those that ran nothing
# say "0 passed; 0 failed; 0 ignored".
ran=$(grep -E '^test result: ' "$log" | grep -Ev '^test result: ok\. 0 passed; 0 failed; 0 ignored;' || true)
if [ "$(printf '%s' "$ran" | grep -c '^')" -ne 1 ] ||
    ! printf '%s\n' "$ran" | grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;'; then
    echo "::error::Not exactly one test ran and passed: $*"
    exit 1
fi
echo "Exactly one test ran, and it passed."
