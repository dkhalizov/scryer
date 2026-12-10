# syntax=docker/dockerfile:1
#
# Our fork's build of the two binaries upstream's docker/scryer.Dockerfile packages
# (P73, D120). It replaces upstream's web, builtins-provenance, linux-build and
# launcher-build jobs, so it ends in a scratch stage that holds only the binaries:
#
#   docker buildx build -f docker/scryer-own-build.Dockerfile \
#     --build-arg SCRYER_REVISION=$(git rev-parse HEAD) \
#     --output type=local,dest=docker-ctx/amd64 .
#   docker buildx build -f docker/scryer.Dockerfile docker-ctx
#
# The runtime image is upstream's file, unchanged. Differences from upstream's release
# build: the fork's `own-image` profile instead of fat-LTO `release` (opt-level 1
# workspace, see Cargo.toml; P91), native
# Alpine musl instead of Ubuntu musl-gcc, and no SMG registration secret baked in
# (supply SCRYER_SMG_REGISTRATION_SECRET at runtime if one is ever needed).

# The web bundle is architecture-independent: build it natively.
FROM --platform=$BUILDPLATFORM node:25-alpine@sha256:bdf2cca6fe3dabd014ea60163eca3f0f7015fbd5c7ee1b0e9ccb4ced6eb02ef4 AS web
WORKDIR /src/apps/scryer-web
COPY apps/scryer-web/ ./
RUN npm ci \
    && SCRYER_GRAPHQL_URL=/graphql \
       SCRYER_METADATA_GATEWAY_GRAPHQL_URL=https://smg.scryer.media/graphql \
       npm run build \
    && test -f dist/index.html

# The pinned built-in plugins, verified against their Sigstore bundles exactly as
# upstream's builtins-provenance job does (same script, same cosign release).
FROM --platform=$BUILDPLATFORM alpine:3@sha256:28bd5fe8b56d1bd048e5babf5b10710ebe0bae67db86916198a6eec434943f8b AS builtins
ARG BUILDARCH
RUN apk add --no-cache b3sum openssl python3 zstd \
    && case "$BUILDARCH" in \
         amd64) sum=c3b4f5410e608af03a5eb0aaac84a4313d8da131248e08ff1759ac70c79d1644 ;; \
         arm64) sum=426193b4c5da4d4d643e822f48fe0cc8a476ca1782a272704831f5a0cef716d7 ;; \
         *) echo "no cosign checksum for $BUILDARCH" >&2; exit 1 ;; \
       esac \
    && wget -qO /usr/local/bin/cosign "https://github.com/sigstore/cosign/releases/download/v2.6.5/cosign-linux-$BUILDARCH" \
    && echo "$sum  /usr/local/bin/cosign" | sha256sum -c - \
    && chmod +x /usr/local/bin/cosign
WORKDIR /src
COPY scripts/materialize-builtins.py scripts/
COPY crates/scryer/Cargo.toml crates/scryer/
COPY crates/scryer-plugin-sdk/src/lib.rs crates/scryer-plugin-sdk/src/
COPY crates/scryer-plugins/builtin-versions.json crates/scryer-plugins/
# The script needs a source commit; the build context has no .git. The receipt's
# per-run fields (retrievedAt, sourceCommit) are dropped afterwards: scryer-application
# embeds the receipt, so they would change its sccache key, and everything built on
# it, on every run (P91). artifact-trust reads only schemaVersion, sha256, source and
# target; the image's revision label still names the commit.
ARG SCRYER_REVISION
RUN test -n "$SCRYER_REVISION" \
    && GITHUB_SHA="$SCRYER_REVISION" python3 scripts/materialize-builtins.py --repo-root /src \
    && python3 -c 'import json, sys; p = sys.argv[1]; d = json.load(open(p)); [d.pop(k) for k in ("retrievedAt", "sourceCommit")]; open(p, "w").write(json.dumps(d, indent=2, sort_keys=True) + "\n")' \
       crates/scryer-plugins/builtins/sigstore-trusted-root.provenance.json

