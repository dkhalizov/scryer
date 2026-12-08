#!/usr/bin/env bash
# Read-only safety drill (P68, Task 12). Runs in a privileged Linux container:
# fixture lowers bound read-only, the import workload Scryer performs, then the
# proof that the lowers are byte-identical and the journal holds exactly 5 operations.
#
#   shadow/tests/e2e_ro.sh            # from the repo root: starts the container itself
#
# Nothing real is touched: the lowers are a throwaway fixture inside the container.
set -euo pipefail

if [ "${1:-}" != "--inner" ]; then
  repo=$(cd "$(dirname "$0")/../.." && pwd)
  exec docker run --rm --privileged --device /dev/fuse \
    -v "$repo":/src:ro \
    -v scryer-shadow-cargo:/usr/local/cargo/registry \
    -v scryer-shadow-target:/cache \
    -e CARGO_TARGET_DIR=/cache/target \
    rust:1.99.1 bash /src/shadow/tests/e2e_ro.sh --inner
fi

apt-get update -qq && apt-get install -y -qq fuse3 jq >/dev/null
cargo build --quiet --manifest-path /src/shadow/Cargo.toml
bin=$CARGO_TARGET_DIR/debug/scryer-shadow

w=$(mktemp -d)
src=$w/src ro=$w/ro mnt=$w/mnt state=$w/state
mkdir -p "$src/tv/Show" "$src/movies/Film (2020)" "$src/dl/Show.S01E02" "$ro" "$mnt" "$state"
# Fixture: library with 3 files, downloads with 1 payload.
echo "episode one"   > "$src/tv/Show/S01E01.mkv"
echo "old episode"   > "$src/tv/Show/S01E00.mkv"
echo "film"          > "$src/movies/Film (2020)/Film.mkv"
echo "payload bytes" > "$src/dl/Show.S01E02/ep.mkv"
mount --bind "$src" "$ro"
mount -o remount,bind,ro "$ro"

manifest() { # content hashes plus type, size, mtime, inode of every entry
  (cd "$src" && find . -type f -exec sha1sum {} + | sort -k2
   find . -printf '%p %y %s %T@ %i\n' | sort)
}
before=$(manifest)

export SHADOW_EVENTS_TOKEN=e2e-events-token
"$bin" fs --mount "$mnt" --library tv="$ro/tv" --library movies="$ro/movies" \
  --downloads "$ro/dl" --state "$state" --listen 127.0.0.1:7070 >"$w/fs.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true; umount "$mnt" 2>/dev/null || true; umount "$ro" 2>/dev/null || true' EXIT
for _ in $(seq 100); do mountpoint -q "$mnt" && break; sleep 0.1; done
mountpoint -q "$mnt" || { cat "$w/fs.log"; echo "FAIL: shadowfs did not mount"; exit 1; }

# The import workload.
v=$mnt/media/tv/Show
ln "$mnt/torrent/downloads/Show.S01E02/ep.mkv" "$v/S01E02.mkv"          # hardlink import
printf '1\n00:00:01,000 --> 00:00:02,000\nhi\n' > "$v/S01E02.en.srt"    # subtitle
mv "$v/S01E02.mkv" "$v/Show - S01E02.mkv"                                # rename
rm "$mnt/torrent/downloads/Show.S01E02/ep.mkv"                           # payload cleanup
rm "$v/S01E00.mkv"                                                       # old library file

fail=0
check() { if ! eval "$1"; then echo "FAIL: $2"; fail=1; fi; }
check '[ "$(cat "$v/Show - S01E02.mkv")" = "payload bytes" ]' "imported file reads the payload"
check '[ -f "$v/S01E02.en.srt" ]'                              "subtitle visible in the shadow view"
check '[ ! -e "$v/S01E02.mkv" ]'                               "renamed source name is gone"
check '[ ! -e "$v/S01E00.mkv" ]'                               "old library file hidden in the shadow view"
check '[ ! -e "$mnt/torrent/downloads/Show.S01E02/ep.mkv" ]'   "payload removed in the shadow view"
check '[ "$(cat "$v/S01E01.mkv")" = "episode one" ]'           "untouched library file still reads"

check '[ "$(curl -s -o /dev/null -w "%{http_code}" "http://127.0.0.1:7070/events")" = 401 ]' "events refuse a caller without the token"
ops=$(curl -fsS -H "Authorization: Bearer $SHADOW_EVENTS_TOKEN" "http://127.0.0.1:7070/events?after=0&limit=1000" | jq -r '[.[].event.op] | join(" ")')
check '[ "$ops" = "link create rename unlink unlink" ]' "journal ops are exactly 5, got: $ops"

kill -TERM $pid; wait $pid || true
check '! mountpoint -q "$mnt"' "shadowfs unmounted on SIGTERM"
check '[ "$before" = "$(manifest)" ]' "lower manifest byte-identical (sha1, size, mtime, inode)"
check '! [ -e "$src/tv/Show/S01E02.en.srt" ] && ! [ -e "$src/tv/Show/S01E02.mkv" ]' "no new file in the lower"

[ $fail = 0 ] && echo "e2e_ro: PASS" || { cat "$w/fs.log"; echo "e2e_ro: FAIL"; exit 1; }
