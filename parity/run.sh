#!/bin/sh
# The parity net in one command: validate the catalogue, run every suite the
# catalogue names (one focused nextest run), write
# parity/report/latest.md. Pass --baseline to freeze the result as baseline.
set -u
cd "$(dirname "$0")/.."
rm -rf parity/report/results
report="cargo run --locked -q -p scryer-parity --bin parity-report --"
status=0
fails=parity/report/.suite-failures
mkdir -p parity/report && rm -f "$fails"
cargo nextest run --locked -p scryer-parity || status=1
# One invocation for every crate: per-crate runs select different features and
# recompile scryer-application each time.
suites=$($report targets | awk '{ if (!p[$1]++) printf "-p %s ", $1; if (!t[$2]++) printf "--test %s ", $2 }')
[ -n "$suites" ] || { echo "no suites in the catalogue" >&2; exit 1; } # bare nextest would run the workspace
# shellcheck disable=SC2086
cargo nextest run --locked --no-fail-fast $suites || echo "a parity suite" >> "$fails"
$report "$@" >/dev/null || status=1
# A panicking test outside the catalogue (e.g. a vacuous suite) records no
# result, so the report cannot see it; fail the run here instead.
if [ -s "$fails" ]; then echo "test failures in: $(tr '\n' ' ' < "$fails")" >&2; status=1; fi
echo "report: parity/report/latest.md"
exit $status