FROM rust:1.99.1-alpine@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS build
ARG TARGETARCH
RUN apk add --no-cache build-base linux-headers mold nasm perl \
    && case "$TARGETARCH" in \
         amd64) triple=x86_64; sum=67c4a96dd237c1f518f6b36083f270f9976d516f1e57fce891755ea782e50006 ;; \
         arm64) triple=aarch64; sum=821a86343191aa1cbab74bd42f9e93c9a63bf85e4742945f40d3ae84193c1c77 ;; \
         *) echo "no sccache checksum for $TARGETARCH" >&2; exit 1 ;; \
       esac \
    && wget -qO /tmp/sccache.tar.gz "https://github.com/mozilla/sccache/releases/download/v0.17.0/sccache-v0.17.0-$triple-unknown-linux-musl.tar.gz" \
    && echo "$sum  /tmp/sccache.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/sccache.tar.gz -C /usr/local/bin --strip-components=1 "sccache-v0.17.0-$triple-unknown-linux-musl/sccache" \
    && rm /tmp/sccache.tar.gz
# RUSTUP_TOOLCHAIN overrides rust-toolchain.toml, whose clippy, rustfmt and
# wasm32-wasip2 the build does not need. The AWS-LC and C flags are upstream's
# linux-build values; AWS-LC gets them without -O3 (its entropy sources stay -O0).
ENV RUSTUP_TOOLCHAIN=1.99.1 \
    CARGO_INCREMENTAL=0 \
    CARGO_TERM_COLOR=never \
    AWS_LC_SYS_USE_SYSTEM=0 \
    AWS_LC_SYS_STATIC=1 \
    AWS_LC_SYS_SMALL=0 \
    AWS_LC_SYS_CMAKE_BUILDER=0 \
    AWS_LC_SYS_CFLAGS="-DNDEBUG -ffunction-sections -fdata-sections -fvisibility=hidden" \
    CFLAGS="-O3 -DNDEBUG -ffunction-sections -fdata-sections -fvisibility=hidden" \
    CXXFLAGS="-O3 -DNDEBUG -ffunction-sections -fdata-sections -fvisibility=hidden" \
    RUSTFLAGS="--remap-path-prefix=/src=. -C link-arg=-fuse-ld=mold" \
    SCRYER_BUILD_LANE=portable \
    SCRYER_SMG_GRAPHQL_URL=https://smg.scryer.media/graphql \
    SCRYER_EMBED_UI_DIR=/web
WORKDIR /src
COPY . .
COPY --from=web /src/apps/scryer-web/dist /web
COPY --from=builtins /src/crates/scryer-plugins/builtins crates/scryer-plugins/builtins
# target/ lives in a cache mount so no layer carries it. In CI the workflow passes the
# Actions runtime token as a secret and sccache keeps compiled crates in the GHA cache;
# without it (a local build) sccache stays off. sccache 0.17 speaks the retired v1
# cache protocol unless ACTIONS_CACHE_SERVICE_V2 is set (P91), and its default 600 s
# idle timeout drops the server during the long silent bin-crate codegen.
RUN --mount=type=cache,id=scryer-own-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=scryer-own-target-$TARGETARCH,target=/src/target \
    --mount=type=secret,id=ACTIONS_RUNTIME_TOKEN,env=ACTIONS_RUNTIME_TOKEN \
    --mount=type=secret,id=ACTIONS_RESULTS_URL,env=ACTIONS_RESULTS_URL \
    set -eu; \
    if [ -n "${ACTIONS_RUNTIME_TOKEN:-}" ] && [ -n "${ACTIONS_RESULTS_URL:-}" ]; then \
      export RUSTC_WRAPPER=sccache SCCACHE_GHA_ENABLED=true SCCACHE_GHA_VERSION=scryer-own-v1 \
        ACTIONS_CACHE_SERVICE_V2=on SCCACHE_IDLE_TIMEOUT=0; \
      sccache --start-server || { echo 'sccache failed to start; building cold' >&2; unset RUSTC_WRAPPER; }; \
    fi; \
    cargo build --locked --profile own-image -p scryer --bin scryer; \
    cargo build --locked --profile release-launcher -p scryer-launcher; \
    if [ -n "${RUSTC_WRAPPER:-}" ]; then sccache --show-stats; fi; \
    for bin in target/own-image/scryer target/release-launcher/scryer-launcher; do \
      if readelf -d "$bin" | grep -q '(NEEDED)'; then echo "$bin links dynamic libraries" >&2; exit 1; fi; \
    done; \
    mkdir /out; \
    cp target/own-image/scryer target/release-launcher/scryer-launcher /out/

FROM scratch
COPY --from=build /out/ /
