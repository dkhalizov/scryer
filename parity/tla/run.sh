#!/usr/bin/env bash
# Model-check the tracked-download lifecycle (ledger D99/P50, synced to P62/D112) with TLC.
#
#   bash parity/tla/run.sh            run every config below (needs bash, java 11+)
#   bash parity/tla/run.sh MC_upgrade run only these configs (always prints traces)
#   TRACE=1 bash parity/tla/run.sh    also print the traces of expected failures
#   FORCE=1 bash parity/tla/run.sh    run every config even if it already passed
#
# A config that passed is not checked again until a .tla file, its .cfg or this
# script changes (marker files in ~/.cache/tla/passed). A config named on the
# command line, TRACE=1 and FORCE=1 always run.
#
# Exit: 0 every config passed; 1 some config was violated, but each one is a
# known finding listed below; 2 a result differs from its expectation (a new
# violation, or a known finding that no longer fails: update the expectation
# and parity/tla/skills/verify-download-lifecycle/SKILL.md).
set -euo pipefail

TLA_VERSION=1.8.0
JAR="$HOME/.cache/tla/tla2tools-$TLA_VERSION.jar"
JAR_URL="https://github.com/tlaplus/tlaplus/releases/download/v$TLA_VERSION/tla2tools.jar"
JAR_SHA256=df7cef5d37bcca879817424c001696e07fd094d68a72690449af3045fd972469
SPEC_DIR="$(cd "$(dirname "$0")/download_lifecycle" && pwd)"
SCRIPT="$SPEC_DIR/../run.sh"
PASSED="$HOME/.cache/tla/passed"

# config | expected: pass, or fail:<Property> for a known finding (see SKILL.md)
CONFIGS="
MC_DownloadLifecycle|pass
MC_removal_fenced|pass
MC_upgrade|pass
MC_settles|pass
MC_research|pass
MC_upgrade_fenced|pass
MC_settles_fenced|pass
MC_research_fenced|pass
MC_v3d1424feb|pass
MC_v69326fdf3|pass
MC_v60c7b15fb|pass
MC_vhistory|pass
MC_vdberror|pass
MC_vfaults|pass
"

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

if [ ! -f "$JAR" ]; then
  mkdir -p "$(dirname "$JAR")"
  echo "downloading tla2tools $TLA_VERSION to $JAR"
  curl -fsSL -o "$JAR.part" "$JAR_URL"
  mv "$JAR.part" "$JAR"
fi
if [ "$(sha256 "$JAR")" != "$JAR_SHA256" ]; then
  echo "error: $JAR does not match the pinned sha256 $JAR_SHA256; delete it and rerun" >&2
  exit 2
fi
command -v java >/dev/null || { echo "error: java (11+) is required" >&2; exit 2; }

META="$(mktemp -d)"
trap 'rm -rf "$META"' EXIT

# Condense a TLC trace: per step, the action and only the variables it changed.
condense() {
  awk '
    function flush() { if (cur != "") { val[curvar] = cur; cur = "" } }
    function emit(   k, line) {
      flush(); line = ""
      for (k in val) if (!(k in prev) || prev[k] != val[k]) line = line "\n      " k " = " val[k]
      for (k in val) prev[k] = val[k]
      if (hdr != "") print hdr line
      delete val
    }
    /^Error:/ && !/behavior up to this point/ && !/constitutes a counter-example/ { print; next }
    /^State [0-9]+:/ || /^Back to state/ || /Stuttering/ {
      if (instate) emit(); instate = 1; hdr = "  " $0; sub(/ line [0-9]+, col.*>/, ">", hdr); next }
    instate && /^\/\\ / { flush(); s = substr($0, 4); i = index(s, " = "); curvar = substr(s, 1, i - 1)
      cur = substr(s, i + 3); gsub(/[ ]+/, " ", cur); next }
    instate && /^[ ]+/ && cur != "" { t = $0; gsub(/^[ ]+/, " ", t); cur = cur t; next }
    instate && /^$/ { next }
    instate { emit(); instate = 0; hdr = "" }
    END { if (instate) emit() }'
}

selected=" $* "
status=0
printf '%-22s %-22s %-22s %s\n' config expected result seconds
for row in $CONFIGS; do
  cfg="${row%%|*}"; expect="${row#*|}"
  if [ $# -gt 0 ] && [[ "$selected" != *" $cfg "* ]]; then continue; fi
  cat "$SCRIPT" "$SPEC_DIR"/*.tla "$SPEC_DIR/$cfg.cfg" >"$META/$cfg.in"
  passed="$PASSED/$cfg-$(sha256 "$META/$cfg.in")"
  if [ $# -eq 0 ] && [ -z "${TRACE:-}${FORCE:-}" ] && [ "$expect" = pass ] && [ -f "$passed" ]; then
    printf '%-22s %-22s %-22s %s\n' "$cfg" "$expect" "pass (cached)" 0
    continue
  fi
  out="$META/$cfg.out"
  start=$SECONDS
  (cd "$SPEC_DIR" && java -XX:+UseParallelGC -cp "$JAR" tlc2.TLC -workers auto -deadlock \
      -noGenerateSpecTE -metadir "$META/$cfg" -config "$cfg.cfg" MC_DownloadLifecycle.tla) >"$out" 2>&1 || true
  if grep -q "^Model checking completed. No error has been found." "$out"; then
    got=pass
    mkdir -p "$PASSED" && : >"$passed"
  elif prop=$(grep -oE "^Error: (Invariant|Temporal property) [A-Za-z]+ (is|was) violated" "$out" | head -1 | awk '{print $(NF-2)}') \
       && [ -n "$prop" ]; then
    got="fail:$prop"
  else
    got=error
  fi
  verdict="$got"
  if [ "$got" != "$expect" ]; then verdict="$got  UNEXPECTED"; status=2
  elif [ "$got" != pass ] && [ "$status" -eq 0 ]; then status=1; fi
  printf '%-22s %-22s %-22s %s\n' "$cfg" "$expect" "$verdict" "$((SECONDS - start))"
  if [ "$got" = error ]; then tail -30 "$out"
  elif [ "$got" != pass ] && { [ "$got" != "$expect" ] || [ $# -gt 0 ] || [ "${TRACE:-}" = 1 ]; }; then
    condense <"$out"
  fi
done
case $status in
  0) echo "all configs passed" ;;
  1) echo "only known findings failed (exit 1); see parity/tla/skills/verify-download-lifecycle/SKILL.md" ;;
  2) echo "UNEXPECTED result (exit 2): a new violation, a known finding that stopped failing, or a TLC error" ;;
esac
exit $status
