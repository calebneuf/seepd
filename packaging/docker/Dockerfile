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

# go-pmtiles, for the maps module: cuts map regions out of the open
# Protomaps build. Pinned by version and checksum.
FROM debian:trixie-slim AS pmtiles
ARG TARGETARCH
ARG PMTILES_VERSION=1.31.2
ADD https://github.com/protomaps/go-pmtiles/releases/download/v${PMTILES_VERSION}/go-pmtiles_${PMTILES_VERSION}_Linux_x86_64.tar.gz /tmp/amd64.tgz
ADD https://github.com/protomaps/go-pmtiles/releases/download/v${PMTILES_VERSION}/go-pmtiles_${PMTILES_VERSION}_Linux_arm64.tar.gz /tmp/arm64.tgz
RUN echo "3ed7dbf4ec2e6dfe5e25b6f70d1ffc932729f93c86db353bf514dd71010a312f  /tmp/amd64.tgz" | sha256sum -c - \
 && echo "f8bd47e7ea866863489cad588fbaf2f31f42e5821f7a03f009b3769f05801cb1  /tmp/arm64.tgz" | sha256sum -c - \
 && tar -xzf "/tmp/${TARGETARCH:-amd64}.tgz" -C /usr/local/bin pmtiles

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ffmpeg ca-certificates tini tzdata \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/bin/seepd /usr/local/bin/seepd
COPY --from=pmtiles /usr/local/bin/pmtiles /usr/local/bin/pmtiles
ENV SEEPD_CONFIG=/config/seepd.toml
WORKDIR /config
VOLUME ["/config"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/seepd"]
CMD ["hub"]
