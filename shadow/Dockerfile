# One image, two roles: `scryer-shadow fs` (shadowfs sidecar) and `scryer-shadow gateway`.
# Build from the repo root: docker build -f shadow/Dockerfile .
FROM rust:1.99.1 AS build
WORKDIR /src
COPY shadow/Cargo.toml shadow/Cargo.lock shadow/known.toml ./
COPY shadow/src ./src
RUN cargo build --release --locked

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends fuse3 ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/scryer-shadow /usr/local/bin/scryer-shadow
ENTRYPOINT ["scryer-shadow"]
