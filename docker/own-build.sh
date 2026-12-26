#!/bin/sh
# Compiles the two musl binaries of the own image into $1. Runs inside the `toolchain`
# stage of scryer-own-build.Dockerfile: as a RUN step in a local build, as a container in
# CI. target/ outlives the run in both, so workspace crates build incrementally
# (CARGO_INCREMENTAL applies to workspace members only).
set -eu
out="$1"
touch /tmp/build-start
cargo build --locked --profile own-image -p scryer --bin scryer
cargo build --locked --profile release-launcher -p scryer-launcher
# Dead incremental sessions would otherwise pile up in the persisted target dir (P138).
find target/own-image/incremental -mindepth 1 -maxdepth 1 ! -newer /tmp/build-start -exec rm -rf {} +
du -sh target/own-image
for bin in target/own-image/scryer target/release-launcher/scryer-launcher; do
  if readelf -d "$bin" | grep -q '(NEEDED)'; then echo "$bin links dynamic libraries" >&2; exit 1; fi
done
mkdir -p "$out"
cp target/own-image/scryer target/release-launcher/scryer-launcher "$out"
