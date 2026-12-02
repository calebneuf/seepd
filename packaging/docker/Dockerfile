# seepd hub (or edge) as a container. Build from the repo root:
#   docker build -f packaging/docker/Dockerfile -t seepd .
# Config and data live in /config (SEEPD_CONFIG=/config/seepd.toml; a
# relative data_dir resolves next to it).
#
# Dependencies are compiled in their own layer (cargo-chef), keyed only on
# Cargo.toml/Cargo.lock, so a code change rebuilds seepd's own crates and
# reuses the rest from the layer cache (CI keeps it in the GitHub cache).

FROM rust:1.91-trixie AS chef
RUN cargo install cargo-chef --locked --version ^0.1
WORKDIR /src

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS build
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked -p seepd --recipe-path recipe.json
COPY . .
RUN cargo build --release --locked -p seepd \
 && cp target/release/seepd /usr/local/bin/seepd

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ffmpeg ca-certificates tini tzdata \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/bin/seepd /usr/local/bin/seepd
ENV SEEPD_CONFIG=/config/seepd.toml
WORKDIR /config
VOLUME ["/config"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/seepd"]
CMD ["hub"]
