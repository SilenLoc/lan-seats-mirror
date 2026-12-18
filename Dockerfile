# syntax=docker/dockerfile:1
#
# Same build strategy as twig: BuildKit cache mounts for the cargo registry,
# `target/` and sccache, so warm rebuilds only recompile local code.

FROM rust:slim-bookworm AS builder

LABEL remote="silenloc/seats"
LABEL ino.deploy.server="https://ino.silenlocatelli.ch"
LABEL ino.deploy.host="lan.seats.silenlocatelli.ch"

WORKDIR /app

# Install the nightly named in rust-toolchain.toml before any other cargo call.
# It ships rust-lld, which .cargo/config.toml links through via the image's gcc.
COPY rust-toolchain.toml ./
RUN cargo --version

RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo install sccache --version 0.18.0 --locked --no-default-features --root /usr/local

ENV CARGO_INCREMENTAL=0 \
    CARGO_NET_RETRY=10 \
    CARGO_TERM_COLOR=always \
    RUSTC_WRAPPER=sccache \
    SCCACHE_DIR=/sccache

COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY src ./src

# `target/` lives in the cache mount, so copy the binary out in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/app/target,sharing=locked \
    --mount=type=cache,target=/sccache,sharing=locked \
    cargo build --release --locked \
    && cp target/release/seats /usr/local/bin/seats \
    && sccache --show-stats

# Runtime stage
FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --no-create-home --shell /usr/sbin/nologin seats \
    && mkdir /data \
    && chown seats /data

COPY --from=builder /usr/local/bin/seats /usr/local/bin/seats

# Listen on all interfaces inside the container; the proxy is the only way in.
# Binding port 80 as a non-root user is allowed because Docker sets
# net.ipv4.ip_unprivileged_port_start=0 in container network namespaces.
# Behind the proxy the site is served over HTTPS, so session cookies are Secure
# and the client IP (for login rate limits) comes from X-Forwarded-For.
# TZ sets the time zone of message times and the beamer clock.
ENV BIND_ADDRESS=0.0.0.0 \
    PORT=80 \
    RUST_LOG=info \
    DATA_DIR=/data \
    COOKIE_SECURE=1 \
    TRUST_PROXY=1 \
    TZ=Europe/Zurich

# The SQLite database (accounts, rooms, seats, messages). Mount a volume here,
# or everything is lost when the container is replaced.
VOLUME /data

EXPOSE 80

USER seats
ENTRYPOINT ["seats"]
