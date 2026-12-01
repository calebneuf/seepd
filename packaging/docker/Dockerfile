# seepd hub (or edge) as a container. Build from the repo root:
#   docker build -f packaging/docker/Dockerfile -t seepd .
# Config and data live in /config (SEEPD_CONFIG=/config/seepd.toml; a
# relative data_dir resolves next to it).

FROM rust:1.91-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p seepd \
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
