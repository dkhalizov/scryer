#!/bin/sh
# The parity net in one command: validate the catalogue, run every suite the
# catalogue names (one focused nextest run per crate), write
# parity/report/latest.md. Pass --baseline to freeze the result as baseline.
set -u
cd "$(dirname "$0")/.."
rm -rf parity/report/results
report="cargo run --locked -q -p scryer-parity --bin parity-report --"
status=0
fails=parity/report/.suite-failures
mkdir -p parity/report && rm -f "$fails"
cargo nextest run --locked -p scryer-parity || status=1
$report targets | awk '{ t[$1] = t[$1] " --test " $2 } END { for (c in t) print c t[c] }' |
  while read -r crate tests; do
    # shellcheck disable=SC2086
    cargo nextest run --locked --no-fail-fast -p "$crate" $tests || { echo "suite failures in $crate" >&2; echo "$crate" >> "$fails"; }
  done
$report "$@" >/dev/null || status=1
# A panicking test outside the catalogue (e.g. a vacuous suite) records no
# result, so the report cannot see it; fail the run here instead.
if [ -s "$fails" ]; then echo "test failures in: $(tr '\n' ' ' < "$fails")" >&2; status=1; fi
echo "report: parity/report/latest.md"
exit $status
