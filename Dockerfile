# DuskHope server (Linux only). Build: docker build -t duskhope-server .
FROM rust:1-bookworm AS build
WORKDIR /src
# For Opus, which the music bot speaks.
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release -p duskhope-server

FROM debian:bookworm-slim
RUN useradd -r -u 10001 duskhope && mkdir /data && chown duskhope /data
COPY --from=build /src/target/release/duskhope-server /usr/local/bin/duskhope-server
USER duskhope
VOLUME /data
EXPOSE 7878/tcp 7878/udp
ENTRYPOINT ["duskhope-server", "--files-dir", "/data/files", "--tls-dir", "/data/tls", "--status-file", "/data/users"]
