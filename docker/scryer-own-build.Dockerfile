# syntax=docker/dockerfile:1
#
# Our fork's build of the two binaries upstream's docker/scryer.Dockerfile packages
# (P73, D120). It replaces upstream's web, builtins-provenance, linux-build and
# launcher-build jobs, so it ends in a scratch stage that holds only the binaries:
#
#   docker buildx build -f docker/scryer-own-build.Dockerfile \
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

FROM scratch AS web-dist
COPY --from=web /src/apps/scryer-web/dist /

# The plugins we run are committed, already Sigstore-verified, under
# crates/scryer-plugins/builtins/ (P104, D152); `COPY . .` brings them in and the
# build fetches no plugin. Bump: re-run the scripts/ verify step with a new pin.

FROM rust:1.99.1-alpine@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS toolchain
RUN apk add --no-cache build-base linux-headers mold nasm perl
# RUSTUP_TOOLCHAIN overrides rust-toolchain.toml, whose clippy, rustfmt and
# wasm32-wasip2 the build does not need. The AWS-LC and C flags are upstream's
# linux-build values; AWS-LC gets them without -O3 (its entropy sources stay -O0).
ENV RUSTUP_TOOLCHAIN=1.99.1 \
    CARGO_INCREMENTAL=1 \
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

# CI runs this stage as a container instead (own-image.yml), with the checkout and the
# cached target dir mounted, so target/ is never copied into or out of BuildKit (P144).
FROM toolchain AS build
ARG TARGETARCH
COPY . .
COPY --from=web-dist / /web
RUN --mount=type=cache,id=scryer-own-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=scryer-own-target-$TARGETARCH,target=/src/target \
    sh docker/own-build.sh /out

FROM scratch
COPY --from=build /out/ /
